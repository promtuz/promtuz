//! Blob: `b"PZBK" ‖ version:u8 ‖ nonce:24 ‖ XChaCha20-Poly1305(lz4(postcard))`. Decryption
//! authenticates before decompressing, so the lz4 size prefix is trusted input.

use std::collections::HashSet;

use anyhow::Result;
use anyhow::anyhow;
use chacha20poly1305::XChaCha20Poly1305;
use chacha20poly1305::XNonce;
use chacha20poly1305::aead::Aead;
use chacha20poly1305::aead::KeyInit;
use hkdf::Hkdf;
use serde::Deserialize;
use serde::Serialize;
use serde::de::DeserializeOwned;
use sha2::Sha256;


use crate::data::contact::Contact;
use crate::data::conversation::Conversation;
use crate::data::conversation::KIND_GROUP;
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
pub const VERSION: u8 = 5;
/// The last version without a key generation in its header; its blobs are generation 0.
pub const UNNUMBERED: u8 = 4;

#[derive(Default, Serialize, Deserialize)]
struct BackupPayload<M = Vec<MessageRow>> {
    name:          String,
    contacts:      Vec<ContactRow>,
    conversations: Vec<ConversationRow>,
    members:       Vec<MemberRow>,
    messages:      M,
    reactions:     Vec<ReactionRow>,
    media:         Vec<MediaBackupRow>,
    read_state:    Vec<ReadRow>,
    member_read:   Vec<MemberReadRow>,
    prefs:         Vec<(String, String)>,
}

/// Messages already written the way postcard writes a `Vec` of them. A long history kept as rows
/// takes gigabytes.
struct Packed(Vec<u8>);

impl Serialize for Packed {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeTuple as _;
        // Of all types, only a tuple's bytes are written with nothing before them.
        let mut out = serializer.serialize_tuple(self.0.len())?;
        self.0.iter().try_for_each(|byte| out.serialize_element(byte))?;
        out.end()
    }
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

fn encode<M: Serialize>(key: &BackupKey, payload: &BackupPayload<M>, suffixes: &Suffixes) -> Result<Vec<u8>> {
    let Suffixes { stickers, avatar, groups, receipts, preparations, private_history, forwards } = suffixes;
    let plain = postcard::to_allocvec(&(payload, stickers, avatar, groups, receipts, preparations, private_history, forwards))
        .map_err(|e| anyhow!("encode: {e}"))?;
    let compressed = lz4_flex::compress_prepend_size(&plain);
    drop(plain);

    let nonce: [u8; 24] = rand::random();
    let generation = key.generation.to_be_bytes();
    let header = MAGIC.len() + 1 + generation.len() + nonce.len();
    let mut out = Vec::with_capacity(header + compressed.len() + 16);
    out.extend_from_slice(MAGIC);
    out.push(VERSION);
    out.extend_from_slice(&generation);
    out.extend_from_slice(&nonce);
    let sealed = XChaCha20Poly1305::new((&key.key).into())
        .encrypt(
            &XNonce::from(nonce),
            chacha20poly1305::aead::Payload { msg: &compressed, aad: &generation },
        )
        .map_err(|_| anyhow!("encrypt failed"))?;
    drop(compressed);
    out.extend_from_slice(&sealed);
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
        .decrypt(&XNonce::try_from(nonce).expect("24-byte nonce"), chacha20poly1305::aead::Payload { msg: ct, aad: &aad })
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

/// After a removal, once the device channel has a key without the removed device, main moves to the next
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
        // The channel refuses to send until its key leaves out every removed device.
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
        let own = crate::sync::own_group().ok_or_else(|| anyhow!("no other devices"))?;
        let me = Identity::local_ipk().ok_or_else(|| anyhow!("no identity"))?;
        send_key(own, &me, generation).await
    };
    if let Err(e) = sent.await {
        log::debug!("BACKUP: key not resent: {e}");
    }
}

