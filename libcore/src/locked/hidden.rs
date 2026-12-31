//! Hidden chats. A hidden chat is a locked 1:1 chat whose person is sealed into its vault while it
//! is locked: contact, roster, name, avatar, profile and receipts. Unlocking restores those rows so
//! the rest of the app works unchanged; locking seals them again.
use crate::account::private_backup::Table;
use crate::account::private_backup::dump_text;
use crate::account::private_backup::dump_where;
use crate::account::private_backup::insert;
use crate::state::core;
use anyhow::{Result, anyhow, ensure};
use parking_lot::Mutex;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::LazyLock;

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
pub(crate) const COLORS: u8 = 8;
const EXTRAS_MARKER: &str = "hidden-vault-extras:";

pub(crate) fn extras_marker(conv: &[u8; 16]) -> String {
    format!("{EXTRAS_MARKER}{}", hex::encode(conv))
}

/// Hidden chats temporarily sealed for a backup while their sessions stay valid for local reads.
static BACKUP_SEALED: LazyLock<Mutex<HashSet<[u8; 16]>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

pub(crate) fn sealed_for_backup(conv: &[u8; 16]) -> bool {
    BACKUP_SEALED.lock().contains(conv)
}

struct BackupSealedGuard(Vec<[u8; 16]>);
impl BackupSealedGuard {
    fn push(&mut self, conv: [u8; 16]) {
        BACKUP_SEALED.lock().insert(conv);
        self.0.push(conv);
    }
}
impl Drop for BackupSealedGuard {
    fn drop(&mut self) {
        if !self.0.is_empty() {
            let mut set = BACKUP_SEALED.lock();
            for conv in &self.0 {
                set.remove(conv);
            }
        }
    }
}

/// Rows tied to the chat (`?1` is the conversation) or to the person (`?1` is their key).
const CHAT_ROWS: &[(&str, &str)] = &[
    ("member_read_state", "conversation_id=?1"),
    ("receipt_peers", "conversation_id=?1"),
    ("message_deletions", "conversation_id=?1"),
    ("attachment_sharing", "conversation_id=?1"),
    ("attachment_sharing_revocations", "conversation_id=?1"),
    ("message_recipients", "message_id IN (SELECT id FROM messages WHERE conversation_id=?1)"),
    // Last: the person is found through the roster until every other row is gone.
    ("conversation_members", "conversation_id=?1"),
];
/// Kept while a group we share still shows them, as it would for any other member.
const PROFILE_ROWS: &[(&str, &str)] = &[
    ("peer_names", "ipk=?1"),
    ("peer_avatars", "ipk=?1"),
    ("peer_profiles", "ipk=?1"),
    ("profile_fields", "owner=?1"),
];
const NETWORK_ROWS: &[(&str, &str)] = &[
    ("presence_contacts", "peer=?1"),
    ("presence_interest", "peer=?1"),
    ("profile_publication", "owner=?1"),
];
const PEER_PREFS: &str = "key IN ('nickname:' || ?1, 'blocked:' || ?1, 'checked:' || ?1) \
    OR key LIKE 'profile-peer:' || ?1 || ':%' OR key LIKE 'profile-sent:' || ?1 || ':%'";

#[derive(Serialize, Deserialize)]
struct Person {
    ipk: [u8; 32],
    title: String,
    senders: Vec<String>,
    contacts: Vec<Table>,
    network: Vec<Table>,
    messages: Vec<Table>,
}

#[derive(Serialize, Deserialize)]
struct Extras {
    network: Vec<Table>,
    messages: Vec<Table>,
}

fn format_extras(captured: bool, profile: bool, blobs: &[Vec<u8>]) -> String {
    let mut value = String::from(if captured { "1" } else { "0" });
    value.push(if profile { '1' } else { '0' });
    for (i, blob) in blobs.iter().enumerate() {
        value.push(if i == 0 { '|' } else { ',' });
        value.push_str(&hex::encode(blob));
    }
    value
}

fn parse_extras(value: &str) -> Result<(bool, bool, Vec<Vec<u8>>)> {
    let (captured, profile, rest) = match value {
        "0" => (false, false, None),
        "1" => (true, true, None),
        _ if value.starts_with("0|") => (false, false, Some(&value[2..])),
        _ if value.starts_with("1|") => (true, true, Some(&value[2..])),
        _ => {
            let bytes = value.as_bytes();
            let captured = match bytes.first() {
                Some(b'0') => false,
                Some(b'1') => true,
                _ => return Err(anyhow!("invalid hidden vault marker")),
            };
            let profile = match bytes.get(1) {
                Some(b'0') => false,
                Some(b'1') => true,
                _ => return Err(anyhow!("invalid hidden vault marker")),
            };
            match value.get(2..) {
                Some("") => (captured, profile, None),
                Some(rest) if rest.starts_with('|') => (captured, profile, Some(&rest[1..])),
                _ => return Err(anyhow!("invalid hidden vault marker")),
            }
        },
    };
    let blobs = match rest {
        None => Vec::new(),
        Some(rest) => rest
            .split(',')
            .map(|s| {
                if s.is_empty() {
                    return Err(anyhow!("invalid hidden vault marker"));
                }
                hex::decode(s).map_err(anyhow::Error::from)
            })
            .collect::<Result<Vec<_>>>()?,
    };
    Ok((captured, profile, blobs))
}

