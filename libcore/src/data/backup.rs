//! Blob: `b"PZBK" ‖ version:u8 ‖ nonce:24 ‖ XChaCha20-Poly1305(lz4(postcard))`. Decryption
//! authenticates before decompressing, so the lz4 size prefix is trusted input.

use anyhow::Result;
use anyhow::anyhow;
use chacha20poly1305::XChaCha20Poly1305;
use chacha20poly1305::XNonce;
use chacha20poly1305::aead::Aead;
use chacha20poly1305::aead::AeadInPlace;
use chacha20poly1305::aead::KeyInit;
use hkdf::Hkdf;
use serde::Deserialize;
use serde::Serialize;
use serde::de::DeserializeOwned;
use sha2::Sha256;


use crate::data::contact::Contact;
use crate::data::conversation::Conversation;
use crate::data::identity::Identity;
use crate::data::media::MediaBackupRow;
use crate::data::media::StickerRefBackup;
use crate::data::message::Message;
use crate::data::reaction::Reaction;
use crate::data::stickers::PackBackup;
use crate::db::Stores;
use crate::db::from_row;
use crate::db::identity::IdentityRow;
use crate::db::messages::ConversationRow;
use crate::db::messages::MemberRow;
use crate::db::messages::MessageRow;
use crate::db::messages::ReactionRow;
use crate::db::one;
use crate::db::peers::ContactRow;
use crate::state::core;

const MAGIC: &[u8; 4] = b"PZBK";
/// A reshaped row needs a new version: postcard would decode an old blob into garbage.
const VERSION: u8 = 5;
/// The last version without a key generation in its header; its blobs are generation 0.
const UNNUMBERED: u8 = 4;

#[derive(Serialize, Deserialize)]
struct BackupPayload {
    name:          String,
    contacts:      Vec<ContactRow>,
    conversations: Vec<ConversationRow>,
    members:       Vec<MemberRow>,
    messages:      Vec<MessageRow>,
    reactions:     Vec<ReactionRow>,
    media:         Vec<MediaBackupRow>,
    read_state:    Vec<ReadRow>,
    member_read:   Vec<MemberReadRow>,
    prefs:         Vec<(String, String)>,
}

/// Optional suffixes after the payload, in format order. Postcard is not self-describing, so new
/// data gets a new trailing suffix, and an older blob decodes the ones it lacks at default.
#[derive(Default)]
struct Suffixes {
    stickers: (Vec<StickerRefBackup>, Vec<PackBackup>),
    avatar:   Option<Vec<u8>>,
    groups:   Vec<crate::data::group_picture::Backup>,
    receipts: crate::data::receipts::Backup,
    preparations: Vec<crate::data::media::PreparationBackup>,
    private_history: Vec<crate::data::private_backup::History>,
    forwards: Vec<(Vec<u8>, Vec<u8>, String)>,
}

#[derive(Serialize, Deserialize)]
pub struct ReadRow {
    #[serde(with = "serde_bytes")]
    pub conversation_id:  [u8; 16],
    pub upto_dispatch_id: Vec<u8>,
}

from_row!(ReadRow { conversation_id, upto_dispatch_id });

#[derive(Serialize, Deserialize)]
pub struct MemberReadRow {
    #[serde(with = "serde_bytes")]
    pub conversation_id:  [u8; 16],
    #[serde(with = "serde_bytes")]
    pub member_ipk:       [u8; 32],
    pub upto_dispatch_id: Vec<u8>,
}

from_row!(MemberReadRow { conversation_id, member_ipk, upto_dispatch_id });

/// The key moves to a new generation when a device is removed, so the removed one can't read
/// later backups. Main derives any generation from the isk, so the phrase restores every one.
#[derive(Clone)]
pub(crate) struct BackupKey {
    pub key:        [u8; 32],
    pub generation: u32,
}

impl Drop for BackupKey {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.key);
    }
}

#[cfg(test)]
fn backup_key(isk: &[u8; 32]) -> BackupKey {
    backup_key_at(isk, 0)
}

/// Generation 0 keeps the `v1` label; changing it orphans every existing backup.
fn backup_key_at(isk: &[u8; 32], generation: u32) -> BackupKey {
    let label = match generation {
        0 => b"promtuz-backup-v1".to_vec(),
        g => format!("promtuz-backup-v1:{g}").into_bytes(),
    };
    let hk = Hkdf::<Sha256>::new(None, isk);
    let mut key = [0u8; 32];
    hk.expand(&label, &mut key).expect("32 bytes is a valid HKDF length");
    BackupKey { key, generation }
}

fn encode(key: &BackupKey, payload: &BackupPayload, suffixes: &Suffixes) -> Result<Vec<u8>> {
    let Suffixes { stickers, avatar, groups, receipts, preparations, private_history, forwards } = suffixes;
    let plain = postcard::to_allocvec(&(payload, stickers, avatar, groups, receipts, preparations, private_history, forwards))
        .map_err(|e| anyhow!("encode: {e}"))?;
    let compressed = lz4_flex::compress_prepend_size(&plain);
    drop(plain);

    let mut nonce = [0u8; 24];
    {
        use ed25519_dalek::ed25519::signature::rand_core::OsRng;
        use ed25519_dalek::ed25519::signature::rand_core::RngCore;
        OsRng.fill_bytes(&mut nonce);
    }
    let generation = key.generation.to_be_bytes();
    let header = MAGIC.len() + 1 + generation.len() + nonce.len();
    let mut out = Vec::with_capacity(header + compressed.len() + 16);
    out.extend_from_slice(MAGIC);
    out.push(VERSION);
    out.extend_from_slice(&generation);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&compressed);
    drop(compressed);
    let tag = XChaCha20Poly1305::new((&key.key).into())
        .encrypt_in_place_detached(XNonce::from_slice(&nonce), &generation, &mut out[header..])
        .map_err(|_| anyhow!("encrypt failed"))?;
    out.extend_from_slice(&tag);
    Ok(out)
}

fn decode(key: &BackupKey, blob: &[u8]) -> Result<(BackupPayload, Suffixes)> {
    split(&unseal(key, blob)?)
}

fn unseal(key: &BackupKey, blob: &[u8]) -> Result<Vec<u8>> {
    let (generation, rest) = header(blob)?;
    if generation != key.generation {
        let hint = if generation < key.generation { ". Restore it on your main device" } else { "" };
        return Err(anyhow!("this backup was made with another backup key (generation {generation}){hint}"));
    }
    if rest.len() < 24 {
        return Err(anyhow!("truncated blob"));
    }
    let (nonce, ct) = rest.split_at(24);
    let aad = if blob[MAGIC.len()] == UNNUMBERED { Vec::new() } else { generation.to_be_bytes().to_vec() };

    let compressed = XChaCha20Poly1305::new((&key.key).into())
        .decrypt(XNonce::from_slice(nonce), chacha20poly1305::aead::Payload { msg: ct, aad: &aad })
        .map_err(|_| anyhow!("decrypt failed — wrong identity or corrupted blob"))?;
    lz4_flex::decompress_size_prepended(&compressed).map_err(|e| anyhow!("decompress: {e}"))
}