/// A restore drops every other device, but they all hold the keys up to the last generation main
/// handed out. Generations never pass the device list version, and the restored list starts above
/// every version the relays saw, so jumping to it leaves them no key that opens new backups.
pub(crate) fn after_restore(list_version: u64) {
    let generation = u32::try_from(list_version).unwrap_or(u32::MAX);
    if !crate::data::device::is_main() || generation <= main_generation() {
        return;
    }
    match crate::data::app_prefs::set(GENERATION, &generation.to_string()) {
        Ok(()) => log::info!("BACKUP: restored; key moved to generation {generation}"),
        Err(e) => log::warn!("BACKUP: restored, but the key generation wasn't raised: {e}"),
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
    let (payload, suffixes) = crate::hidden::sealed_during(|| dump(&core().db))?;
    encode(&key, &payload, &suffixes)
}

#[cfg(test)]
fn export_from(db: &Stores, key: &BackupKey) -> Result<Vec<u8>> {
    let (payload, suffixes) = dump(db)?;
    encode(key, &payload, &suffixes)
}

/// Takes one database lock at a time; messages.db is read under one lock, as one snapshot.
fn dump(db: &Stores) -> Result<(BackupPayload<Packed>, Suffixes)> {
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
    prefs.retain(|(k, _)| k != "profile_bio"
        && k != "preferred_relay"
        && k != "keep_sent_days"
        && !k.starts_with("downloads_")
        && !k.starts_with("group_refresh:")
        && !k.starts_with("sync_")
        && !k.starts_with("desktop_"));
    prefs.push(("profile_bio".into(), identity.bio));
    let payload = BackupPayload {
        name: identity.name,
        contacts,
        conversations,
        members,
        messages: Packed(Message::pack_all_tx(&conn)?),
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
        preparations: crate::data::media::dump_preparations_tx(&conn, "1")?,
        private_history: crate::data::private_backup::dump(&conn)?,
        forwards: crate::db::all(&conn,
            "SELECT conversation_id, dispatch_id, forwarded_from FROM messages WHERE forwarded_from IS NOT NULL
               AND conversation_id NOT IN (SELECT conversation_id FROM private_conversations)",
            [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?,
    };
    drop(conn);
    Ok((payload, suffixes))
}

/// Where main is in sending its history (spec 8.1): the contacts, each chat, each chat's
/// newest message, the group pictures, up to 50 more of each, then everything newest first. Within
/// a stage, what comes after `chat` and `id`.
// ponytail: the last stage sends those first messages again, at most 51 a chat; merging skips them.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Place {
    pub stage:  u8,
    pub chat:   [u8; 16],
    pub id:     String,
    /// Media rows from here on carry their bytes.
    pub inline: i64,
}

const CONTACTS: u8 = 0;
const CHATS: u8 = 1;
pub(crate) const NEWEST: u8 = 2;
const PICTURES: u8 = 3;
// 4 is the recent ones of each chat.
pub(crate) const ALL: u8 = 5;

impl Place {
    /// The start, and how many messages there are to send.
    pub(crate) fn start() -> Result<(Self, u32)> {
        let conn = core().db.messages().lock();
        let inline = crate::data::media::inline_from_tx(&conn)?;
        let count = conn.query_row(&format!("SELECT COUNT(*) FROM messages WHERE {OPEN}"), [], |r| r.get(0))?;
        Ok((Self::at(CONTACTS, inline), count))
    }

    fn at(stage: u8, inline: i64) -> Self {
        // Sorts after every message id.
        Self { stage, chat: [0; 16], id: "~".into(), inline }
    }
}

/// Leaves out the locked and hidden chats, which travel as a sync collection.
const OPEN: &str =
    "conversation_id IN (SELECT id FROM conversations WHERE id NOT IN (SELECT conversation_id FROM private_conversations))";

pub(crate) struct Piece {
    pub blob:  Vec<u8>,
    /// `None` after the last one.
    pub next:  Option<Place>,
    /// Messages in it that count towards the total.
    pub count: u32,
}

/// The backup blob at `at`, for a linked device to merge. It carries the rows of the chats it
/// touches, so the receiver files it under its own chat ids, and stays under `budget` unless one
/// row alone is larger.
pub(crate) fn piece(at: &Place, budget: usize) -> Result<Piece> {
    let key = account_backup_key()?;
    let contacts = contacts()?;
    let mut at = at.clone();
    loop {
        let after = Place::at(at.stage + 1, at.inline);
        if at.stage == CONTACTS {
            let p: BackupPayload = BackupPayload { contacts, ..Default::default() };
            return Ok(Piece { blob: encode(&key, &p, &Suffixes::default())?, next: Some(after), count: 0 });
        }
        let conn = core().db.messages().lock();
        let (blob, sent, more) = match at.stage {
            CHATS | PICTURES => {
                let (table, id, size) = match at.stage {
                    CHATS => ("conversations", "id", "(SELECT COUNT(*) FROM conversation_members WHERE conversation_id = t.id) * 48"),
                    _ => ("group_pictures", "conversation_id", "COALESCE(length(avif), 0)"),
                };
                let sql = format!("SELECT {id}, {size} FROM {table} t WHERE {id} > ?1 \
                    AND {id} NOT IN (SELECT conversation_id FROM private_conversations) ORDER BY {id}");
                let (chats, more) = take(&conn, &sql, [at.chat.as_slice()], budget, |r| Ok((r.get::<_, [u8; 16]>(0)?, r.get(1)?)))?;
                let (blob, n) = fit(&chats, budget, |chats| {
                    let (mut p, mut s) = (chat_rows(&conn, chats.iter().copied())?, Suffixes::default());
                    for c in chats {
                        let c = [c.as_slice()];
                        if at.stage == PICTURES {
                            s.groups.extend(crate::data::group_picture::of_tx(&conn, c)?);
                            continue;
                        }
                        p.read_state.extend(crate::db::all(&conn, "SELECT * FROM read_state WHERE conversation_id = ?1", c, ReadRow::from_row)?);
                        p.member_read.extend(crate::db::all(&conn, "SELECT * FROM member_read_state WHERE conversation_id = ?1", c, MemberReadRow::from_row)?);
                    }
                    if at.stage == CHATS {
                        s.receipts = crate::data::receipts::peers_tx(&conn, chats)?;
                    }
                    encode(&key, &p, &s)
                })?;
                if let Some(last) = n.checked_sub(1) {
                    at.chat = chats[last];
                }
                (blob, n, more || n < chats.len())
            },
            stage => {
                let which = match stage {
                    // The + keeps the walk on the id index; by chat it would sort everything left each time.
                    ALL => format!("FROM messages m WHERE m.id < ?2 AND ?1 = ?1 AND +m.{OPEN} ORDER BY m.id DESC"),
                    _ => format!(
                        "FROM conversations c CROSS JOIN messages m ON m.id IN \
                            (SELECT id FROM messages WHERE conversation_id = c.id {} ORDER BY id DESC LIMIT {}) \
                         WHERE c.id >= ?1 AND (c.id > ?1 OR m.id < ?2) \
                           AND c.id NOT IN (SELECT conversation_id FROM private_conversations) ORDER BY c.id, m.id DESC",
                        // The one the chat list shows.
                        if stage == NEWEST { "AND deleted = 0" } else { "" },
                        if stage == NEWEST { 1 } else { 51 },
                    ),
                };
                let sql = format!("SELECT m.*, {} AS weight {which}", weight(at.inline));
                let (rows, more) = take(&conn, &sql, (at.chat.as_slice(), &at.id), budget, |r| Ok((MessageRow::from_row(r)?, r.get("weight")?)))?;
                let (blob, n) = fit(&rows, budget, |rows| pack(&conn, &key, &contacts, rows, at.inline))?;
                if let Some(last) = n.checked_sub(1) {
                    (at.chat, at.id) = (rows[last].conversation_id, rows[last].id.to_string());
                }
                (blob, n, more || n < rows.len())
            },
        };
        let next = if more { Some(at.clone()) } else { Some(after).filter(|p| p.stage <= ALL) };
        // Main may have to wait before the last stage, so it is never run into.
        if sent > 0 || next.as_ref().is_none_or(|p| p.stage == ALL) {
            return Ok(Piece { blob, next, count: if at.stage == ALL { sent as u32 } else { 0 } });
        }
        at = next.expect("only the last stage has none");
    }
}

/// About what a message `m` adds to a blob.
fn weight(inline: i64) -> String {
    format!(
        "128 + length(m.content) + COALESCE((SELECT COALESCE(length(thumb), 0) + CASE WHEN length(blob) <= {INLINE_MAX} \
         AND rowid >= {inline} THEN length(blob) ELSE 0 END FROM message_media WHERE conversation_id = m.conversation_id AND dispatch_id = m.dispatch_id), 0)"
    )
}

/// Rows until their sizes pass `budget`, at least one, and whether there are more.
fn take<T>(
    conn: &rusqlite::Connection, sql: &str, params: impl rusqlite::Params, budget: usize,
    f: impl Fn(&rusqlite::Row<'_>) -> rusqlite::Result<(T, usize)>,
) -> Result<(Vec<T>, bool)> {
    let mut st = conn.prepare_cached(sql)?;
    let mut rows = st.query(params)?;
    let (mut out, mut size) = (vec![], 0);
    while let Some(row) = rows.next()? {
        let (item, weight) = f(row)?;
        size += weight;
        if size > budget && !out.is_empty() {
            return Ok((out, true));
        }
        out.push(item);
    }
    Ok((out, false))
}

/// The blob of as many of the first `items` as stay under `budget`, at least one, and how many.
fn fit<T>(items: &[T], budget: usize, build: impl Fn(&[T]) -> Result<Vec<u8>>) -> Result<(Vec<u8>, usize)> {
    let mut n = items.len();
    loop {
        let blob = build(&items[..n])?;
        if blob.len() <= budget || n <= 1 {
            return Ok((blob, n));
        }
        n /= 2;
    }
}

fn chat_rows(conn: &rusqlite::Connection, chats: impl Iterator<Item = [u8; 16]>) -> Result<BackupPayload> {
    let mut p = BackupPayload::default();
    for id in chats {
        let id = [id.as_slice()];
        for mut c in crate::db::all(conn, "SELECT * FROM conversations WHERE id = ?1", id, ConversationRow::from_row)? {
            if c.kind == crate::data::conversation::KIND_SELF {
                c.mls_group_id = None;
            }
            // A group's anchor pins its chat's identity, so it travels with the chat.
            let anchor = c.mls_group_id.as_ref().map(|g| format!("group_anchor:{}", hex::encode(g)));
            p.prefs.extend(anchor.and_then(|k| Some((k.clone(), crate::data::app_prefs::get_tx(conn, &k)?))));
            p.conversations.push(c);
        }
        p.members.extend(crate::db::all(conn, "SELECT * FROM conversation_members WHERE conversation_id = ?1", id, MemberRow::from_row)?);
    }
    Ok(p)
}

/// Everyone but those only in locked and hidden chats. Needs the messages lock free.
fn contacts() -> Result<Vec<ContactRow>> {
    let mut contacts = Contact::dump_all_tx(&core().db.contacts().lock())?;
    contacts.retain(|c| !crate::sync::contacts::private(&c.ipk));
    Ok(contacts)
}

/// `messages` with everything that hangs off them, and whoever wrote first since the contacts went.
fn pack(
    conn: &rusqlite::Connection, key: &BackupKey, contacts: &[ContactRow], messages: &[MessageRow], inline: i64,
) -> Result<Vec<u8>> {
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS packed (id TEXT PRIMARY KEY, conversation_id BLOB, dispatch_id BLOB); DELETE FROM temp.packed;",
    )?;
    for m in messages {
        conn.prepare_cached("INSERT INTO temp.packed VALUES (?1, ?2, ?3)")?
            .execute((&m.id, m.conversation_id.as_slice(), m.dispatch_id.as_slice()))?;
    }
    let chats: std::collections::BTreeSet<[u8; 16]> = messages.iter().map(|m| m.conversation_id).collect();
    let (mut p, mut s) = (chat_rows(conn, chats.into_iter())?, Suffixes::default());
    let groups: HashSet<_> = p.conversations.iter().filter(|c| c.kind == KIND_GROUP).map(|c| c.id).collect();
    let peers: HashSet<_> = p.members.iter().filter(|m| !groups.contains(&m.conversation_id)).map(|m| m.member_ipk).collect();
    p.contacts = contacts.iter().filter(|c| peers.contains(&c.ipk)).cloned().collect();
    p.messages = messages.to_vec();
    p.reactions = crate::db::all(conn, "SELECT r.* FROM temp.packed JOIN reactions r USING (conversation_id, dispatch_id)", [], ReactionRow::from_row)?;
    p.media = slim(crate::data::media::dump_packed_tx(conn, inline)?);
    s.stickers.0 = crate::db::all(conn, "SELECT conversation_id, dispatch_id, sticker FROM temp.packed JOIN message_media USING (conversation_id, dispatch_id) WHERE sticker IS NOT NULL", [], StickerRefBackup::from_row)?;
    s.forwards = crate::db::all(conn, "SELECT m.conversation_id, m.dispatch_id, m.forwarded_from FROM temp.packed JOIN messages m USING (id) WHERE m.forwarded_from IS NOT NULL", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    s.receipts = crate::data::receipts::packed_tx(conn)?;
    s.preparations = crate::data::media::dump_preparations_tx(conn, "(p.conversation_id, p.dispatch_id) IN (SELECT conversation_id, dispatch_id FROM temp.packed)")?;
    encode(key, &p, &s)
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

/// What a device that joined `conversation` after its history was sent missed (spec 8.2): messages
/// that arrived after the local id `after`, and older ones changed since. Ids sort by send time, so
/// a late message can sort before the cut; rowid keeps arrival order. A cut whose message is gone
/// sends the whole chat again, which the device dedupes.
// ponytail: edits carry no time, so every edited or deleted message of the chat goes again.
pub(crate) fn chat_since(conversation: &[u8; 16], after: &str, since: u64, budget: usize) -> Result<Vec<Vec<u8>>> {
    let key = account_backup_key()?;
    let (mut blobs, mut from) = (vec![], String::new());
    let contacts = contacts()?;
    loop {
        let conn = core().db.messages().lock();
        if crate::privacy::is_private_tx(&conn, conversation)? {
            return Ok(vec![]);
        }
        let inline = crate::data::media::inline_from_tx(&conn)?;
        let sql = format!(
            "SELECT m.*, {} AS weight FROM messages m WHERE m.conversation_id = ?1 AND m.id > ?2
                AND (m.rowid > COALESCE((SELECT rowid FROM messages WHERE conversation_id = ?1 AND id = ?3), 0)
                    OR m.edited OR m.deleted OR EXISTS (SELECT 1 FROM reactions r
                        WHERE r.conversation_id = ?1 AND r.dispatch_id = m.dispatch_id AND r.timestamp >= ?4))
             ORDER BY m.id",
            weight(inline),
        );
        let (rows, _) = take(&conn, &sql, (conversation.as_slice(), &from, after, since), budget, |r| {
            Ok((MessageRow::from_row(r)?, r.get("weight")?))
        })?;
        if rows.is_empty() {
            return Ok(blobs);
        }
        let (blob, n) = fit(&rows, budget, |rows| pack(&conn, &key, &contacts, rows, inline))?;
        blobs.push(blob);
        from = rows[n - 1].id.to_string();
    }
}

/// Which of main's blobs is merging, for a message we already have.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Main {
    /// Takes an edit or delete we haven't seen.
    History,
    /// Sent once we were seated, so another edit wins too.
    Late,
}

/// Merges one snapshot blob from our main device.
pub(crate) fn merge_snapshot(blob: &[u8], from: Main) -> Result<()> {
    import_as(&core().db, &key_for(blob)?, blob, false, Some(from))?;
    // Main can send a message again just before it hears that we deleted it.
    let me = crate::data::identity::Identity::local_ipk().unwrap_or_default();
    let deleted: Vec<([u8; 16], [u8; 16])> = crate::db::all(
        &core().db.messages().lock(),
        "SELECT d.conversation_id, d.dispatch_id FROM message_deletions d CROSS JOIN messages m USING (conversation_id, dispatch_id)
            WHERE m.deleted = 0 AND d.sender_ipk = COALESCE(m.sender_ipk, ?1)",
        [me.as_slice()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    for (conversation, target) in deleted {
        Message::hard_delete(&conversation, &target);
    }
    crate::data::peer_avatar::notify_changed();
    Ok(())
}

/// What a backup would bring back.
pub struct Look {
    pub chats:    usize,
    pub messages: usize,
    /// When the newest message was sent, 0 without any.
    pub newest:   u64,
}

/// Leaves out Saved Messages, deleted messages and chats without any left.
pub(crate) fn look(isk: &[u8; 32], blob: &[u8]) -> Result<Look> {
    let (payload, _) = decode(&backup_key_at(isk, header(blob)?.0), blob)?;
    let own: HashSet<_> =
        payload.conversations.iter().filter(|c| c.kind == crate::data::conversation::KIND_SELF).map(|c| c.id).collect();
    let messages = || payload.messages.iter().filter(|m| m.system == 0 && !m.deleted && !own.contains(&m.conversation_id));
    Ok(Look {
        chats:    messages().map(|m| m.conversation_id).collect::<HashSet<_>>().len(),
        messages: messages().count(),
        newest:   messages().map(|m| m.timestamp).max().unwrap_or(0),
    })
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
/// row is replaced and our profile only gets a bio and picture if it had neither, as whoever holds the isk can edit the blob.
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
fn import_into(db: &Stores, key: &BackupKey, blob: &[u8], replace: bool) -> Result<BackupMergeReport> {
    import_as(db, key, blob, replace, None)
}

fn import_as(
    db: &Stores, key: &BackupKey, blob: &[u8], replace: bool, main: Option<Main>,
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
    let newest: i64 = tx.query_row("SELECT COALESCE(MAX(rowid), 0) FROM messages", [], |r| r.get(0))?;
    remap(&tx, me, &mut payload, &mut suffixes)?;
    crate::data::private_backup::restore(&tx,&suffixes.private_history)?;
    // Conversations first: everything below hangs off them.
    let conversations =
        Conversation::import_rows_tx(&tx, &payload.conversations, &payload.members)?;
    let messages = Message::import_rows_tx(&tx, &payload.messages)?;
    let mut orphans = vec![];
    for m in payload.messages.iter().filter(|m| main.is_some() && (m.edited || m.deleted)) {
        let changed = tx.execute(
            "UPDATE messages SET content = ?3, edited = ?4, deleted = ?5 WHERE conversation_id = ?1 AND dispatch_id = ?2
                AND deleted = 0 AND (?5 OR NOT edited OR ?6)",
            (&m.conversation_id, &m.dispatch_id, crate::privacy::seal_tx(&tx, &m.conversation_id, &m.content)?,
                m.edited, m.deleted, main == Some(Main::Late)),
        )?;
        // An edit can replace or remove the photo or file too. Without its bytes the old one stays.
        let media = payload.media.iter().find(|x| x.conversation_id == m.conversation_id && x.dispatch_id[..] == m.dispatch_id[..]);
        let (file, blob) = media.map_or((None, None), |x| (x.file_id.as_ref(), x.blob.as_ref()));
        if changed > 0
            && (media.is_none() || file.is_some() || blob.is_some())
            && !crate::privacy::is_private_tx(&tx, &m.conversation_id)?
            && one(&tx, "SELECT 1 FROM message_media WHERE conversation_id = ?1 AND dispatch_id = ?2 AND (?5 OR file_id IS NOT ?3 OR blob IS NOT COALESCE(?4, blob))",
                (&m.conversation_id, &m.dispatch_id, file, blob, media.is_none()), |_| Ok(()))?.is_some()
        {
            orphans.extend(crate::data::media::drop_row_tx(&tx, &m.conversation_id, &m.dispatch_id)?.as_slice());
        }
    }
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
    crate::data::receipts::backfill_tx(&tx, newest)?;
    crate::data::receipts::restore_tx(&tx, &suffixes.receipts)?;
    crate::data::app_prefs::import_rows_tx(&tx, &payload.prefs)?;
    crate::data::group_picture::restore_tx(&tx, &suffixes.groups)?;
    for m in payload.messages.iter().filter(|_| main.is_some()) {
        let gone = "SELECT 1 FROM messages WHERE conversation_id = ?1 AND dispatch_id = ?2 AND deleted = 1";
        if one(&tx, gone, (&m.conversation_id, &m.dispatch_id), |_| Ok(()))?.is_none() {
            continue;
        }
        orphans.extend(crate::data::media::drop_row_tx(&tx, &m.conversation_id, &m.dispatch_id)?.as_slice());
    }
    tx.commit()?;
    if !orphans.is_empty() {
        crate::data::media::unlink_orphaned(core(), &conn, orphans);
    }
    drop(conn);
    if payload.prefs.iter().any(|(key, _)| key == "privacy_presence") {
        core().spawn(async {
            if let Err(error) = crate::presence::refresh_consents().await {
                log::warn!("BACKUP: activity visibility refresh deferred: {error}");
            }
        });
    }

    let identity = db.identity().lock();
    let current: Option<(String, bool)> =
        one(&identity, "SELECT name, bio = '' AND avatar IS NULL FROM identity WHERE id = 0", [], |r| Ok((r.get(0)?, r.get(1)?)))?;
    // A profile with nothing in it but a name takes the rest from the backup.
    let bare = current.filter(|(_, bare)| *bare && main.is_none()).map(|(name, _)| name);
    if replace || bare.is_some() {
        let bio = payload.prefs.iter().find(|(k, _)| k == "profile_bio");
        crate::data::identity::set_details_tx(
            &identity,
            bare.as_ref().filter(|_| !replace).unwrap_or(&payload.name),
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
    async fn device_local_network_choices_stay_out_of_backups() {
        let source = crate::test_support::ScopedCore::new();
        identity(&source.core.db.identity().lock(), 77);
        crate::data::app_prefs::set("preferred_relay", "relay-a").unwrap();
        crate::data::app_prefs::set("downloads_auto", "true").unwrap();
        crate::data::app_prefs::set("downloads_max_mb", "50").unwrap();
        crate::data::app_prefs::set("downloads_saved", "true").unwrap();
        crate::data::app_prefs::set("keep_sent_days", "30").unwrap();
        crate::data::app_prefs::set("privacy_presence", "false").unwrap();
        let (payload, _) = dump(&source.core.db).unwrap();
        assert!(!payload.prefs.iter().any(|(key, _)| key == "preferred_relay"
            || key == "keep_sent_days"
            || key.starts_with("downloads_")));
        assert!(payload.prefs.iter().any(|(key, value)| key == "privacy_presence" && value == "false"));
    }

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
        let key = account_backup_key().unwrap();
        let (start, total) = Place::start().unwrap();
        let (mut blobs, mut at, mut count) = (vec![], Some(start), 0);
        while let Some(place) = at {
            let p = piece(&place, 4096).unwrap();
            blobs.push(p.blob);
            count += p.count;
            at = p.next;
        }
        assert_eq!((count, total), (82, 82));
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

        // Bo's old message was edited and the new one deleted, then the pieces from before come late.
        let changed = blobs.iter().map(|b| {
            let (mut p, s) = decode(&key, b).unwrap();
            for m in p.messages.iter_mut().filter(|m| m.conversation_id == cb) {
                (m.edited, m.deleted) = (m.dispatch_id[0] == 200, m.dispatch_id[0] == 201);
                m.content = if m.edited { "bo edited".into() } else { String::new() };
            }
            encode(&key, &p, &s).unwrap()
        });
        // The edit also took the photo off.
        dest.core.db.messages().lock().execute("INSERT INTO message_media (conversation_id, dispatch_id, kind, mime, name, size, width, height, blob)
            VALUES (?1, ?2, 0, 'image/avif', '', 1, 1, 1, x'01')", (live.as_slice(), [200u8; 16].as_slice())).unwrap();
        for blob in changed.chain(blobs.clone()) {
            import_as(&dest.core.db, &key, &blob, false, Some(Main::History)).unwrap();
        }
        assert_eq!(count("SELECT COUNT(*) FROM messages WHERE content = 'bo edited' AND edited = 1"), 1);
        assert_eq!(count("SELECT COUNT(*) FROM messages WHERE content = '' AND deleted = 1"), 1);
        assert_eq!(count("SELECT COUNT(*) FROM message_media"), 0);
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
        "02020202020202020568656c6c6f0081e2cfaa060110060606060606060606060606060606060000",
        "00001a30303030303030303032303030303030303030303030303030301004040404040404040404",
        "04040404040400066869204164610182e2cfaa060410070707070707070707070707070707070100",
        "01100606060606060606060606060606060600011004040404040404040404040404040404100606",
        "06060606060606060606060606062008080808080808080808080808080808080808080808080808",
        "0808080808080804f09f918d83e2cfaa060110040404040404040404040404040404041007070707",
        "07070707070707070707070701000a696d6167652f61766966000302020103010203010204050120",
        "0909090909090909090909090909090909090909090909090909090909090909dc0b000110040404",
        "04040404040404040404040404100606060606060606060606060606060601100404040404040404",
        "04040404040404042002020202020202020202020202020202020202020202020202020202020202",
        "02100707070707070707070707070707070702057468656d65046461726b0b70726f66696c655f62",
        "696f0752656164696e67010404040404040404040404040404040407070707070707070707070707",
        "07070704abababab010a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a010b0b0b0b0b0b0b0b0b0b0b0b0b0b",
        "0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c",
        "0c0c0c0c0c0c0c0c0c0c02044361747384e2cfaa06010a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0d0d",
        "0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0080048004010c000000",
        "0c6674797061766966010404040404040404040404040404040403010c0000000c66747970617669",
        "66011a303030303030303030323030303030303030303030303030303001011a3030303030303030",
        "30323030303030303030303030303030303002020202020202020202020202020202020202020202",
        "0202020202020202020201010a010b010c00011a3030303030303030303130303030303030303030",
        "303030303030010d010e010001040404040404040404040404040404040202020202020202020202",
        "020202020202020202020202020202020202020202000000",
    );
    /// Where blobs of each vintage end: the payload alone, then with stickers, the avatar, group
    /// pictures and receipts.
    const VINTAGES: [usize; 5] = [770, 955, 969, 1001, 1181];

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