fn dump_extras(peer: &[u8; 32], peer_hex: &str, base: bool, profile_rows: bool) -> Result<Extras> {
    let mut extras = Extras { network: Vec::new(), messages: Vec::new() };
    if base {
        let table = dump_where(&core().db.network().lock(), "profile_publication", "owner=?1", peer)?;
        if !table.is_empty() {
            extras.network.push(table);
        }
        let conn = core().db.messages().lock();
        let table = dump_text(&conn, "app_prefs", PEER_PREFS, peer_hex)?;
        if !table.is_empty() {
            extras.messages.push(table);
        }
    }
    if profile_rows {
        {
            let conn = core().db.messages().lock();
            for (t, f) in PROFILE_ROWS {
                let table = dump_where(&conn, t, f, peer)?;
                if !table.is_empty() {
                    extras.messages.push(table);
                }
            }
        }
        let table = dump_where(&core().db.identity().lock(), "peer_device_list", "ipk=?1", peer)?;
        if !table.is_empty() {
            extras.messages.push(table);
        }
    }
    Ok(extras)
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct HiddenTag {
    pub code: String,
    /// An index into the client's tag palette.
    pub color: u8,
}
impl HiddenTag {
    pub(crate) fn encode(&self) -> String {
        format!("{}:{}", self.code, self.color)
    }
    pub(crate) fn decode(s: &str) -> Option<Self> {
        let (code, color) = s.split_once(':')?;
        Some(Self { code: code.into(), color: color.parse().ok()? })
    }
}

fn derive(context: &str, shared: &[u8; 32], extra: &[&[u8]]) -> [u8; 32] {
    let mut hash = blake3::Hasher::new_derive_key(context);
    hash.update(shared);
    for part in extra {
        hash.update(part);
    }
    *hash.finalize().as_bytes()
}
/// Recognizes the person without naming them. Only our identity secret can compute it.
pub(crate) fn marker_of(peer: &[u8; 32]) -> Result<[u8; 32]> {
    Ok(derive("promtuz 2026-12 hidden chat marker", &*crate::account::identity::hidden_key()?, &[peer]))
}

/// Identity-lock-free marker checks for callers that already hold the messages lock.
pub(crate) struct MarkerKeys {
    hidden: zeroize::Zeroizing<[u8; 32]>,
    legacy: Option<crate::account::identity::LegacyHiddenMarker>,
}
impl MarkerKeys {
    pub(crate) fn load() -> Option<Self> {
        let hidden = crate::account::identity::hidden_key().ok()?;
        let legacy = crate::account::identity::LegacyHiddenMarker::load();
        Some(Self { hidden, legacy })
    }
    pub(crate) fn hidden(&self) -> &[u8; 32] { &self.hidden }
    pub(crate) fn matches(&self, peer: &[u8; 32], marker: &[u8]) -> bool {
        derive("promtuz 2026-12 hidden chat marker", &self.hidden, &[peer]).as_slice() == marker
            || self.legacy.as_ref().is_some_and(|legacy| legacy.matches(peer, marker))
    }
}
/// The current marker, and on main the one chats hidden before 2026-12 were filed under.
// ponytail: drop the X25519 marker once no hidden chat predates the switch.
pub(crate) fn markers_of(peer: &[u8; 32]) -> Result<Vec<[u8; 32]>> {
    let marker = marker_of(peer)?;
    let mut markers = vec![marker];
    if crate::devices::is_main()
        && let Ok(shared) = crate::account::identity::shared_with(peer)
    {
        let legacy = derive("promtuz 2026-11 hidden chat marker", &shared, &[]);
        if legacy != marker {
            markers.push(legacy);
        }
    }
    Ok(markers)
}
/// Two characters and a color, as the design shows. A counter breaks collisions among our own.
fn tag_of(peer: &[u8; 32], conv: &[u8; 16], counter: u8) -> Result<HiddenTag> {
    let h = derive("promtuz 2026-12 hidden chat tag", &*crate::account::identity::hidden_key()?, &[peer, conv, &[counter]]);
    let bits = u16::from_be_bytes([h[0], h[1]]);
    let code = [5, 0].iter().map(|s| ALPHABET[((bits >> s) & 31) as usize] as char).collect();
    Ok(HiddenTag { code, color: h[2] % COLORS })
}

pub(crate) fn is_hidden_tx(conn: &Connection, conv: &[u8; 16]) -> Result<bool> {
    Ok(conn
        .query_row("SELECT hidden FROM private_conversations WHERE conversation_id=?1", [conv], |r| r.get(0))
        .optional()?
        .unwrap_or(false))
}
pub(crate) fn is_hidden(conv: &[u8; 16]) -> bool {
    is_hidden_tx(&core().db.messages().lock(), conv).unwrap_or(false)
}
pub(crate) fn vault_present(conv: &[u8; 16]) -> bool {
    core()
        .db
        .messages()
        .lock()
        .query_row(
            "SELECT hidden=1 AND vault IS NOT NULL FROM private_conversations WHERE conversation_id=?1",
            [conv],
            |r| r.get(0),
        )
        .unwrap_or(false)
}
/// Hidden and locked: nothing outside the vault may mention the chat.
pub(crate) fn is_concealed(conv: &[u8; 16]) -> bool {
    let conn = core().db.messages().lock();
    let row: Option<(bool, bool)> = conn
        .query_row(
            "SELECT hidden,vault IS NOT NULL FROM private_conversations WHERE conversation_id=?1",
            [conv],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .ok()
        .flatten();
    let Some((true, vault)) = row else { return false };
    vault || sealed_for_backup(conv) || !core().db.sessions.read().contains_key(conv)
}
pub(crate) fn tag(conv: &[u8; 16]) -> Option<HiddenTag> {
    let conn = core().db.messages().lock();
    let tag: Option<String> = conn
        .query_row("SELECT tag FROM private_conversations WHERE conversation_id=?1 AND hidden=1", [conv], |r| r.get(0))
        .optional()
        .ok()
        .flatten()
        .flatten();
    tag.as_deref().and_then(HiddenTag::decode)
}

/// The marker standing in for `sender` while their hidden chat is sealed, as the chat is filed.
pub(crate) struct SenderKeys {
    sync_key: Option<[u8; 32]>,
    markers: Vec<[u8; 32]>,
}
/// Derived before taking the messages lock, so resolution and the caller's SQL share one lock.
pub(crate) fn sender_keys(sender: &[u8; 32]) -> SenderKeys {
    SenderKeys {
        sync_key: crate::locked::sync::peer_sync_key(sender).ok(),
        markers: markers_of(sender).unwrap_or_default(),
    }
}
pub(crate) fn concealed_sender_tx(conn: &Connection, keys: &SenderKeys) -> Option<([u8; 32], [u8; 16])> {
    let any: bool = conn
        .query_row("SELECT EXISTS(SELECT 1 FROM private_conversations WHERE hidden=1 AND vault IS NOT NULL)", [], |r| r.get(0))
        .ok()?;
    if !any {
        return None;
    }
    // The derived key names the person even while their marker is one this device can't derive.
    if let Some(key) = &keys.sync_key
        && let Some(found) = conn
            .query_row(
                "SELECT marker,conversation_id FROM private_conversations WHERE hidden=1 AND vault IS NOT NULL AND sync_key=?1",
                [key.as_slice()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten()
    {
        return Some(found);
    }
    let marker = keys.markers.first()?;
    let legacy = keys.markers.get(1).unwrap_or(marker);
    conn.query_row(
        "SELECT marker,conversation_id FROM private_conversations WHERE hidden=1 AND vault IS NOT NULL AND marker IN (?1,?2)",
        [*marker, *legacy],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
    .ok()
    .flatten()
}
pub(crate) fn concealed_sender(sender: &[u8; 32]) -> Option<([u8; 32], [u8; 16])> {
    let keys = sender_keys(sender);
    let conn = core().db.messages().lock();
    concealed_sender_tx(&conn, &keys)
}
/// Our hidden chat with `peer`, sealed or open.
pub(crate) fn chat_with(peer: &[u8; 32]) -> Option<[u8; 16]> {
    let any: bool = core()
        .db
        .messages()
        .lock()
        .query_row("SELECT EXISTS(SELECT 1 FROM private_conversations WHERE hidden=1)", [], |r| r.get(0))
        .ok()?;
    if !any {
        return None;
    }
    if let Ok(key) = crate::locked::sync::peer_sync_key(peer) {
        let conn = core().db.messages().lock();
        if let Some(found) = conn
            .query_row(
                "SELECT conversation_id FROM private_conversations WHERE hidden=1 AND sync_key=?1",
                [key.as_slice()],
                |r| r.get(0),
            )
            .optional()
            .ok()?
        {
            return Some(found);
        }
    }
    let markers = markers_of(peer).ok()?;
    let legacy = *markers.get(1).unwrap_or(&markers[0]);
    core()
        .db
        .messages()
        .lock()
        .query_row(
            "SELECT conversation_id FROM private_conversations WHERE hidden=1 AND marker IN (?1,?2)",
            [markers[0], legacy],
            |r| r.get(0),
        )
        .optional()
        .ok()?
}

pub(crate) fn fresh_tag(peer: &[u8; 32], conv: &[u8; 16]) -> Result<HiddenTag> {
    let taken: Vec<String> = store::all(
        &core().db.messages().lock(),
        "SELECT tag FROM private_conversations WHERE hidden=1 AND tag IS NOT NULL AND conversation_id<>?1",
        [conv],
        |r| r.get(0),
    )?;
    (0..=u8::MAX)
        .map(|n| tag_of(peer, conv, n))
        .find(|t| t.as_ref().map_or(true, |t| !taken.iter().any(|s| HiddenTag::decode(s).is_some_and(|o| o.code == t.code))))
        .ok_or_else(|| anyhow!("no free tag"))?
}

/// The chat must already be locked. An open session stays open; the person is sealed on lock.
pub(crate) fn hide(conv: &[u8; 16]) -> Result<HiddenTag> {
    let _configuration = core().private_configuration.lock();
    let peer = {
        let me = crate::account::identity::Identity::local_ipk();
        let conn = core().db.messages().lock();
        let direct = crate::chats::conversation::Conversation::get_tx(&conn, conv)
            .is_some_and(|c| c.kind == crate::chats::conversation::KIND_DIRECT);
        ensure!(direct, "Only a chat with one person can be hidden");
        ensure!(store::vault::is_private_tx(&conn, conv)?, "Lock the chat first");
        ensure!(!is_hidden_tx(&conn, conv)?, "Chat is already hidden");
        crate::chats::conversation::Conversation::peer_of_tx(&conn, conv, me).ok_or_else(|| anyhow!("Chat not found"))?
    };
    let marker = marker_of(&peer)?;
    let tag = fresh_tag(&peer, conv)?;
    let sync_key = crate::locked::sync::peer_sync_key(&peer).ok();
    let conn = core().db.messages().lock();
    conn.execute(
        "UPDATE private_conversations SET hidden=1,marker=?2,tag=?3,vault=NULL,
            sync_key=COALESCE(sync_key, ?4) WHERE conversation_id=?1",
        params![conv, marker, tag.encode(), sync_key.as_ref().map(|k| k.as_slice())],
    )?;
    drop(conn);
    seal_held(conv)?;
    Ok(tag)
}

/// Back to an ordinary locked chat. The person's rows are already restored by the open session.
pub(crate) fn unhide(conv: &[u8; 16]) -> Result<()> {
    let _configuration = core().private_configuration.lock();
    ensure!(core().db.sessions.read().contains_key(conv), "Chat is locked");
    let conn = core().db.messages().lock();
    ensure!(is_hidden_tx(&conn, conv)?, "Chat is not hidden");
    ensure!(
        conn.query_row("SELECT vault IS NULL FROM private_conversations WHERE conversation_id=?1", [conv], |r| r.get::<_, bool>(0))?,
        "Chat is locked"
    );
    conn.execute(
        "UPDATE private_conversations SET hidden=0,marker=NULL,tag=NULL,vault=NULL WHERE conversation_id=?1",
        [conv],
    )?;
    Ok(())
}

fn shares_a_group(conn: &Connection, conv: &[u8; 16], peer: &[u8; 32]) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM conversation_members m JOIN conversations c ON c.id=m.conversation_id
            WHERE m.member_ipk=?1 AND c.id<>?2 AND c.kind=?3)",
        params![peer, conv, crate::chats::conversation::KIND_GROUP],
        |r| r.get(0),
    )?)
}

/// A sealed legacy vault has no roster; leftover private extras still name the same marker.
fn marker_peer(marker: &[u8]) -> Option<[u8; 32]> {
    let mut candidates = HashSet::new();
    {
        let conn = core().db.messages().lock();
        let keys = store::all(
            &conn,
            "SELECT key FROM app_prefs WHERE key LIKE 'nickname:%' OR key LIKE 'blocked:%' OR key LIKE 'checked:%' \
                OR key LIKE 'profile-peer:%' OR key LIKE 'profile-sent:%'",
            [],
            |r| r.get::<_, String>(0),
        )
        .unwrap_or_default();
        for key in keys {
            let Some((prefix, rest)) = key.split_once(':') else { continue };
            let hex = if prefix.starts_with("profile-") { rest.split(':').next().unwrap_or("") } else { rest };
            if let Ok(bytes) = hex::decode(hex)
                && let Ok(peer) = <[u8; 32]>::try_from(bytes)
            {
                candidates.insert(peer);
            }
        }
        for (t, f) in PROFILE_ROWS {
            let column = f.split('=').next().unwrap_or("");
            let rows = store::all(&conn, &format!("SELECT {column} FROM {t}"), [], |r| r.get::<_, Vec<u8>>(0))
                .unwrap_or_default();
            for row in rows {
                if let Ok(peer) = <[u8; 32]>::try_from(row) {
                    candidates.insert(peer);
                }
            }
        }
    }
    for rows in [
        store::all(&core().db.identity().lock(), "SELECT ipk FROM peer_device_list", [], |r| r.get::<_, Vec<u8>>(0)),
    ] {
        for row in rows.unwrap_or_default() {
            if let Ok(peer) = <[u8; 32]>::try_from(row) {
                candidates.insert(peer);
            }
        }
    }
    {
        let rows = store::all(
            &core().db.network().lock(),
            "SELECT owner FROM profile_publication",
            [],
            |r| r.get::<_, Vec<u8>>(0),
        )
        .unwrap_or_default();
        for row in rows {
            if let Ok(peer) = <[u8; 32]>::try_from(row) {
                candidates.insert(peer);
            }
        }
    }
    candidates.into_iter().find(|peer| {
        markers_of(peer).ok().is_some_and(|markers| markers.iter().any(|m| m.as_slice() == marker))
    })
}

/// Seals the person of a hidden chat that is not open. Idempotent and safe to resume: the vault is
/// written first, then rows are removed with the roster last, so the person stays findable until
/// the end. A vault already present is authoritative and is never rebuilt.
pub(crate) fn seal(conv: &[u8; 16]) -> Result<()> {
    let _configuration = core().private_configuration.lock();
    seal_held(conv)
}
/// `seal` for a caller already holding the private configuration lock.
pub(crate) fn seal_held(conv: &[u8; 16]) -> Result<()> {
    seal_impl(conv, false)
}

/// Seals a hidden chat for a backup even though its session stays open; `open` restores it.
pub(crate) fn seal_held_forced(conv: &[u8; 16]) -> Result<()> {
    let _configuration = core().private_configuration.lock();
    seal_impl(conv, true)
}

fn seal_impl(conv: &[u8; 16], force: bool) -> Result<()> {
    if !force && core().db.sessions.read().contains_key(conv) {
        return Ok(());
    }
    let me = crate::account::identity::Identity::local_ipk();
    let (peer, vault, public, stored_marker, extras_value) = {
        let conn = core().db.messages().lock();
        let row = conn
            .query_row(
                "SELECT hidden,vault,public_key,marker FROM private_conversations WHERE conversation_id=?1",
                [conv],
                |r| Ok((r.get::<_, bool>(0)?, r.get::<_, Option<Vec<u8>>>(1)?, r.get::<_, Vec<u8>>(2)?, r.get::<_, Option<Vec<u8>>>(3)?)),
            )
            .optional()?;
        let Some((true, vault, public, marker)) = row else { return Ok(()) };
        let extras = crate::sync::app_prefs::get_tx(&conn, &extras_marker(conv));
        let peer = crate::chats::conversation::Conversation::peer_of_tx(&conn, conv, me);
        (peer, vault, public, marker, extras)
    };
    let Some(peer) = peer.or_else(|| {
        vault.as_ref()?;
        marker_peer(stored_marker.as_deref()?)
    }) else { return Ok(()) };
    let fresh = vault.is_none();
    let peer_hex = hex::encode(peer);
    let marker = marker_of(&peer)?;
    let old_marker = stored_marker.as_deref().and_then(|m| <[u8; 32]>::try_from(m).ok());
    let profile = !shares_a_group(&core().db.messages().lock(), conv, &peer)?;
    let (mut captured_profile, mut last_profile, mut blobs) = if fresh {
        (profile, profile, Vec::new())
    } else {
        match extras_value.as_deref() {
            Some(value) => parse_extras(value)?,
            None => (false, false, Vec::new()),
        }
    };
    let sealed = if fresh {
        let person = {
            let contacts = vec![dump_where(&core().db.contacts().lock(), "contacts", "ipk=?1", &peer)?];
            let network = NETWORK_ROWS
                .iter()
                .map(|(t, f)| dump_where(&core().db.network().lock(), t, f, &peer))
                .collect::<Result<Vec<_>>>()?;
            let conn = core().db.messages().lock();
            let mut messages = Vec::new();
            for (t, f) in CHAT_ROWS {
                messages.push(dump_where(&conn, t, f, conv)?);
            }
            if profile {
                for (t, f) in PROFILE_ROWS {
                    messages.push(dump_where(&conn, t, f, &peer)?);
                }
                messages.push(dump_where(&core().db.identity().lock(), "peer_device_list", "ipk=?1", &peer)?);
            }
            messages.push(dump_text(&conn, "app_prefs", PEER_PREFS, &peer_hex)?);
            Person {
                ipk: peer,
                title: conn.query_row("SELECT title FROM conversations WHERE id=?1", [conv], |r| r.get(0))?,
                senders: store::all(
                    &conn,
                    "SELECT id FROM messages WHERE conversation_id=?1 AND sender_ipk=?2",
                    params![conv, peer],
                    |r| r.get(0),
                )?,
                contacts,
                network,
                messages,
            }
        };
        Some(store::vault::seal_with_public(conv, &public, &zeroize::Zeroizing::new(postcard::to_allocvec(&person)?))?)
    } else {
        None
    };
    if !fresh {
        let migrating = extras_value.is_none();
        if migrating || (profile && (!captured_profile || !last_profile)) {
            let extras = dump_extras(&peer, &peer_hex, migrating, profile)?;
            if !extras.network.is_empty() || !extras.messages.is_empty() {
                let blob = store::vault::seal_with_public(
                    conv,
                    &public,
                    &zeroize::Zeroizing::new(postcard::to_allocvec(&extras)?),
                )?;
                blobs.push(blob);
            }
            if profile {
                captured_profile = true;
            }
        }
        last_profile = profile;
    }
    let marker_value = format_extras(captured_profile, last_profile, &blobs);
    {
        let mut conn = core().db.messages().lock();
        let tx = conn.transaction()?;
        if let Some(sealed) = &sealed {
            tx.execute(
                "UPDATE private_conversations SET vault=?2,marker=?3 WHERE conversation_id=?1 AND hidden=1",
                params![conv, sealed.as_slice(), marker],
            )?;
        } else {
            tx.execute(
                "UPDATE private_conversations SET marker=?2 WHERE conversation_id=?1 AND hidden=1",
                params![conv, marker],
            )?;
        }
        tx.execute(
            "INSERT OR REPLACE INTO app_prefs(key,value) VALUES(?1,?2)",
            params![extras_marker(conv), marker_value.as_str()],
        )?;
        for from in [peer, old_marker.unwrap_or(marker)] {
            if from != marker {
                tx.execute(
                    "UPDATE OR IGNORE seen_dispatch SET sender_ipk=?2 WHERE sender_ipk=?1",
                    params![from, marker],
                )?;
                tx.execute("DELETE FROM seen_dispatch WHERE sender_ipk=?1", [from])?;
            }
        }
        tx.commit()?;
    }
    if let Some(gid) = crate::chats::conversation::Conversation::group_of(conv) {
        let mls = core().db.mls();
        let mut conn = mls.lock();
        let tx = conn.transaction()?;
        let buffered: Vec<(i64, [u8; 32], Vec<u8>)> = store::all(
            &tx,
            "SELECT rowid,sender,envelope FROM mls_private_inbox WHERE group_id=?1 AND hidden=0",
            [gid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        for (row, sender, envelope) in buffered {
            let wrapped = store::vault::seal_with_public(conv, &public, &zeroize::Zeroizing::new(postcard::to_allocvec(&(sender, envelope))?))?;
            tx.execute(
                "UPDATE OR IGNORE mls_private_inbox SET sender=?2,envelope=?3,hidden=1 WHERE rowid=?1",
                params![row, marker, wrapped],
            )?;
        }
        tx.commit()?;
    }
    core().db.contacts().lock().execute("DELETE FROM contacts WHERE ipk=?1", [peer])?;
    if profile && captured_profile {
        core().db.identity().lock().execute("DELETE FROM peer_device_list WHERE ipk=?1", [peer])?;
    }
    // Pending deliveries still need the key; dead ones are never retried.
    core().db.outbox().lock().execute("DELETE FROM outbox WHERE target_ipk=?1 AND state=1", [peer])?;
    {
        let conn = core().db.network().lock();
        for (t, f) in NETWORK_ROWS {
            conn.execute(&format!("DELETE FROM {t} WHERE {f}"), [peer])?;
        }
    }
    let mut conn = core().db.messages().lock();
    let tx = conn.transaction()?;
    tx.execute("UPDATE messages SET sender_ipk=NULL WHERE conversation_id=?1 AND sender_ipk=?2", params![conv, peer])?;
    tx.execute("UPDATE conversations SET title='' WHERE id=?1", [conv])?;
    tx.execute(&format!("DELETE FROM app_prefs WHERE {PEER_PREFS}"), [peer_hex.as_str()])?;
    if profile && captured_profile {
        for (t, f) in PROFILE_ROWS {
            tx.execute(&format!("DELETE FROM {t} WHERE {f}"), [peer])?;
        }
    }
    for (t, f) in CHAT_ROWS {
        tx.execute(&format!("DELETE FROM {t} WHERE {f}"), [conv])?;
    }
    tx.commit()?;
    let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    drop(conn);
    for db in [core().db.contacts(), core().db.network(), core().db.outbox()] {
        let _ = db.lock().execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    }
    crate::people::avatar::notify_changed();
    Ok(())
}

/// Restores the person for an open session. The vault is cleared last, so an interrupted restore
/// leaves it authoritative and the next `seal` finishes removing whatever was restored.
pub(crate) fn open(conv: &[u8; 16]) -> Result<()> {
    let _configuration = core().private_configuration.lock();
    // A lock since the session began has already sealed the person again.
    if !core().db.sessions.read().contains_key(conv) {
        return Ok(());
    }
    let (vault, extras_value) = {
        let conn = core().db.messages().lock();
        let vault: Option<Vec<u8>> = conn
            .query_row("SELECT vault FROM private_conversations WHERE conversation_id=?1 AND hidden=1", [conv], |r| r.get(0))
            .optional()?
            .flatten();
        let extras = crate::sync::app_prefs::get_tx(&conn, &extras_marker(conv));
        (vault, extras)
    };
    let Some(vault) = vault else { return Ok(()) };
    let mut person: Person = postcard::from_bytes(&zeroize::Zeroizing::new(store::vault::open_bytes(conv, &vault)?))?;
    if let Some(value) = extras_value {
        let (mut network, mut messages) = (Vec::new(), Vec::new());
        for blob in parse_extras(&value)?.2 {
            let bytes = store::vault::open_bytes(conv, &blob)?;
            let extras: Extras = postcard::from_bytes(&zeroize::Zeroizing::new(bytes))?;
            network.extend(extras.network);
            messages.extend(extras.messages);
        }
        network.append(&mut person.network);
        messages.append(&mut person.messages);
        person.network = network;
        person.messages = messages;
    }
    let peer_hex = hex::encode(person.ipk);
    let stored_marker: Option<Vec<u8>> = core()
        .db
        .messages()
        .lock()
        .query_row("SELECT marker FROM private_conversations WHERE conversation_id=?1", [conv], |r| r.get(0))
        .optional()?
        .flatten();
    let mut markers = markers_of(&person.ipk)?;
    if let Some(marker) = stored_marker.and_then(|m| <[u8; 32]>::try_from(m).ok())
        && !markers.contains(&marker)
    {
        markers.push(marker);
    }
    // Restore the roster while the vault still names the person, so a crash leaves `seal_all`
    // able to find and reseal any restored rows.
    let staged = (|| -> Result<()> {
        let mut conn = core().db.messages().lock();
        let tx = conn.transaction()?;
        for table in &person.messages {
            if table.name() != "peer_device_list" {
                insert(&tx, table)?;
            }
        }
        for id in &person.senders {
            tx.execute("UPDATE messages SET sender_ipk=?2 WHERE id=?1", params![id, person.ipk])?;
        }
        tx.execute("UPDATE conversations SET title=?2 WHERE id=?1 AND title=''", params![conv, person.title])?;
        tx.commit()?;
        Ok(())
    })();
    staged?;
    let finished = (|| -> Result<()> {
        for table in &person.contacts {
            insert(&core().db.contacts().lock(), table)?;
        }
        for table in &person.network {
            insert(&core().db.network().lock(), table)?;
        }
        for table in &person.messages {
            if table.name() == "peer_device_list" {
                insert(&core().db.identity().lock(), table)?;
            }
        }
        let mut conn = core().db.messages().lock();
        let tx = conn.transaction()?;
        for marker in &markers {
            tx.execute(
                "UPDATE OR IGNORE seen_dispatch SET sender_ipk=?2 WHERE sender_ipk=?1",
                params![marker, person.ipk],
            )?;
            tx.execute("DELETE FROM seen_dispatch WHERE sender_ipk=?1", params![marker])?;
        }
        tx.execute("DELETE FROM app_prefs WHERE key=?1", [extras_marker(conv)])?;
        tx.execute("UPDATE private_conversations SET vault=NULL WHERE conversation_id=?1", [conv])?;
        tx.commit()?;
        Ok(())
    })();
    if let Err(error) = finished {
        let profile = !shares_a_group(&core().db.messages().lock(), conv, &person.ipk).unwrap_or(true);
        let reseal = seal_impl(conv, true).err();
        let contacts = core()
            .db
            .contacts()
            .lock()
            .execute("DELETE FROM contacts WHERE ipk=?1", [person.ipk])
            .map(|_| ())
            .map_err(anyhow::Error::from);
        let restored_publication = person.network.iter().any(|table| table.name() == "profile_publication");
        let network = (|| -> Result<()> {
            let mut conn = core().db.network().lock();
            let tx = conn.transaction()?;
            for (t, f) in NETWORK_ROWS {
                if *t == "profile_publication" && !restored_publication {
                    continue;
                }
                tx.execute(&format!("DELETE FROM {t} WHERE {f}"), [person.ipk])?;
            }
            tx.commit()?;
            Ok(())
        })();
        let restored_devices = person.messages.iter().any(|table| table.name() == "peer_device_list");
        let identity = (|| -> Result<()> {
            if restored_devices && profile {
                core().db.identity().lock().execute("DELETE FROM peer_device_list WHERE ipk=?1", [person.ipk])?;
            }
            Ok(())
        })();
        let restored_prefs = person.messages.iter().any(|table| table.name() == "app_prefs");
        let messages = (|| -> Result<()> {
            let mut conn = core().db.messages().lock();
            let tx = conn.transaction()?;
            for id in &person.senders {
                tx.execute(
                    "UPDATE messages SET sender_ipk=NULL WHERE id=?1 AND sender_ipk=?2",
                    params![id, person.ipk],
                )?;
            }
            tx.execute("UPDATE conversations SET title='' WHERE id=?1", [conv])?;
            if restored_prefs {
                tx.execute(&format!("DELETE FROM app_prefs WHERE {PEER_PREFS}"), [peer_hex.as_str()])?;
            }
            if profile && person.messages.iter().any(|table| PROFILE_ROWS.iter().any(|(name, _)| *name == table.name())) {
                for (t, f) in PROFILE_ROWS {
                    tx.execute(&format!("DELETE FROM {t} WHERE {f}"), [person.ipk])?;
                }
            }
            for (t, f) in CHAT_ROWS {
                tx.execute(&format!("DELETE FROM {t} WHERE {f}"), [conv])?;
            }
            tx.commit()?;
            Ok(())
        })();
        let failed: Vec<String> = [reseal, contacts.err(), network.err(), identity.err(), messages.err()]
            .into_iter()
            .flatten()
            .map(|e| format!("{e:#}"))
            .collect();
        if !failed.is_empty() {
            return Err(anyhow!("{error:#}; could not reseal after a failed restore: {}", failed.join("; ")));
        }
        return Err(error);
    }
    if !sealed_for_backup(conv) {
        crate::locked::sessions_changed();
        crate::people::avatar::notify_changed();
    }
    Ok(())
}

/// Seals every hidden chat whose session is closed: on lock, and at startup after a crash.
pub(crate) fn seal_all() {
    let ids: Vec<[u8; 16]> = store::all(
        &core().db.messages().lock(),
        "SELECT conversation_id FROM private_conversations WHERE hidden=1",
        [],
        |r| r.get(0),
    )
    .unwrap_or_default();
    for conv in ids {
        if let Err(error) = seal(&conv) {
            log::warn!("HIDDEN: a chat stays unsealed until the next lock: {error:#}");
        }
    }
}

/// Seals every hidden chat for the duration of `f`, then reopens the ones that were open. A lock
/// during `f` closes them for good.
pub(crate) fn sealed_during<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    // Normal private work waits on the sealed window, while a lock skips it and bumps the epoch.
    let _window = crate::locked::sync::sealed_window();
    let mut guard = BackupSealedGuard(Vec::new());
    let (epoch, sealed, sealing) = {
        let _apply = crate::locked::sync::apply_unsealed();
        let unsealed: Vec<[u8; 16]> = store::all(
            &core().db.messages().lock(),
            "SELECT conversation_id FROM private_conversations WHERE hidden=1 AND vault IS NULL",
            [],
            |r| r.get(0),
        )?;
        let epoch = core().private_lock_epoch.load(std::sync::atomic::Ordering::SeqCst);
        let mut sealed = Vec::with_capacity(unsealed.len());
        let mut sealing = Ok(());
        for conv in &unsealed {
            sealed.push(*conv);
            guard.push(*conv);
            if let Err(error) = seal_held_forced(conv) {
                sealing = Err(error);
                break;
            }
        }
        (epoch, sealed, sealing)
    };
    let result = match sealing {
        Ok(()) => f(),
        Err(error) => Err(error),
    };
    let mut reopened = Vec::new();
    let mut failed_open = false;
    if epoch == core().private_lock_epoch.load(std::sync::atomic::Ordering::SeqCst) {
        let _apply = crate::locked::sync::apply_unsealed();
        for conv in &sealed {
            let open_now = core().db.sessions.read().contains_key(conv);
            if let Err(error) = open(conv) {
                log::warn!("HIDDEN: could not restore an open chat: {error:#}");
                if open_now {
                    core().db.sessions.write().remove(conv);
                    core().db.generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    failed_open = true;
                }
                if let Err(cleanup) = seal_held_forced(conv) {
                    log::warn!("HIDDEN: could not reseal after a failed restore: {cleanup:#}");
                }
                continue;
            }
            if open_now {
                reopened.push(*conv);
            }
        }
    }
    drop(guard);
    if failed_open || !reopened.is_empty() {
        crate::locked::sessions_changed();
        crate::people::avatar::notify_changed();
    }
    for conv in reopened {
        // Messages that arrived while it was sealed waited in the private inbox.
        core().spawn(async move {
            if let Err(error) = crate::locked::transport::drain(conv).await {
                log::warn!("PRIVATE: buffered inbox remains pending: {error:#}");
            }
        });
    }
    result
}

#[cfg(test)]
mod tests {
    use crate::api::privacy::*;
    use crate::people::contact::Contact;
    use crate::chats::conversation::Conversation;
    use crate::chats::message::Message;
    use crate::chats::seen::Seen;
    use rusqlite::Connection;

    /// Every row in `conn` holding `peer` in any column.
    fn mentions(conn: &Connection, peer: &[u8; 32]) -> Vec<String> {
        let tables: Vec<String> = store::all(conn, "SELECT name FROM sqlite_master WHERE type='table'", [], |r| r.get(0)).unwrap();
        let mut found = Vec::new();
        for table in tables {
            let columns: Vec<String> = store::all(conn, &format!("PRAGMA table_info({table})"), [], |r| r.get(1)).unwrap();
            for column in columns {
                let n: u32 = conn
                    .query_row(&format!("SELECT count(*) FROM {table} WHERE \"{column}\"=?1"), [peer], |r| r.get(0))
                    .unwrap();
                if n > 0 {
                    found.push(format!("{table}.{column}"));
                }
            }
        }
        found
    }
    fn everywhere(scope: &crate::test_support::ScopedCore, peer: &[u8; 32]) -> Vec<String> {
        let db = scope.core.db;
        let mut found = mentions(&db.messages().lock(), peer);
        found.extend(mentions(&db.contacts().lock(), peer));
        found.extend(mentions(&db.network().lock(), peer));
        found.extend(mentions(&db.mls().lock(), peer));
        found.extend(mentions(&db.outbox().lock(), peer));
        found.extend(mentions(&db.identity().lock(), peer));
        found
    }
    fn peer_prefs(scope: &crate::test_support::ScopedCore, peer: &[u8; 32]) -> bool {
        scope.core.db.messages().lock().query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM app_prefs WHERE {})", super::PEER_PREFS),
            [hex::encode(peer)],
            |r| r.get(0),
        ).unwrap()
    }

    fn chat(scope: &crate::test_support::ScopedCore) -> ([u8; 32], [u8; 16]) {
        crate::test_support::data::identity(&scope.core.db.identity().lock(), 1);
        let peer = ed25519_dalek::SigningKey::from_bytes(&[2; 32]).verifying_key().to_bytes();
        {
            let db = scope.core.db.contacts().lock();
            Contact::save_pending_tx(&db, peer, "Lennox", 0).unwrap();
            Contact::mark_paired_tx(&db, &peer).unwrap();
        }
        let conv = Conversation::for_peer(&peer).unwrap();
        let db = scope.core.db.messages();
        db.lock().execute("UPDATE conversations SET mls_group_id=?2,title='Len' WHERE id=?1", rusqlite::params![conv, [3u8; 32]]).unwrap();
        db.lock().execute("INSERT INTO peer_names(ipk,name,updated_at) VALUES(?1,'Lennox',0)", [peer]).unwrap();
        scope.core.db.network().lock().execute("INSERT INTO presence_interest(peer) VALUES(?1)", [peer]).unwrap();
        scope.core.db.network().lock().execute(
            "INSERT INTO profile_publication(owner,field,fingerprint,publication) VALUES(?1,0,X'01',X'02')",
            [peer],
        ).unwrap();
        scope.core.db.identity().lock().execute(
            "INSERT INTO peer_device_list(ipk,list,fetched_at) VALUES(?1,X'01',0)",
            [peer],
        ).unwrap();
        {
            let conn = scope.core.db.messages().lock();
            let peer_hex = hex::encode(peer);
            crate::sync::app_prefs::set_tx(&conn, &format!("nickname:{peer_hex}"), "Lenny").unwrap();
            crate::sync::app_prefs::set_tx(&conn, &format!("blocked:{peer_hex}"), "Lennox").unwrap();
            crate::sync::app_prefs::set_tx(&conn, &format!("checked:{peer_hex}"), "1").unwrap();
            crate::sync::app_prefs::set_tx(&conn, &format!("profile-peer:{peer_hex}:0"), "key").unwrap();
            crate::sync::app_prefs::set_tx(&conn, &format!("profile-sent:{peer_hex}:0"), "tag").unwrap();
            crate::sync::app_prefs::set_tx(&conn, "profile-sharing:0", &format!("excluded:{peer_hex}")).unwrap();
        }
        Message::save_incoming(conv, peer, &[1; 16], "hello", 1, None).unwrap();
        Seen::record(&peer, &[1; 16], 1);
        scope.core.db.outbox().lock().execute(
            "INSERT INTO outbox(id,op_type,target_ipk,payload,created_at,state) VALUES(X'01',0,?1,X'',0,1)", [peer]).unwrap();
        (peer, conv)
    }

    #[tokio::test]
    async fn a_hidden_person_leaves_no_row_while_locked_and_returns_with_the_code() {
        let scope = crate::test_support::ScopedCore::new();
        let (peer, conv) = chat(&scope);
        let before = everywhere(&scope, &peer);
        for row in ["contacts.ipk", "conversation_members.member_ipk", "peer_names.ipk", "presence_interest.peer", "seen_dispatch.sender_ipk", "messages.sender_ipk"] {
            assert!(before.iter().any(|r| r == row), "{row} in {before:?}");
        }
        lock_conversation(conv.to_vec(), "hidden-code".into()).unwrap();
        assert!(hide_conversation(conv.to_vec(), None).is_err(), "hiding a locked chat needs its session");
        assert_eq!(crate::locked::unlock("hidden-code").unwrap(), Some(conv));
        let tag = hide_conversation(conv.to_vec(), None).unwrap();
        assert_eq!(tag.code.len(), 2);
        assert!(Contact::exists(&peer), "the open chat stays usable until it locks");
        lock_private_conversations();

        assert_eq!(everywhere(&scope, &peer), Vec::<String>::new());
        assert!(!peer_prefs(&scope, &peer));
        assert_eq!(
            crate::sync::app_prefs::get("profile-sharing:0"),
            Some(format!("excluded:{}", hex::encode(peer))),
            "an account-wide sharing policy naming the peer stays intact"
        );
        assert!(crate::sync::app_prefs::get(&super::extras_marker(&conv)).is_some());
        assert!(!crate::api::messaging::list_conversations().iter().any(|c| c.id == conv));
        assert!(!crate::api::messaging::get_conversations().iter().any(|m| m.conversation_id == conv));
        assert!(super::concealed_sender(&peer).is_some_and(|(_, c)| c == conv));
        assert!(Seen::contains(&peer, &[1; 16]), "deduplication survives sealing");
        Seen::record(&peer, &[2; 16], 2);
        assert_eq!(everywhere(&scope, &peer), Vec::<String>::new());
        assert!(!Contact::exists(&peer), "a re-add sees a stranger");
        assert_eq!(super::chat_with(&peer), Some(conv));
        assert_eq!(locked_conversation_reset_options().unwrap()[0].name, "");

        assert_eq!(crate::locked::unlock("hidden-code").unwrap(), Some(conv));
        assert!(peer_prefs(&scope, &peer));
        assert_eq!(crate::sync::app_prefs::get(&format!("nickname:{}", hex::encode(peer))), Some("Lenny".into()));
        assert_eq!(crate::sync::app_prefs::get(&format!("blocked:{}", hex::encode(peer))), Some("Lennox".into()));
        assert!(crate::api::profile::person_profile(peer.to_vec()).unwrap().checked);
        assert_eq!(
            crate::sync::app_prefs::get("profile-sharing:0"),
            Some(format!("excluded:{}", hex::encode(peer)))
        );
        let devices: u64 = scope.core.db.identity().lock()
            .query_row("SELECT count(*) FROM peer_device_list WHERE ipk=?1", [peer], |r| r.get(0)).unwrap();
        assert_eq!(devices, 1, "the peer's device list comes back with the vault");
        assert!(crate::sync::app_prefs::get(&super::extras_marker(&conv)).is_none());
        assert!(Contact::exists(&peer));
        assert_eq!(Conversation::peer_of(&conv), Some(peer));
        assert_eq!(Message::get_messages(&conv, 10, "")[0].sender_ipk, Some(peer.to_vec()));
        assert!(Seen::contains(&peer, &[2; 16]));
        let record = crate::api::messaging::list_conversations().into_iter().find(|c| c.id == conv).unwrap();
        assert!(record.hidden && record.locked);
        assert_eq!((record.title.as_str(), record.display_name.as_str()), ("Len", "Len"));
        assert_eq!(hidden_tag(conv.to_vec()).map(|t| t.code), Some(tag.code));

        lock_private_conversations();
        assert_eq!(everywhere(&scope, &peer), Vec::<String>::new());

        crate::locked::unlock("hidden-code").unwrap();
        unhide_conversation(conv.to_vec()).unwrap();
        lock_private_conversations();
        assert!(Contact::exists(&peer));
        assert!(crate::api::messaging::list_conversations().iter().any(|c| c.id == conv && c.locked && !c.hidden));
        assert_eq!(super::chat_with(&peer), None);
    }

    #[tokio::test]
    async fn resetting_a_hidden_chat_forgets_it_and_frees_the_person() {
        let scope = crate::test_support::ScopedCore::new();
        let (peer, conv) = chat(&scope);
        hide_conversation(conv.to_vec(), Some("forgotten-code".into())).unwrap();
        reset_private_conversation(conv.to_vec()).unwrap();
        assert!(Conversation::get(&conv).is_none());
        assert_eq!(super::chat_with(&peer), None);
        assert!(super::concealed_sender(&peer).is_none());
        assert!(!Contact::exists(&peer));
    }

    #[tokio::test]
    async fn a_chat_hidden_under_the_old_marker_is_still_found_and_moves_to_the_new_one() {
        let scope = crate::test_support::ScopedCore::new();
        let (peer, conv) = chat(&scope);
        hide_conversation(conv.to_vec(), Some("old-code".into())).unwrap();
        lock_private_conversations();
        let marks = super::markers_of(&peer).unwrap();
        let (new, legacy) = (marks[0], marks[1]);
        let db = scope.core.db.messages();
        db.lock().execute("UPDATE private_conversations SET marker=?2 WHERE conversation_id=?1", rusqlite::params![conv, legacy]).unwrap();
        db.lock().execute("UPDATE seen_dispatch SET sender_ipk=?2 WHERE sender_ipk=?1", rusqlite::params![new, legacy]).unwrap();
        assert_eq!(super::concealed_sender(&peer), Some((legacy, conv)));
        assert_eq!(super::chat_with(&peer), Some(conv));
        assert!(Seen::contains(&peer, &[1; 16]), "deduplication holds while sealed under the old marker");

        crate::locked::unlock("old-code").unwrap();
        assert!(Seen::contains(&peer, &[1; 16]), "deduplication filed under the old marker returns");
        lock_private_conversations();
        let marker: Vec<u8> = db.lock().query_row("SELECT marker FROM private_conversations WHERE conversation_id=?1", [conv], |r| r.get(0)).unwrap();
        assert_eq!(marker, new);
    }

    #[tokio::test]
    async fn an_interrupted_seal_finishes_from_its_vault() {
        let scope = crate::test_support::ScopedCore::new();
        let (peer, conv) = chat(&scope);
        hide_conversation(conv.to_vec(), Some("crash-code".into())).unwrap();
        // The app died while the chat was open: its session is gone, its rows are in the clear.
        scope.core.db.sessions.write().clear();
        super::seal_all();
        assert_eq!(everywhere(&scope, &peer), Vec::<String>::new());
        crate::locked::unlock("crash-code").unwrap();
        assert!(Contact::exists(&peer));
    }

    #[tokio::test]
    async fn a_cancel_during_a_backup_keeps_the_hidden_chat_open() {
        let scope = crate::test_support::ScopedCore::new();
        let (peer, conv) = chat(&scope);
        hide_conversation(conv.to_vec(), Some("backup-code".into())).unwrap();
        super::sealed_during(|| {
            crate::api::privacy::cancel_private_unlocks();
            Ok(())
        })
        .unwrap();
        assert!(scope.core.db.sessions.read().contains_key(&conv));
        assert!(Contact::exists(&peer));
    }


    #[tokio::test]
    async fn a_legacy_vault_takes_over_new_extras_on_reseal() {
        let scope = crate::test_support::ScopedCore::new();
        let (peer, conv) = chat(&scope);
        hide_conversation(conv.to_vec(), Some("legacy-code".into())).unwrap();
        let person = {
            let contacts = vec![super::dump_where(&scope.core.db.contacts().lock(), "contacts", "ipk=?1", &peer).unwrap()];
            let network: Vec<_> = super::NETWORK_ROWS[..2]
                .iter()
                .map(|(t, f)| super::dump_where(&scope.core.db.network().lock(), t, f, &peer).unwrap())
                .collect();
            let conn = scope.core.db.messages().lock();
            let mut messages: Vec<_> = super::CHAT_ROWS
                .iter()
                .map(|(t, f)| super::dump_where(&conn, t, f, &conv).unwrap())
                .collect();
            for (t, f) in super::PROFILE_ROWS {
                messages.push(super::dump_where(&conn, t, f, &peer).unwrap());
            }
            let title: String = conn.query_row("SELECT title FROM conversations WHERE id=?1", [conv], |r| r.get(0)).unwrap();
            let senders = store::all(
                &conn,
                "SELECT id FROM messages WHERE conversation_id=?1 AND sender_ipk=?2",
                rusqlite::params![conv, peer],
                |r| r.get(0),
            )
            .unwrap();
            super::Person { ipk: peer, title, senders, contacts, network, messages }
        };
        let public: Vec<u8> = scope
            .core
            .db
            .messages()
            .lock()
            .query_row("SELECT public_key FROM private_conversations WHERE conversation_id=?1", [conv], |r| r.get(0))
            .unwrap();
        let sealed = store::vault::seal_with_public(
            &conv,
            &public,
            &zeroize::Zeroizing::new(postcard::to_allocvec(&person).unwrap()),
        )
        .unwrap();
        scope.core.db.contacts().lock().execute("DELETE FROM contacts WHERE ipk=?1", [peer]).unwrap();
        {
            let net = scope.core.db.network().lock();
            for (t, f) in &super::NETWORK_ROWS[..2] {
                net.execute(&format!("DELETE FROM {t} WHERE {f}"), [peer]).unwrap();
            }
        }
        let marker = super::marker_of(&peer).unwrap();
        {
            let mut conn = scope.core.db.messages().lock();
            let tx = conn.transaction().unwrap();
            tx.execute(
                "UPDATE private_conversations SET hidden=1,vault=?2,marker=?3 WHERE conversation_id=?1",
                rusqlite::params![conv, sealed, marker],
            )
            .unwrap();
            tx.execute("UPDATE messages SET sender_ipk=NULL WHERE conversation_id=?1 AND sender_ipk=?2", rusqlite::params![conv, peer]).unwrap();
            tx.execute("UPDATE conversations SET title='' WHERE id=?1", [conv]).unwrap();
            for (t, f) in super::PROFILE_ROWS {
                tx.execute(&format!("DELETE FROM {t} WHERE {f}"), [peer]).unwrap();
            }
            for (t, f) in super::CHAT_ROWS {
                tx.execute(&format!("DELETE FROM {t} WHERE {f}"), [conv]).unwrap();
            }
            tx.execute("UPDATE OR IGNORE seen_dispatch SET sender_ipk=?2 WHERE sender_ipk=?1", rusqlite::params![peer, marker]).unwrap();
            tx.execute("DELETE FROM seen_dispatch WHERE sender_ipk=?1", [peer]).unwrap();
            tx.commit().unwrap();
        }
        scope.core.db.sessions.write().remove(&conv);
        assert!(peer_prefs(&scope, &peer));
        super::seal_all();
        assert_eq!(everywhere(&scope, &peer), Vec::<String>::new());
        assert!(!peer_prefs(&scope, &peer));
        let marker_value = crate::sync::app_prefs::get(&super::extras_marker(&conv)).unwrap();
        assert!(marker_value.starts_with("11|"), "{marker_value}");
        crate::locked::unlock("legacy-code").unwrap();
        assert!(Contact::exists(&peer));
        assert!(peer_prefs(&scope, &peer));
        let devices: u64 = scope
            .core
            .db
            .identity()
            .lock()
            .query_row("SELECT count(*) FROM peer_device_list WHERE ipk=?1", [peer], |r| r.get(0))
            .unwrap();
        assert_eq!(devices, 1);
        let publication: u64 = scope
            .core
            .db
            .network()
            .lock()
            .query_row("SELECT count(*) FROM profile_publication WHERE owner=?1", [peer], |r| r.get(0))
            .unwrap();
        assert_eq!(publication, 1);
        assert!(crate::sync::app_prefs::get(&super::extras_marker(&conv)).is_none());
    }


    #[tokio::test]
    async fn a_shared_group_profile_stays_in_the_later_supplemental_vault() {
        let scope = crate::test_support::ScopedCore::new();
        let (peer, conv) = chat(&scope);
        let group = [9u8; 16];
        {
            let conn = scope.core.db.messages().lock();
            conn.execute("INSERT INTO conversations(id,kind) VALUES(?1,?2)", rusqlite::params![group, crate::chats::conversation::KIND_GROUP]).unwrap();
            conn.execute("INSERT INTO conversation_members(conversation_id,member_ipk) VALUES(?1,?2)", rusqlite::params![group, peer]).unwrap();
        }
        hide_conversation(conv.to_vec(), Some("group-code".into())).unwrap();
        lock_private_conversations();
        assert_eq!(crate::sync::app_prefs::get(&super::extras_marker(&conv)).as_deref(), Some("00"));
        assert_eq!(store::all::<i64>(&scope.core.db.messages().lock(), "SELECT count(*) FROM peer_names WHERE ipk=?1", [peer], |r| r.get(0)).unwrap()[0], 1);
        assert_eq!(scope.core.db.identity().lock().query_row("SELECT count(*) FROM peer_device_list WHERE ipk=?1", [peer], |r| r.get::<_, i64>(0)).unwrap(), 1);
        scope.core.db.messages().lock().execute("UPDATE peer_names SET name='NewName' WHERE ipk=?1", [peer]).unwrap();
        scope.core.db.messages().lock().execute("DELETE FROM conversation_members WHERE conversation_id=?1", [group]).unwrap();
        scope.core.db.messages().lock().execute("DELETE FROM conversations WHERE id=?1", [group]).unwrap();
        super::seal_held_forced(&conv).unwrap();
        assert_eq!(everywhere(&scope, &peer), Vec::<String>::new());
        let marker = crate::sync::app_prefs::get(&super::extras_marker(&conv)).unwrap();
        assert!(marker.starts_with("11|"), "{marker}");
        crate::locked::unlock("group-code").unwrap();
        assert!(Contact::exists(&peer));
        assert_eq!(scope.core.db.messages().lock().query_row("SELECT name FROM peer_names WHERE ipk=?1", [peer], |r| r.get::<_, String>(0)).unwrap(), "NewName");
        assert_eq!(scope.core.db.identity().lock().query_row("SELECT count(*) FROM peer_device_list WHERE ipk=?1", [peer], |r| r.get::<_, i64>(0)).unwrap(), 1);
    }


    #[tokio::test]
    async fn marker_peer_reads_profile_only_legacy_rows() {
        let scope = crate::test_support::ScopedCore::new();
        let (peer, _) = chat(&scope);
        {
            let conn = scope.core.db.messages().lock();
            conn.execute(&format!("DELETE FROM app_prefs WHERE {}", super::PEER_PREFS), [hex::encode(peer)]).unwrap();
        }
        scope.core.db.identity().lock().execute("DELETE FROM peer_device_list WHERE ipk=?1", [peer]).unwrap();
        scope.core.db.network().lock().execute("DELETE FROM profile_publication WHERE owner=?1", [peer]).unwrap();
        let marker = super::marker_of(&peer).unwrap();
        assert_eq!(super::marker_peer(&marker), Some(peer));
        assert!(super::parse_extras("1junk").is_err());
        assert!(super::parse_extras("1|").is_err());
        assert!(super::parse_extras("12").is_err());
        assert!(super::parse_extras("0|zz").is_err());
        assert!(super::parse_extras("1|aa").is_ok());
    }

    #[tokio::test]
    async fn a_lock_during_a_backup_keeps_the_hidden_chat_sealed() {
        let scope = crate::test_support::ScopedCore::new();
        let (peer, conv) = chat(&scope);
        hide_conversation(conv.to_vec(), Some("backup-code".into())).unwrap();
        assert!(Contact::exists(&peer));
        super::sealed_during(|| {
            lock_private_conversations();
            Ok(())
        })
        .unwrap();
        assert!(!scope.core.db.sessions.read().contains_key(&conv));
        assert_eq!(everywhere(&scope, &peer), Vec::<String>::new());

        crate::locked::unlock("backup-code").unwrap();
        super::sealed_during(|| Ok(())).unwrap();
        assert!(Contact::exists(&peer), "without a lock the open chat comes back");
    }
}