/// The key generation a blob was sealed with, and what follows it.
fn header(blob: &[u8]) -> Result<(u32, &[u8])> {
    let rest = blob.strip_prefix(MAGIC.as_slice()).ok_or_else(|| anyhow!("not a backup blob"))?;
    let (&version, rest) = rest.split_first().ok_or_else(|| anyhow!("truncated blob"))?;
    match version {
        UNNUMBERED => Ok((0, rest)),
        VERSION if rest.len() >= 4 => Ok((u32::from_be_bytes(rest[..4].try_into().unwrap()), &rest[4..])),
        VERSION => Err(anyhow!("truncated blob")),
        _ => Err(anyhow!("unsupported backup version {version}")),
    }
}

fn split(plain: &[u8]) -> Result<(BackupPayload, Suffixes)> {
    let (payload, mut rest) =
        postcard::take_from_bytes(plain).map_err(|e| anyhow!("decode payload: {e}"))?;
    let suffixes = Suffixes {
        stickers: next(&mut rest, "stickers")?,
        avatar:   next(&mut rest, "avatar")?,
        groups:   next(&mut rest, "groups")?,
        receipts: next(&mut rest, "receipts")?,
        preparations: next(&mut rest, "media preparations")?,
        private_history: next(&mut rest,"private history")?,
        forwards: next(&mut rest, "forwards")?,
    };
    Ok((payload, suffixes))
}

fn next<T: DeserializeOwned + Default>(rest: &mut &[u8], what: &str) -> Result<T> {
    if rest.is_empty() {
        return Ok(T::default());
    }
    let (value, tail) =
        postcard::take_from_bytes(rest).map_err(|e| anyhow!("decode {what}: {e}"))?;
    *rest = tail;
    Ok(value)
}

const GENERATION: &str = "backup_generation";

fn main_generation() -> u32 {
    crate::data::app_prefs::get(GENERATION).and_then(|g| g.parse().ok()).unwrap_or(0)
}

/// Main derives it; a linked device was given it when linked, and each new one since.
pub(crate) fn account_backup_key() -> Result<BackupKey> {
    if crate::data::device::is_main() {
        Ok(backup_key_at(&*Identity::secret_key_with_manager()?, main_generation()))
    } else {
        let secrets = crate::data::device::account_secrets()?;
        Ok(BackupKey { key: secrets.backup_key, generation: secrets.generation })
    }
}

/// Main opens a blob of any generation; a linked device only its current one.
fn key_for(blob: &[u8]) -> Result<BackupKey> {
    let (generation, _) = header(blob)?;
    if crate::data::device::is_main() {
        Ok(backup_key_at(&*Identity::secret_key_with_manager()?, generation))
    } else {
        account_backup_key()
    }
}

/// After a removal, once the own group holds exactly the listed devices, main moves to the next
/// generation and sends the key to them. Until it goes out, `ROTATION_DUE` stays, and each
/// device's announce tries again.
pub(crate) const ROTATION_DUE: &str = "backup_rotation_due";

pub(crate) async fn rotate_if_due() {
    static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = ONE_AT_A_TIME.lock().await;
    if crate::data::app_prefs::get(ROTATION_DUE).is_none() || !crate::data::device::is_main() {
        return;
    }
    if let Err(e) = rotate().await {
        log::warn!("BACKUP: key not rotated yet: {e}");
    }
}

async fn rotate() -> Result<()> {
    let next = main_generation().checked_add(1).ok_or_else(|| anyhow!("backup key generations exhausted"))?;
    if let Some(own) = crate::sync::own_group() {
        let me = Identity::local_ipk().ok_or_else(|| anyhow!("no identity"))?;
        let gid = crate::data::conversation::Conversation::group_of(&own)
            .ok_or_else(|| anyhow!("no own group"))?;
        let group = crate::mls::MlsGroupHandle::load(&crate::mls::PromtuzMlsProvider::shared(), &gid)?
            .ok_or_else(|| anyhow!("own group not loaded"))?;
        let listed: Vec<_> = crate::data::device::own_list()
            .map(|l| l.devices.iter().map(|d| d.device_id).collect())
            .unwrap_or_default();
        let mut present = crate::groups::devices::present(&group, &me);
        present.sort();
        let mut listed = listed;
        listed.sort();
        anyhow::ensure!(present == listed, "the own group doesn't hold exactly the listed devices yet");
        send_key(own, &me, next).await?;
    }
    crate::data::app_prefs::set(GENERATION, &next.to_string())?;
    crate::data::app_prefs::remove(ROTATION_DUE)?;
    log::info!("BACKUP: key moved to generation {next}");
    Ok(())
}

fn key_input(ipk: &[u8; 32], generation: u32, key: &[u8; 32]) -> Vec<u8> {
    [b"promtuz-backup-key-v1".as_slice(), ipk, &generation.to_be_bytes(), key].concat()
}

async fn send_key(own: [u8; 16], me: &[u8; 32], generation: u32) -> Result<()> {
    use ed25519_dalek::Signer;
    let key = backup_key_at(&*Identity::secret_key_with_manager()?, generation);
    let sig = crate::data::device::ThisDevice::for_ipk(me)?.sign(&key_input(me, generation, &key.key));
    let msg = common::proto::sync::SyncMsg::BackupKey {
        generation,
        key: common::types::bytes::Bytes(key.key),
        sig: common::types::bytes::Bytes(sig.to_bytes()),
    };
    crate::messaging::send_control(own, common::proto::mls_wire::AppPayload::Sync(msg)).await
}

/// A device that missed the key, or was linked while it went out, gets it again on its next
/// announce. Never while a device off the list still sits in the own group.
pub(crate) async fn resend_key() {
    static LAST: parking_lot::Mutex<Option<std::time::Instant>> = parking_lot::Mutex::new(None);
    let generation = main_generation();
    if generation == 0 || !crate::data::device::is_main() || crate::data::app_prefs::get(ROTATION_DUE).is_some() {
        return;
    }
    {
        let mut last = LAST.lock();
        if last.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(60)) {
            return;
        }
        *last = Some(std::time::Instant::now());
    }
    let sent = async {
        let own = crate::sync::own_group().ok_or_else(|| anyhow!("no own group"))?;
        let me = Identity::local_ipk().ok_or_else(|| anyhow!("no identity"))?;
        let gid = crate::data::conversation::Conversation::group_of(&own).ok_or_else(|| anyhow!("no own group"))?;
        let group = crate::mls::MlsGroupHandle::load(&crate::mls::PromtuzMlsProvider::shared(), &gid)?
            .ok_or_else(|| anyhow!("own group not loaded"))?;
        let listed = crate::data::device::own_list().map(|l| l.devices).unwrap_or_default();
        anyhow::ensure!(
            crate::groups::devices::present(&group, &me).iter().all(|d| listed.iter().any(|l| l.device_id == *d)),
            "a removed device is still in the own group"
        );
        send_key(own, &me, generation).await
    };
    if let Err(e) = sent.await {
        log::debug!("BACKUP: key not resent: {e}");
    }
}

/// A linked device reports the generation it holds, at most once a minute.
pub(crate) async fn tell_generation() {
    static LAST: parking_lot::Mutex<Option<std::time::Instant>> = parking_lot::Mutex::new(None);
    if crate::data::device::is_main() {
        return;
    }
    let Ok(secrets) = crate::data::device::account_secrets() else { return };
    let Some(own) = crate::sync::own_group() else { return };
    if secrets.generation == 0 {
        return;
    }
    {
        let mut last = LAST.lock();
        if last.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(60)) {
            return;
        }
        *last = Some(std::time::Instant::now());
    }
    let msg = common::proto::sync::SyncMsg::Generation(secrets.generation);
    if let Err(e) = crate::messaging::send_control(own, common::proto::mls_wire::AppPayload::Sync(msg)).await {
        log::debug!("BACKUP: generation not reported: {e}");
    }
}

/// Main restored from the phrase starts at generation 0 and learns the current one from the
/// devices. It derives every generation from the isk, so it only needs the number. It then moves
/// one past it, since a device removed while main was behind may hold that key.
pub(crate) fn raise_generation(generation: u32) {
    if !crate::data::device::is_main() || generation <= main_generation() {
        return;
    }
    let raised = crate::data::app_prefs::set(GENERATION, &generation.to_string())
        .and_then(|()| crate::data::app_prefs::set(ROTATION_DUE, "1"));
    match raised {
        Ok(()) => {
            log::info!("BACKUP: key generation raised to {generation} from a linked device");
            crate::state::core().spawn(rotate_if_due());
        },
        Err(e) => log::warn!("BACKUP: key generation not raised: {e}"),
    }
}

/// A linked device takes a key signed by main's device, if it is newer than the one it holds.
pub(crate) fn take_key(generation: u32, key: [u8; 32], sig: [u8; 64]) -> Result<()> {
    if crate::data::device::is_main() {
        return Ok(());
    }
    let ipk = Identity::local_ipk().ok_or_else(|| anyhow!("no identity"))?;
    let main = crate::data::device::own_list()
        .and_then(|l| l.devices.first().cloned())
        .ok_or_else(|| anyhow!("no device list"))?;
    ed25519_dalek::VerifyingKey::from_bytes(&main.device_pk.0)?
        .verify_strict(&key_input(&ipk, generation, &key), &ed25519_dalek::Signature::from_bytes(&sig))
        .map_err(|_| anyhow!("backup key not signed by the main device"))?;
    let mut secrets = crate::data::device::account_secrets()?;
    if generation <= secrets.generation {
        return Ok(());
    }
    secrets.backup_key = key;
    secrets.generation = generation;
    crate::data::device::store_account_secrets(&secrets)
}

pub fn export() -> Result<Vec<u8>> {
    let key = account_backup_key()?;
    // A hidden person never leaves the device in the clear, even from an open session.
    crate::hidden::sealed_during(|| export_from(&core().db, &key))
}

fn export_from(db: &Stores, key: &BackupKey) -> Result<Vec<u8>> {
    let (payload, suffixes) = dump(db)?;
    encode(key, &payload, &suffixes)
}

/// Takes one database lock at a time; messages.db is read under one lock, as one snapshot.
fn dump(db: &Stores) -> Result<(BackupPayload, Suffixes)> {
    let sql = "SELECT * FROM identity WHERE id = 0";
    let identity = one(&db.identity().lock(), sql, [], IdentityRow::from_row)?
        .ok_or_else(|| anyhow!("no identity"))?;
    let contacts = Contact::dump_all_tx(&db.contacts().lock())?;
    let conn = db.messages().lock();
    let private = crate::privacy::ids_tx(&conn)?;
    let (mut conversations, mut members) = Conversation::dump_all_tx(&conn)?;
    conversations.retain(|r| !private.contains(&r.id));
    members.retain(|r| !private.contains(&r.conversation_id));
    let (mut read_state, mut member_read) = crate::data::message::dump_read_state_tx(&conn)?;
    read_state.retain(|r| !private.contains(&r.conversation_id));
    member_read.retain(|r| !private.contains(&r.conversation_id));
    let mut prefs = crate::data::app_prefs::dump_all_tx(&conn)?;
    // A restored device has no KeyPackage private keys, and a pre-backup refresh nonce
    // could ask peers for an already-consumed Welcome, so refresh state stays behind.
    // Sync bookkeeping belongs to this device; carried over it would stop the next one seeding.
    prefs.retain(|(k, _)| k != "profile_bio" && !k.starts_with("group_refresh:") && !k.starts_with("sync_"));
    prefs.push(("profile_bio".into(), identity.bio));
    let payload = BackupPayload {
        name: identity.name,
        contacts,
        conversations,
        members,
        messages: Message::dump_all_tx(&conn)?,
        reactions: Reaction::dump_all_tx(&conn)?,
        media: crate::data::media::dump_all_tx(&conn)?,
        read_state,
        member_read,
        prefs,
    };
    let suffixes = Suffixes {
        stickers: (
            crate::data::media::dump_sticker_refs_tx(&conn)?,
            crate::data::stickers::dump_all_tx(&conn)?,
        ),
        avatar:   identity.avatar,
        groups:   crate::data::group_picture::dump_tx(&conn)?,
        receipts: crate::data::receipts::dump_tx(&conn)?,
        preparations: crate::data::media::dump_preparations_tx(&conn)?,
        private_history: crate::data::private_backup::dump(&conn)?,
        forwards: crate::db::all(&conn,
            "SELECT conversation_id, dispatch_id, forwarded_from FROM messages WHERE forwarded_from IS NOT NULL
               AND conversation_id NOT IN (SELECT conversation_id FROM private_conversations)",
            [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?,
    };
    drop(conn);
    Ok((payload, suffixes))
}

/// The account as backup blobs a linked device merges in order (spec 8.1), each handed to `sink`
/// as it is made: the chats, then each chat's newest message, then up to 50 more of each, then
/// everything older, newest first. Every blob carries the rows of the chats it touches, so the
/// receiver files it under its own chat ids. A blob stays under `budget` unless one message
/// alone is larger. Sticker packs and settings travel as sync collections; locked chats don't.
pub(crate) fn snapshot(budget: usize, sink: &mut dyn FnMut(Vec<u8>) -> Result<()>) -> Result<()> {
    let key = account_backup_key()?;
    let parts = crate::hidden::sealed_during(|| dump(&core().db))?;
    snapshot_parts(parts, &key, budget, sink)
}

fn snapshot_parts(
    (mut payload, mut suffixes): (BackupPayload, Suffixes), key: &BackupKey, budget: usize,
    sink: &mut dyn FnMut(Vec<u8>) -> Result<()>,
) -> Result<()> {
    use std::collections::{HashMap, HashSet};
    payload.contacts.retain(|c| !crate::sync::contacts::private(&c.ipk));
    // Prefs that matter across devices are sync collections, ordered by their stamps there. A
    // group's anchor isn't: it pins its chat's group identity, so it rides with that chat's rows.
    payload.prefs.retain(|(k, _)| k.starts_with("group_anchor:"));
    let anchors = std::mem::take(&mut payload.prefs);
    let known: HashSet<[u8; 16]> = payload.conversations.iter().map(|c| c.id).collect();
    let messages: Vec<MessageRow> =
        std::mem::take(&mut payload.messages).into_iter().filter(|m| known.contains(&m.conversation_id)).collect();
    let reactions = std::mem::take(&mut payload.reactions);
    let media = slim(std::mem::take(&mut payload.media));
    let refs = std::mem::take(&mut suffixes.stickers.0);
    let forwards = std::mem::take(&mut suffixes.forwards);
    let receipts = std::mem::take(&mut suffixes.receipts);
    let pictures = std::mem::take(&mut suffixes.groups);
    let preparations = std::mem::take(&mut suffixes.preparations);
    suffixes.stickers.1.clear();
    suffixes.private_history.clear();
    suffixes.receipts = receipts.part(None);
    suffixes.receipts.retain_chats(&known);
    let conversations = std::mem::take(&mut payload.conversations);
    let members = std::mem::take(&mut payload.members);
    let read_state = std::mem::take(&mut payload.read_state);
    let member_read = std::mem::take(&mut payload.member_read);
    let name = payload.name.clone();

    // Chat rows for `chats`, on an otherwise empty payload.
    let chat_rows = |chats: &HashSet<[u8; 16]>| BackupPayload {
        prefs: {
            let groups: HashSet<String> = conversations.iter()
                .filter(|c| chats.contains(&c.id))
                .filter_map(|c| c.mls_group_id.as_ref().map(|g| format!("group_anchor:{}", hex::encode(g))))
                .collect();
            anchors.iter().filter(|(k, _)| groups.contains(k)).cloned().collect()
        },
        name: name.clone(),
        contacts: vec![],
        conversations: conversations.iter().filter(|c| chats.contains(&c.id)).cloned().collect(),
        members: members.iter().filter(|m| chats.contains(&m.conversation_id)).cloned().collect(),
        messages: vec![],
        reactions: vec![],
        media: vec![],
        read_state: vec![],
        member_read: vec![],
    };
    let with = |ids: &[usize]| {
        let keys: HashSet<([u8; 16], &[u8])> =
            ids.iter().map(|i| (messages[*i].conversation_id, messages[*i].dispatch_id.as_slice())).collect();
        let has = |c: &[u8; 16], d: &[u8]| keys.contains(&(*c, d));
        let chats: HashSet<[u8; 16]> = keys.iter().map(|k| k.0).collect();
        let named: HashSet<String> = ids.iter().map(|i| messages[*i].id.to_string()).collect();
        let mut p = chat_rows(&chats);
        p.messages = ids.iter().map(|i| messages[*i].clone()).collect();
        p.reactions = reactions.iter().filter(|r| has(&r.conversation_id, &r.dispatch_id)).cloned().collect();
        p.media = media.iter().filter(|m| has(&m.conversation_id, &m.dispatch_id)).cloned().collect();
        let s = Suffixes {
            stickers: (refs.iter().filter(|r| has(&r.conversation_id, &r.dispatch_id)).cloned().collect(), vec![]),
            forwards: forwards
                .iter()
                .filter(|(c, d, _)| <[u8; 16]>::try_from(c.as_slice()).is_ok_and(|c| has(&c, d)))
                .cloned()
                .collect(),
            receipts: receipts.part(Some(&named)),
            ..Suffixes::default()
        };
        (p, s)
    };
    fn fit(
        key: &BackupKey, budget: usize, ids: &[usize], sink: &mut dyn FnMut(Vec<u8>) -> Result<()>,
        build: &dyn Fn(&[usize]) -> (BackupPayload, Suffixes),
    ) -> Result<()> {
        let (p, s) = build(ids);
        let blob = encode(key, &p, &s)?;
        if blob.len() <= budget || ids.len() <= 1 {
            return sink(blob);
        }
        drop(blob);
        let (a, b) = ids.split_at(ids.len() / 2);
        fit(key, budget, a, sink, build)?;
        fit(key, budget, b, sink, build)
    }

    sink(encode(key, &payload, &suffixes)?)?;
    drop((payload, suffixes));
    let all: HashSet<[u8; 16]> = known.clone();
    let chat = |ids: &[usize]| {
        let chats: HashSet<[u8; 16]> = ids.iter().map(|i| conversations[*i].id).collect();
        let mut p = chat_rows(&chats);
        p.read_state = read_state.iter().filter(|r| chats.contains(&r.conversation_id)).map(|r| ReadRow {
            conversation_id: r.conversation_id, upto_dispatch_id: r.upto_dispatch_id.clone(),
        }).collect();
        p.member_read = member_read.iter().filter(|r| chats.contains(&r.conversation_id)).map(|r| MemberReadRow {
            conversation_id: r.conversation_id, member_ipk: r.member_ipk, upto_dispatch_id: r.upto_dispatch_id.clone(),
        }).collect();
        (p, Suffixes::default())
    };
    let chats: Vec<usize> = (0..conversations.len()).collect();
    if !chats.is_empty() {
        fit(key, budget, &chats, sink, &chat)?;
    }
    let picture = |ids: &[usize]| {
        let chats: HashSet<[u8; 16]> = ids.iter().map(|i| pictures[*i].conversation).collect();
        let groups = ids
            .iter()
            .map(|i| {
                let p = &pictures[*i];
                crate::data::group_picture::Backup { conversation: p.conversation, revision: p.revision, avif: p.avif.clone() }
            })
            .collect();
        (chat_rows(&chats), Suffixes { groups, ..Suffixes::default() })
    };
    let pics: Vec<usize> = (0..pictures.len()).filter(|i| all.contains(&pictures[*i].conversation)).collect();
    if !pics.is_empty() {
        fit(key, budget, &pics, sink, &picture)?;
    }

    let mut newest: Vec<usize> = (0..messages.len()).collect();
    newest.sort_by(|a, b| messages[*b].id.cmp(&messages[*a].id));
    let mut seen: HashMap<[u8; 16], usize> = HashMap::new();
    let mut stages: [Vec<usize>; 3] = Default::default();
    for i in newest {
        let rank = seen.entry(messages[i].conversation_id).or_default();
        stages[match *rank { 0 => 0, 1..=50 => 1, _ => 2 }].push(i);
        *rank += 1;
    }
    for ids in &stages {
        if !ids.is_empty() {
            fit(key, budget, ids, sink, &with)?;
        }
    }
    let prepared = |ids: &[usize]| {
        let chats: HashSet<[u8; 16]> = ids.iter().map(|i| preparations[*i].conversation()).collect();
        let preparations = ids.iter().map(|i| preparations[*i].clone()).collect();
        (chat_rows(&chats), Suffixes { preparations, ..Suffixes::default() })
    };
    let pending: Vec<usize> = (0..preparations.len()).collect();
    if !pending.is_empty() {
        fit(key, budget, &pending, sink, &prepared)?;
    }
    Ok(())
}

/// Media bytes too big for one own-group message stay behind; the file is fetched like any other.
const INLINE_MAX: usize = 256 * 1024;

fn slim(mut media: Vec<MediaBackupRow>) -> Vec<MediaBackupRow> {
    for m in &mut media {
        if m.blob.as_ref().is_some_and(|b| b.len() > INLINE_MAX) {
            m.blob = None;
        }
    }
    media
}

/// Ids sort by send time, so a late message can sort before the cut; rowid keeps arrival order.
/// A cut whose message is gone sends the whole chat again, which the device dedupes.
pub(crate) const ARRIVED_AFTER: &str =
    "rowid > COALESCE((SELECT rowid FROM messages WHERE conversation_id = ?1 AND id = ?2), 0)";

/// Messages of `conversation` after the local id `after`, as blobs for a device that joined the
/// chat after the snapshot was built (spec 8.2).
pub(crate) fn chat_since(
    key: &BackupKey, conversation: &[u8; 16], after: &str, budget: usize,
    sink: &mut dyn FnMut(Vec<u8>) -> Result<()>,
) -> Result<()> {
    let conn = core().db.messages().lock();
    if crate::privacy::is_private_tx(&conn, conversation)? {
        return Ok(());
    }
    let at = (conversation.as_slice(), after);
    let since = format!("SELECT dispatch_id FROM messages WHERE conversation_id = ?1 AND {ARRIVED_AFTER}");
    let messages = crate::db::all(&conn, &format!("SELECT * FROM messages WHERE conversation_id = ?1 AND {ARRIVED_AFTER}"), at, MessageRow::from_row)?;
    if messages.is_empty() {
        return Ok(());
    }
    let conversations = crate::db::all(&conn, "SELECT * FROM conversations WHERE id = ?1", [conversation.as_slice()], ConversationRow::from_row)?;
    let members = crate::db::all(&conn, "SELECT * FROM conversation_members WHERE conversation_id = ?1", [conversation.as_slice()], MemberRow::from_row)?;
    let reactions = crate::db::all(&conn, &format!("SELECT * FROM reactions WHERE conversation_id = ?1 AND dispatch_id IN ({since})"), at, ReactionRow::from_row)?;
    let media = slim(crate::data::media::dump_since_tx(&conn, conversation, after)?);
    let refs = crate::db::all(&conn, &format!("SELECT conversation_id, dispatch_id, sticker FROM message_media WHERE sticker IS NOT NULL AND conversation_id = ?1 AND dispatch_id IN ({since})"), at, StickerRefBackup::from_row)?;
    let forwards: Vec<(Vec<u8>, Vec<u8>, String)> = crate::db::all(&conn, &format!("SELECT conversation_id, dispatch_id, forwarded_from FROM messages WHERE conversation_id = ?1 AND {ARRIVED_AFTER} AND forwarded_from IS NOT NULL"), at, |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    drop(conn);
    let mut chunk: Vec<MessageRow> = vec![];
    let mut size = 0;
    let mut flush = |chunk: &mut Vec<MessageRow>| -> Result<()> {
        if chunk.is_empty() {
            return Ok(());
        }
        let ids: std::collections::HashSet<Vec<u8>> = chunk.iter().map(|m| m.dispatch_id.clone()).collect();
        let payload = BackupPayload {
            name: String::new(),
            contacts: vec![],
            conversations: conversations.clone(),
            members: members.clone(),
            messages: std::mem::take(chunk),
            reactions: reactions.iter().filter(|r| ids.contains(&r.dispatch_id)).cloned().collect(),
            media: media.iter().filter(|m| ids.contains(m.dispatch_id.as_slice())).cloned().collect(),
            read_state: vec![],
            member_read: vec![],
            prefs: vec![],
        };
        let suffixes = Suffixes {
            stickers: (refs.iter().filter(|r| ids.contains(r.dispatch_id.as_slice())).cloned().collect(), vec![]),
            forwards: forwards.iter().filter(|f| ids.contains(&f.1)).cloned().collect(),
            ..Suffixes::default()
        };
        sink(encode(key, &payload, &suffixes)?)
    };
    for m in messages {
        let inline = media.iter().find(|x| x.dispatch_id.as_slice() == m.dispatch_id.as_slice())
            .map_or(0, |x| x.blob.as_ref().map_or(0, Vec::len) + x.thumb.as_ref().map_or(0, Vec::len));
        let next = m.content.len() + inline + 128;
        if size + next > budget {
            flush(&mut chunk)?;
            size = 0;
        }
        size += next;
        chunk.push(m);
    }
    flush(&mut chunk)
}

/// Merges one snapshot blob from our main device.
pub(crate) fn merge_snapshot(blob: &[u8]) -> Result<()> {
    import_into(&core().db, &key_for(blob)?, blob, false)?;
    crate::data::peer_avatar::notify_changed();
    Ok(())
}

#[derive(uniffi::Record)]
pub struct BackupMergeReport {
    pub version:           u8,
    pub blob_bytes:        u64,
    /// Reported, never applied.
    pub backup_name:       String,
    pub current_name:      String,
    pub contacts_in_blob:  u32,
    pub contacts_added:    u32,
    pub messages_in_blob:  u32,
    pub messages_added:    u32,
    pub reactions_in_blob: u32,
    pub reactions_added:   u32,
    /// Zero on a blob written before v3, and the tell that its messages have
    /// no chats to restore into.
    pub conversations_in_blob: u32,
    pub conversations_added:   u32,
    pub media_in_blob:         u32,
    pub media_added:           u32,
}

/// `replace` lets the blob's profile, contacts and reactions replace live ones. Without it no live
/// row is replaced and our profile is untouched, as whoever holds the isk can edit the blob.
pub fn import(blob: &[u8], replace: bool) -> Result<BackupMergeReport> {
    let key = key_for(blob)?;
    let report = import_into(&core().db, &key, blob, replace);
    // A restored main keeps writing at least the generation it restored, or an old key reads on.
    if report.is_ok() && crate::data::device::is_main() && key.generation > main_generation() {
        crate::data::app_prefs::set(GENERATION, &key.generation.to_string())?;
    }
    crate::data::peer_avatar::notify_changed();
    crate::profile_sync::store::wake();
    report
}

/// Conversation ids are this device's own, so a chat the blob shares with one held here, a group by
/// its MLS group, a direct chat by its peer and Saved Messages by kind, takes the local id everywhere in
/// the blob.
fn remap(
    conn: &rusqlite::Connection, me: Option<[u8; 32]>, p: &mut BackupPayload, s: &mut Suffixes,
) -> Result<()> {
    use std::collections::HashMap;
    let mut map: HashMap<[u8; 16], [u8; 16]> = HashMap::new();
    for c in &p.conversations {
        let local = match c.mls_group_id.as_deref().and_then(|g| <[u8; 32]>::try_from(g).ok()) {
            // Saved Messages is one chat on every device.
            _ if c.kind == crate::data::conversation::KIND_SELF => Conversation::own_tx(conn),
            Some(g) if c.kind != crate::data::conversation::KIND_DIRECT => Conversation::for_group_tx(conn, &g),
            _ => match p.members.iter().find(|m| m.conversation_id == c.id && Some(m.member_ipk) != me) {
                Some(peer) if c.kind == crate::data::conversation::KIND_DIRECT => {
                    Conversation::find_direct(conn, &peer.member_ipk)?
                },
                _ => None,
            },
        };
        if let Some(local) = local.filter(|l| *l != c.id) {
            map.insert(c.id, local);
        }
    }
    if map.is_empty() {
        return Ok(());
    }
    let to = |id: &mut [u8; 16]| {
        if let Some(local) = map.get(id) {
            *id = *local;
        }
    };
    p.conversations.iter_mut().for_each(|r| to(&mut r.id));
    p.members.iter_mut().for_each(|r| to(&mut r.conversation_id));
    p.messages.iter_mut().for_each(|r| to(&mut r.conversation_id));
    p.reactions.iter_mut().for_each(|r| to(&mut r.conversation_id));
    p.media.iter_mut().for_each(|r| to(&mut r.conversation_id));
    p.read_state.iter_mut().for_each(|r| to(&mut r.conversation_id));
    p.member_read.iter_mut().for_each(|r| to(&mut r.conversation_id));
    s.stickers.0.iter_mut().for_each(|r| to(&mut r.conversation_id));
    s.groups.iter_mut().for_each(|r| to(&mut r.conversation));
    s.preparations.iter_mut().for_each(|r| r.remap(&to));
    s.receipts.remap(&to);
    for (c, _, _) in &mut s.forwards {
        if let Ok(mut id) = <[u8; 16]>::try_from(c.as_slice()) {
            to(&mut id);
            *c = id.to_vec();
        }
    }
    Ok(())
}

/// messages.db takes the blob in one transaction. contacts.db and the identity are separate
/// databases and commit on their own.
fn import_into(
    db: &Stores, key: &BackupKey, blob: &[u8], replace: bool,
) -> Result<BackupMergeReport> {
    let (mut payload, mut suffixes) = decode(key, blob)?;
    let me = crate::data::identity::Identity::local_ipk_tx(&db.identity().lock());

    let contacts = {
        let mut conn = db.contacts().lock();
        let tx = conn.transaction()?;
        let n = Contact::import_rows_tx(&tx, &payload.contacts, replace)?;
        tx.commit()?;
        n
    };
    let mut conn = db.messages().lock();
    let tx = conn.transaction()?;
    remap(&tx, me, &mut payload, &mut suffixes)?;
    crate::data::private_backup::restore(&tx,&suffixes.private_history)?;
    // Conversations first: everything below hangs off them.
    let conversations =
        Conversation::import_rows_tx(&tx, &payload.conversations, &payload.members)?;
    let messages = Message::import_rows_tx(&tx, &payload.messages)?;
    for (conv, did, from) in &suffixes.forwards {
        tx.execute("UPDATE messages SET forwarded_from=?3 WHERE conversation_id=?1 AND dispatch_id=?2 AND forwarded_from IS NULL",
            (conv, did, from))?;
    }
    let reactions = Reaction::import_rows_tx(&tx, &payload.reactions, replace)?;
    let media = crate::data::media::import_rows_tx(&tx, &payload.media)?;
    crate::data::media::import_sticker_refs_tx(&tx, &suffixes.stickers.0)?;
    crate::data::media::restore_preparations_tx(&tx, &suffixes.preparations)?;
    crate::data::stickers::import_rows_tx(&tx, &suffixes.stickers.1)?;
    crate::data::message::import_read_state_tx(&tx, &payload.read_state, &payload.member_read)?;
    crate::data::receipts::backfill_tx(&tx)?;
    crate::data::receipts::restore_tx(&tx, &suffixes.receipts)?;
    crate::data::app_prefs::import_rows_tx(&tx, &payload.prefs)?;
    crate::data::group_picture::restore_tx(&tx, &suffixes.groups)?;
    tx.commit()?;
    drop(conn);

    let identity = db.identity().lock();
    if replace {
        let bio = payload.prefs.iter().find(|(k, _)| k == "profile_bio");
        crate::data::identity::set_details_tx(
            &identity,
            &payload.name,
            bio.map_or("", |(_, v)| v.as_str()),
        )?;
        // The picture can fail its own gate, and the restore must not fail over it.
        if let Err(e) =
            crate::data::identity::set_avatar_tx(&identity, suffixes.avatar.as_deref())
        {
            log::warn!("BACKUP: could not restore the profile picture: {e}");
        }
    }
    let current_name: Option<String> =
        one(&identity, "SELECT name FROM identity WHERE id = 0", [], |r| r.get(0))?;
    drop(identity);

    log::info!(
        "BACKUP: {} {contacts} contacts, {conversations} conversations, \
         {messages} messages, {reactions} reactions, {media} media",
        if replace { "imported" } else { "merged" },
    );
    Ok(BackupMergeReport {
        version: VERSION,
        blob_bytes: blob.len() as u64,
        backup_name: payload.name,
        current_name: current_name.unwrap_or_default(),
        contacts_in_blob: payload.contacts.len() as u32,
        contacts_added: contacts as u32,
        messages_in_blob: payload.messages.len() as u32,
        messages_added: messages as u32,
        reactions_in_blob: payload.reactions.len() as u32,
        reactions_added: reactions as u32,
        conversations_in_blob: payload.conversations.len() as u32,
        conversations_added: conversations as u32,
        media_in_blob: payload.media.len() as u32,
        media_added: media as u32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::data::identity;
    use crate::test_support::data::stores;

    #[tokio::test]
    async fn private_history_roundtrip_preserves_the_code_boundary_even_when_exported_unlocked() {
        let source=crate::test_support::ScopedCore::new();
        identity(&source.core.db.identity().lock(),77);
        let peer=[78u8;32];
        Contact::save(peer,"Keep this contact".into()).unwrap();
        let conv=Conversation::for_peer(&peer).unwrap();
        Message::save_incoming(conv,peer,&[79;16],"code-only backup history",1,None).unwrap();
        crate::privacy::lock(&conv,"backup passphrase").unwrap();
        crate::privacy::unlock("backup passphrase").unwrap();
        let key=BackupKey{key:[80u8;32],generation:0};
        let blob=export_from(&source.core.db,&key).unwrap();
        let inner=unseal(&key,&blob).unwrap();
        assert!(!inner.windows(b"code-only backup history".len()).any(|w|w==b"code-only backup history"));
        let dest=crate::test_support::ScopedCore::new();
        identity(&dest.core.db.identity().lock(),77);
        import_into(&dest.core.db,&key,&blob,false).unwrap();
        assert!(Contact::exists(&peer));
        assert!(crate::api::messaging::get_messages(conv.to_vec(),100,"".into()).is_err());
        assert!(crate::privacy::unlock("wrong code").unwrap().is_none());
        crate::privacy::unlock("backup passphrase").unwrap();
        assert_eq!(Message::get_messages(&conv,100,"")[0].content,"code-only backup history");
    }

    /// Saved Messages works on one device, travels in a backup without its group, and lands in the
    /// restoring device's own Saved Messages.
    #[tokio::test]
    async fn saved_messages_send_alone_and_restore_into_one_chat() {
        let source = crate::test_support::ScopedCore::new();
        identity(&source.core.db.identity().lock(), 77);
        let me = crate::data::identity::Identity::local_ipk();
        let own = Conversation::ensure_own().unwrap();
        assert_eq!(Conversation::ensure_own(), Some(own));
        let msg = Message::save_outgoing_tx(&source.core.db.messages().lock(), own, "wifi: lantern-42", None, me).unwrap();
        assert!(crate::messaging::send::kept_here(&own, &msg).unwrap());
        assert_eq!(Message::get_messages(&own, 10, "")[0].status, crate::data::message::STATUS_SENT);
        Conversation::bind_group(&own, &[9; 32]).unwrap();
        let key = BackupKey { key: [80u8; 32], generation: 0 };
        let blob = export_from(&source.core.db, &key).unwrap();

        let dest = crate::test_support::ScopedCore::new();
        identity(&dest.core.db.identity().lock(), 77);
        let local = Conversation::ensure_own().unwrap();
        import_into(&dest.core.db, &key, &blob, false).unwrap();
        let rows: Vec<(Vec<u8>, Option<Vec<u8>>)> = crate::db::all(
            &dest.core.db.messages().lock(),
            "SELECT id, mls_group_id FROM conversations WHERE kind = 2",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
        assert_eq!(rows, vec![(local.to_vec(), None)]);
        assert_eq!(Message::get_messages(&local, 10, "")[0].content, "wifi: lantern-42");
    }

    /// A snapshot opens with every chat and its newest message, keeps each blob under budget,
    /// and merging all blobs, twice and over a live copy, leaves each message once.
    #[tokio::test]
    async fn a_snapshot_starts_with_the_chats_and_merges_into_one_copy_of_each_message() {
        let source = crate::test_support::ScopedCore::new();
        identity(&source.core.db.identity().lock(), 77);
        let (a, b) = ([78u8; 32], [79u8; 32]);
        Contact::save(a, "Ada".into()).unwrap();
        Contact::save(b, "Bo".into()).unwrap();
        let (ca, cb) = (Conversation::for_peer(&a).unwrap(), Conversation::for_peer(&b).unwrap());
        for i in 0..80u8 {
            Message::save_incoming(ca, a, &[i; 16], &(0..4u8).map(|k| blake3::hash(&[i, k]).to_hex().to_string()).collect::<String>(), u64::from(i), None).unwrap();
        }
        Message::save_incoming(cb, b, &[200; 16], "bo old", 1, None).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        Message::save_incoming(cb, b, &[201; 16], "bo new", 2, None).unwrap();
        let key = BackupKey { key: [80u8; 32], generation: 0 };
        let mut blobs = vec![];
        snapshot_parts(dump(&source.core.db).unwrap(), &key, 4096, &mut |b| Ok(blobs.push(b))).unwrap();
        assert!(blobs.len() > 3);
        assert!(blobs[1..].iter().all(|b| b.len() <= 4096 + 1024));
        let (home, _) = decode(&key, &blobs[0]).unwrap();
        assert_eq!((home.contacts.len(), home.conversations.len(), home.messages.len()), (2, 0, 0));
        let (chats, _) = decode(&key, &blobs[1]).unwrap();
        assert_eq!((chats.conversations.len(), chats.messages.len()), (2, 0));
        let (newest, _) = decode(&key, &blobs[2]).unwrap();
        let mut chats: Vec<_> = newest.messages.iter().map(|m| m.conversation_id).collect();
        chats.sort();
        chats.dedup();
        assert_eq!((newest.messages.len(), chats.len()), (2, 2));
        assert!(newest.messages.iter().any(|m| m.dispatch_id[0] == 201));

        let dest = crate::test_support::ScopedCore::new();
        identity(&dest.core.db.identity().lock(), 77);
        Contact::save(b, "Bo".into()).unwrap();
        let live = Conversation::for_peer(&b).unwrap();
        Message::save_incoming(live, b, &[201; 16], "bo new", 2, None).unwrap();
        for blob in blobs.iter().chain(&blobs) {
            import_into(&dest.core.db, &key, blob, false).unwrap();
        }
        let count = |sql: &str| -> u32 { dest.core.db.messages().lock().query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("SELECT COUNT(*) FROM messages"), 82);
        assert_eq!(count("SELECT COUNT(*) FROM messages WHERE conversation_id NOT IN (SELECT id FROM conversations)"), 0);
        let filed: u32 = dest.core.db.messages().lock()
            .query_row("SELECT COUNT(*) FROM messages WHERE conversation_id = ?1", [live.as_slice()], |r| r.get(0)).unwrap();
        assert_eq!(filed, 2, "Bo's history joins the chat this device already had");
    }

    #[tokio::test]
    async fn a_preparing_message_keeps_its_attempt_and_can_complete_after_backup_restore() {
        use common::proto::{media::{CompletedMedia, MediaAttempt, MediaPresentation, MediaUpdate, PreparingMedia},
            mls_wire::{AppPayload, Body}, pack::Packer};
        use crate::messaging::receive::receive_application_content;
        use crate::test_support::ScopedCore;

        let original = ScopedCore::new();
        let key = BackupKey { key: [7; 32], generation: 0 };
        let me = identity(&original.core.db.identity().lock(), 7).verifying_key().to_bytes();
        let author = [2; 32];
        let conversation = Conversation::join_group(&author, &[author, me]).unwrap();
        let pending = PreparingMedia {
            target: [3; 16], attempt: MediaAttempt { generation: 2, id: [4; 16] },
            reply_to: None, caption: "clip".into(), group_id: None,
            mime: "video/mp4".into(), name: "video.mp4".into(), thumb: vec![],
            presentation: MediaPresentation { width: 480, height: 854, duration_ms: 2_000 },
        };
        let payload = AppPayload::Media(MediaUpdate::Preparing(pending.clone())).ser().unwrap();
        receive_application_content(conversation, author, [9; 16], 100_000, &payload).unwrap();
        let blob = export_from(&original.core.db, &key).unwrap();

        let restored = ScopedCore::new();
        identity(&restored.core.db.identity().lock(), 7);
        import_into(&restored.core.db, &key, &blob, false).unwrap();
        let details: Vec<u8> = restored.core.db.messages().lock().query_row(
            "SELECT details FROM message_media_preparations", [], |row| row.get(0),
        ).unwrap();
        assert_eq!(postcard::from_bytes::<PreparingMedia>(&details).unwrap(), pending);

        let body = Body::Attachment {
            caption: pending.caption.clone(), group_id: None, mime: pending.mime.clone(),
            name: pending.name.clone(), size: 12, thumb: vec![], file_id: [5; 32],
        };
        let completed = CompletedMedia {
            target: pending.target, attempt: pending.attempt, reply_to: None,
            presentation: pending.presentation, body: body.clone(), forwarded: None,
        };
        let payload = AppPayload::Media(MediaUpdate::Complete(completed)).ser().unwrap();
        receive_application_content(conversation, author, pending.target, 200_000, &payload).unwrap();
        let counts: (u32, u32) = restored.core.db.messages().lock().query_row(
            "SELECT (SELECT count(*) FROM messages), (SELECT count(*) FROM message_media_preparations)",
            [], |row| Ok((row.get(0)?, row.get(1)?)),
        ).unwrap();
        assert_eq!(counts, (1, 0));
        let media = crate::data::media::get(&conversation, &pending.target).unwrap().unwrap();
        assert_eq!(media.file_id, Some(vec![5; 32]));
        assert_eq!(media.duration_ms, 2_000);
    }

    /// The plaintext a released build writes, every row type filled once. It must keep decoding;
    /// a reshaped row needs a new `VERSION` instead.
    const GOLDEN: &str = concat!(
        "04426875760102020202020202020202020202020202020202020202020202020202020202020341",
        "646180e2cfaa06010303030303030303030303030303030303030303030303030303030303030303",
        "01000110040404040404040404040404040404040100e4e2cfaa060109426f6f6b20636c75620120",
        "050505050505050505050505050505050505050505050505050505050505050580e2cfaa06012002",
        "02020202020202020202020202020202020202020202020202020202020202011004040404040404",
        "04040404040404040420020202020202020202020202020202020202020202020202020202020202",
        "02020280e2cfaa0601021a3030303030303030303130303030303030303030303030303030100404",
        "04040404040404040404040404040120020202020202020202020202020202020202020202020202",
        "02020202020202020568656c6c6f0081e2cfaa060101100606060606060606060606060606060600",
        "0000001a303030303030303030323030303030303030303030303030303010040404040404040404",
        "0404040404040400066869204164610182e2cfaa0604011007070707070707070707070707070707",
        "01000110060606060606060606060606060606060001100404040404040404040404040404040410",
        "06060606060606060606060606060606200808080808080808080808080808080808080808080808",
        "08080808080808080804f09f918d83e2cfaa06011004040404040404040404040404040404100707",
        "070707070707070707070707070701000a696d6167652f6176696600030202010301020301020405",
        "01200909090909090909090909090909090909090909090909090909090909090909dc0b01100404",
        "04040404040404040404040404041006060606060606060606060606060606011004040404040404",
        "04040404040404040420020202020202020202020202020202020202020202020202020202020202",
        "0202100707070707070707070707070707070702057468656d65046461726b0b70726f66696c655f",
        "62696f0752656164696e670104040404040404040404040404040404070707070707070707070707",
        "0707070704abababab010a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a010b0b0b0b0b0b0b0b0b0b0b0b0b",
        "0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c",
        "0c0c0c0c0c0c0c0c0c0c0c02044361747384e2cfaa06010a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0d",
        "0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0080048004010c0000",
        "000c6674797061766966010404040404040404040404040404040403010c0000000c667479706176",
        "6966011a303030303030303030323030303030303030303030303030303001011a30303030303030",
        "30303230303030303030303030303030303030020202020202020202020202020202020202020202",
        "020202020202020202020201010a010b010c00011a30303030303030303031303030303030303030",
        "30303030303030010d010e0100010404040404040404040404040404040402020202020202020202",
        "02020202020202020202020202020202020202020202",
    );
    /// Where blobs of each vintage end: the payload alone, then with stickers, the avatar, group
    /// pictures and receipts.
    const VINTAGES: [usize; 5] = [771, 956, 970, 1002, 1182];

    fn golden() -> Vec<u8> {
        hex::decode(GOLDEN).unwrap()
    }

    fn parts(s: &Suffixes) -> [Vec<u8>; 4] {
        [
            postcard::to_allocvec(&s.stickers).unwrap(),
            postcard::to_allocvec(&s.avatar).unwrap(),
            postcard::to_allocvec(&s.groups).unwrap(),
            postcard::to_allocvec(&s.receipts).unwrap(),
        ]
    }

    /// A fresh device that already holds the restored identity, and the key of its blobs.
    fn device() -> (Stores, tempfile::TempDir, BackupKey) {
        let (db, dir) = stores();
        let key = backup_key(&identity(&db.identity().lock(), 1).to_bytes());
        (db, dir, key)
    }

    #[test]
    fn blobs_of_every_vintage_still_decode() {
        let plain = golden();
        let defaults = parts(&Suffixes::default());
        for (present, &end) in VINTAGES.iter().enumerate() {
            let (payload, suffixes) = split(&plain[..end]).unwrap();
            assert_eq!(postcard::to_allocvec(&payload).unwrap(), &plain[..VINTAGES[0]]);
            for (n, part) in parts(&suffixes).iter().enumerate() {
                let expected = if n < present {
                    &plain[VINTAGES[n]..VINTAGES[n + 1]]
                } else {
                    &defaults[n][..]
                };
                assert_eq!(part, expected, "suffix {n} of a blob with {present}");
            }
        }
        let (payload, suffixes) = split(&plain).unwrap();
        assert_eq!((payload.name.as_str(), payload.contacts[0].name.as_str()), ("Bhuv", "Ada"));
        let texts: Vec<_> = payload.messages.iter().map(|m| m.content.as_str()).collect();
        assert_eq!(texts, ["hello", "hi Ada"]);
        assert_eq!(payload.media[0].duration_ms, 1500);
        assert_eq!(suffixes.stickers.1[0].pack.name, "Cats");
    }

    /// v2 restored messages without their chats, and every chat read empty. A restore brings
    /// back every table, so the restored device exports the same plaintext.
    #[test]
    fn a_blob_carrying_messages_carries_their_conversations() {
        let (db, _dir, key) = device();
        let (payload, suffixes) = split(&golden()).unwrap();
        let blob = encode(&key, &payload, &suffixes).unwrap();
        let report = import_into(&db, &key, &blob, true).unwrap();
        assert_eq!((report.conversations_added, report.messages_added), (1, 2));
        let chat = payload.conversations[0].id;
        let shown = Message::get_messages_tx(&db.messages().lock(), &chat, 10, "").unwrap();
        assert_eq!(shown.len(), 2, "the restored chat shows its messages");
        assert_eq!(unseal(&key, &export_from(&db, &key).unwrap()).unwrap(), golden());
    }

    #[test]
    fn a_group_picture_without_its_chat_does_not_abort_the_import() {
        let (db, _dir, key) = device();
        let (payload, mut suffixes) = split(&golden()).unwrap();
        let orphan = crate::data::group_picture::Backup {
            conversation: [0xEE; 16],
            revision:     1,
            avif:         None,
        };
        suffixes.groups.insert(0, orphan);
        import_into(&db, &key, &encode(&key, &payload, &suffixes).unwrap(), true).unwrap();
        let restored = unseal(&key, &export_from(&db, &key).unwrap()).unwrap();
        assert_eq!(restored, golden(), "everything else is restored and the orphan is dropped");
    }

    #[test]
    fn a_tampered_blob_an_old_version_or_another_key_is_refused_before_decompression() {
        let key = backup_key(&[7; 32]);
        let (payload, suffixes) = split(&golden()).unwrap();
        let blob = encode(&key, &payload, &suffixes).unwrap();
        let with = |at: usize, byte: u8| {
            let mut b = blob.clone();
            b[at] = byte;
            b
        };
        for (blob, key, refusal) in [
            (with(40, blob[40] ^ 1), key.clone(), "decrypt failed"),
            (with(blob.len() - 1, blob[blob.len() - 1] ^ 1), key.clone(), "decrypt failed"),
            (blob.clone(), backup_key(&[8; 32]), "decrypt failed"),
            (blob.clone(), backup_key_at(&[7; 32], 1), "this backup was made with another backup key"),
            (with(8, blob[8] ^ 1), key.clone(), "this backup was made with another backup key"),
            (with(4, 2), key.clone(), "unsupported backup version 2"),
        ] {
            let e = unseal(&key, &blob).unwrap_err().to_string();
            assert!(e.starts_with(refusal), "{e}");
        }
    }
}
