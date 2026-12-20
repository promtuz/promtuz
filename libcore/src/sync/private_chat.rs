//! `private`: locked and hidden chats (spec 4.7, 7.1). One full record per chat, keyed by an
//! opaque per-chat key derived from the hidden-chat key and sealed with it, so neither the person
//! nor the lock details sit in plaintext rows. Applying it seals the local copy under the same
//! public key, so the same code opens the chat everywhere; an unhide or removal waits for the
//! session it needs.

use anyhow::{Result, anyhow, ensure};
use chacha20poly1305::{
    XChaCha20Poly1305, XNonce,
    aead::{Aead, KeyInit, Payload},
};
use common::proto::sync::Collection;
use log::warn;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::data::conversation::{Conversation, KIND_DIRECT, KIND_GROUP};
use crate::state::core;

const RECORD_VERSION: u8 = 1;
const SEAL_VERSION: u8 = 1;
/// A deletion under this value retires a key a group rebind no longer uses; it is not a lock removal.
const RETIRED: &[u8] = b"retired";
/// Locally remembered removals waiting for the chat's code, so a lapsed tombstone can't be
/// republished when the chat finally opens.
const DROPPED: &str = "sync_dropped:";

fn dropped_key(key: &[u8; 32]) -> String {
    format!("{DROPPED}{}", hex::encode(key))
}

/// Carries a remembered removal over to the key a rebind gives the same chat.
fn move_dropped(conn: &Connection, old: &[u8; 32], new: &[u8; 32]) -> Result<bool> {
    let old_key = dropped_key(old);
    let Some(value) = crate::data::app_prefs::get_tx(conn, &old_key) else { return Ok(false) };
    crate::data::app_prefs::set_tx(conn, &dropped_key(new), &value)?;
    crate::data::app_prefs::remove_tx(conn, &old_key)?;
    Ok(true)
}

/// Retires a key that a group rebind no longer maps to its chat, so old records can't relock it.
fn retire_key_on(conn: &Connection, key: &[u8; 32], origin: Option<common::proto::device::DeviceId>) -> Result<()> {
    let Some(origin) = origin else { return Ok(()) };
    let entry = common::proto::sync::Entry {
        collection: Collection::Private,
        key: key.to_vec(),
        value: RETIRED.to_vec(),
        deleted: true,
        hlc: super::next_hlc(conn)?,
        origin,
    };
    if super::merge(conn, &entry)? {
        super::queue(entry);
    }
    Ok(())
}

fn marker_matches(rec: &Record, marker: &[u8], keys: Option<&crate::hidden::MarkerKeys>) -> bool {
    if rec.kind != KIND_DIRECT || !rec.hidden {
        return false;
    }
    if rec.marker.as_deref() == Some(marker) {
        return true;
    }
    rec.peer
        .as_deref()
        .and_then(|p| <[u8; 32]>::try_from(p).ok())
        .is_some_and(|peer| keys.is_some_and(|keys| keys.matches(&peer, marker)))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Record {
    version: u8,
    kind: u8,
    peer: Option<Vec<u8>>,
    group: Option<Vec<u8>>,
    public_key: Vec<u8>,
    salt: Vec<u8>,
    wrapped_key: Vec<u8>,
    wrap_aad: Vec<u8>,
    pin: bool,
    locked_at: u64,
    hidden: bool,
    tag: Option<String>,
    marker: Option<Vec<u8>>,
}

struct Local {
    salt: Vec<u8>,
    public_key: Vec<u8>,
    wrapped_key: Vec<u8>,
    wrap_aad: Option<Vec<u8>>,
    pin: bool,
    locked_at: u64,
    hidden: bool,
    tag: Option<String>,
    marker: Option<Vec<u8>>,
    sync_key: Option<Vec<u8>>,
    vault: bool,
}

static APPLY: std::sync::LazyLock<parking_lot::ReentrantMutex<()>> =
    std::sync::LazyLock::new(|| parking_lot::ReentrantMutex::new(()));

struct Gate {
    sealed: bool,
    readers: usize,
}
static GATE: std::sync::Mutex<Gate> = std::sync::Mutex::new(Gate { sealed: false, readers: 0 });
static GATE_CV: std::sync::Condvar = std::sync::Condvar::new();

#[must_use]
pub(crate) struct GateRead {
    active: bool,
}
impl GateRead {
    pub(crate) fn idle() -> Self {
        Self { active: false }
    }
}
impl Drop for GateRead {
    fn drop(&mut self) {
        if self.active {
            let mut gate = GATE.lock().unwrap_or_else(|p| p.into_inner());
            gate.readers = gate.readers.saturating_sub(1);
            GATE_CV.notify_all();
        }
    }
}

struct GateWrite;
impl Drop for GateWrite {
    fn drop(&mut self) {
        let mut gate = GATE.lock().unwrap_or_else(|p| p.into_inner());
        gate.sealed = false;
        GATE_CV.notify_all();
    }
}

pub(crate) fn gate_read() -> GateRead {
    let mut gate = GATE.lock().unwrap_or_else(|p| p.into_inner());
    while gate.sealed {
        gate = GATE_CV.wait(gate).unwrap_or_else(|p| p.into_inner());
    }
    gate.readers += 1;
    GateRead { active: true }
}

/// Blocks private chats that open or change local state while a backup has them temporarily
/// sealed, without holding it across the backup dump itself.
pub(crate) struct SealedWindow {
    _gate: GateWrite,
}

pub(crate) fn sealed_window() -> SealedWindow {
    let mut gate = GATE.lock().unwrap_or_else(|p| p.into_inner());
    while gate.sealed || gate.readers > 0 {
        gate = GATE_CV.wait(gate).unwrap_or_else(|p| p.into_inner());
    }
    gate.sealed = true;
    SealedWindow { _gate: GateWrite }
}

pub(crate) struct ApplyGuard {
    _apply: parking_lot::ReentrantMutexGuard<'static, ()>,
    _gate: GateRead,
}

/// Serializes local private-chat mutations with records applied from other devices.
pub(crate) fn apply_lock() -> ApplyGuard {
    let gate = gate_read();
    let apply = APPLY.lock();
    ApplyGuard { _apply: apply, _gate: gate }
}

/// The mutation lock alone, for a lock request that must not wait behind a backup dump.
pub(crate) fn apply_unsealed() -> parking_lot::ReentrantMutexGuard<'static, ()> {
    APPLY.lock()
}

fn derived_with(hidden: &[u8; 32], chat: &[u8; 32], kind: u8) -> [u8; 32] {
    let mut h = blake3::Hasher::new_derive_key("promtuz 2026-12 private chat sync key");
    h.update(hidden);
    h.update(&[kind]);
    h.update(chat);
    *h.finalize().as_bytes()
}

fn derived(chat: &[u8; 32], kind: u8) -> Result<[u8; 32]> {
    let hidden = crate::data::identity::hidden_key()?;
    Ok(derived_with(&hidden, chat, kind))
}

/// The opaque collection key this device uses for its direct chat with `peer`.
pub(crate) fn peer_sync_key(peer: &[u8; 32]) -> Result<[u8; 32]> {
    derived(peer, KIND_DIRECT)
}

/// The shared key for a conversation, computed while its roster is still readable. `hidden` is
/// passed when the caller holds the messages lock, so the hidden key is read before it.
pub(crate) fn key_for_conversation_tx_with(
    conn: &Connection, conv: &[u8; 16], me: Option<[u8; 32]>, hidden: Option<&[u8; 32]>,
) -> Option<[u8; 32]> {
    let row = Conversation::get_tx(conn, conv)?;
    match row.kind {
        KIND_DIRECT => {
            let peer = Conversation::peer_of_tx(conn, conv, me)?;
            Some(derived_with(hidden?, &peer, KIND_DIRECT))
        },
        KIND_GROUP => {
            let group = row.mls_group_id.and_then(|g| <[u8; 32]>::try_from(g).ok())?;
            Some(derived_with(hidden?, &group, KIND_GROUP))
        },
        _ => None,
    }
}

fn record_key_with(hidden: &[u8; 32]) -> Zeroizing<[u8; 32]> {
    Zeroizing::new(blake3::derive_key("promtuz 2026-12 private chat record key", hidden))
}

fn valid(rec: &Record) -> bool {
    rec.version == RECORD_VERSION
        && (rec.kind == KIND_DIRECT || rec.kind == KIND_GROUP)
        && rec.public_key.len() == 32
        && (40..=256).contains(&rec.wrapped_key.len())
        && (16..=64).contains(&rec.wrap_aad.len())
        && rec.salt.len() <= 64
        && rec.marker.as_ref().is_none_or(|m| m.len() == 32)
        && rec.group.as_ref().is_none_or(|g| g.len() == 32)
        && match rec.kind {
            KIND_DIRECT => rec.peer.as_deref().is_some_and(|p| p.len() == 32),
            KIND_GROUP => rec.group.as_ref().is_some_and(|g| g.len() == 32),
            _ => false,
        }
        && (!rec.hidden || rec.tag.as_ref().is_some_and(|t| !t.is_empty() && t.len() <= 32))
}

/// Convergent sealing: the nonce is derived from the plaintext, so every device that holds the
/// same record produces the same bytes and digests agree.
#[cfg(test)]
fn seal_record(rec: &Record) -> Result<Vec<u8>> {
    let hidden = crate::data::identity::hidden_key()?;
    seal_record_with(rec, &hidden)
}

fn seal_record_with(rec: &Record, hidden: &[u8; 32]) -> Result<Vec<u8>> {
    let key = record_key_with(hidden);
    let plain = Zeroizing::new(postcard::to_allocvec(rec)?);
    let digest = blake3::keyed_hash(&key, &plain);
    let nonce = XNonce::try_from(&digest.as_bytes()[..24]).expect("24-byte nonce");
    let cipher = XChaCha20Poly1305::new((&*key).into());
    let encrypted = cipher
        .encrypt(&nonce, Payload { msg: &plain, aad: &[SEAL_VERSION] })
        .map_err(|_| anyhow!("private record sealing failed"))?;
    Ok([&[SEAL_VERSION][..], &digest.as_bytes()[..24], &encrypted].concat())
}

fn open_record(value: &[u8]) -> Result<Record> {
    let hidden = crate::data::identity::hidden_key()?;
    open_record_with(value, &hidden)
}

fn open_record_with(value: &[u8], hidden: &[u8; 32]) -> Result<Record> {
    ensure!(value.first() == Some(&SEAL_VERSION) && value.len() > 25, "invalid private record");
    let key = record_key_with(hidden);
    let cipher = XChaCha20Poly1305::new((&*key).into());
    let plain = Zeroizing::new(
        cipher
            .decrypt(
                &XNonce::try_from(&value[1..25]).expect("24-byte nonce"),
                Payload { msg: &value[25..], aad: &[SEAL_VERSION] },
            )
            .map_err(|_| anyhow!("private record decryption failed"))?,
    );
    Ok(postcard::from_bytes(&plain)?)
}

fn record_tx_with(
    conn: &Connection, conv: &[u8; 16], me: Option<[u8; 32]>, keys: Option<&crate::hidden::MarkerKeys>,
    origin: Option<common::proto::device::DeviceId>,
) -> Result<Option<([u8; 32], Record)>> {
    let hidden_key = keys.map(|keys| keys.hidden());
    type Row = (
        Vec<u8>, Vec<u8>, Vec<u8>, Option<Vec<u8>>, bool, u64, bool, Option<String>, Option<Vec<u8>>,
        Option<Vec<u8>>, u8, Option<Vec<u8>>,
    );
    let row: Option<Row> = conn
        .query_row(
            "SELECT p.public_key,p.salt,p.wrapped_key,p.wrap_aad,p.pin,COALESCE(p.locked_at,0),p.hidden,p.tag,p.marker,p.sync_key,c.kind,c.mls_group_id
             FROM private_conversations p JOIN conversations c ON c.id=p.conversation_id WHERE p.conversation_id=?1",
            [conv],
            |r| {
                Ok((
                    r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?,
                    r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?, r.get(11)?,
                ))
            },
        )
        .optional()?;
    let Some((public_key, salt, wrapped_key, wrap_aad, pin, locked_at, hidden, tag, marker, stored, kind, group)) = row else {
        return Ok(None);
    };
    let wrap_aad = wrap_aad.filter(|a| (16..=64).contains(&a.len())).unwrap_or_else(|| conv.to_vec());
    let group_key = if kind == KIND_GROUP {
        hidden_key
            .zip(group.as_deref().and_then(|g| <[u8; 32]>::try_from(g).ok()))
            .map(|(hidden, group)| derived_with(hidden, &group, KIND_GROUP))
    } else {
        None
    };
    let key = if let Some(key) = group_key {
        if stored.as_deref() != Some(&key[..]) {
            if let Some(old) = stored.as_deref().and_then(|b| <[u8; 32]>::try_from(b).ok())
                && old != key
            {
                move_dropped(conn, &old, &key)?;
                retire_key_on(conn, &old, origin)?;
            }
            conn.execute(
                "UPDATE private_conversations SET sync_key=?2 WHERE conversation_id=?1",
                (conv.as_slice(), key.as_slice()),
            )?;
        }
        key
    } else {
        match stored.as_deref().and_then(|b| <[u8; 32]>::try_from(b).ok()) {
            Some(key) => key,
            None => match key_for_conversation_tx_with(conn, conv, me, hidden_key) {
                Some(key) => {
                    conn.execute(
                        "UPDATE private_conversations SET sync_key=?2 WHERE conversation_id=?1",
                        (conv.as_slice(), key.as_slice()),
                    )?;
                    key
                },
                None => return Ok(None),
            },
        }
    };
    let peer = match kind {
        KIND_DIRECT => {
            let peer = match Conversation::peer_of_tx(conn, conv, me) {
                Some(peer) => Some(peer.to_vec()),
                // A sealed hidden chat's person is in the vault; recover it from the live record
                // so group rebinds can still publish a fresh record.
                None => match (hidden, marker.as_deref(), hidden_key) {
                    (true, Some(marker), Some(hidden_key)) => {
                        sealed_peer(conn, stored.as_deref(), marker, hidden_key, &public_key, keys)?.map(|peer| peer.to_vec())
                    },
                    _ => None,
                },
            };
            let Some(peer) = peer else { return Ok(None) };
            Some(peer)
        },
        KIND_GROUP => None,
        _ => return Ok(None),
    };
    Ok(Some((key, Record {
        version: RECORD_VERSION,
        kind,
        peer,
        group,
        public_key,
        salt,
        wrapped_key,
        wrap_aad,
        pin,
        locked_at,
        hidden,
        tag,
        marker,
    })))
}

/// A retired key entry is not a user removal of the lock.
pub(crate) fn is_retirement(entry: &common::proto::sync::Entry) -> bool {
    entry.collection == Collection::Private && entry.deleted && entry.value == RETIRED
}

/// The peer of a sealed hidden direct chat, recovered from its synced record.
fn sealed_peer(
    conn: &Connection, stored: Option<&[u8]>, marker: &[u8], hidden_key: &[u8; 32], public_key: &[u8],
    keys: Option<&crate::hidden::MarkerKeys>,
) -> Result<Option<[u8; 32]>> {
    let peer_of = |rec: &Record| -> Option<[u8; 32]> {
        (rec.kind == KIND_DIRECT && rec.hidden && rec.public_key == public_key)
            .then(|| rec.peer.as_deref().and_then(|p| <[u8; 32]>::try_from(p).ok()))
            .flatten()
    };
    let matches = |value: &[u8]| -> Option<[u8; 32]> {
        let rec = open_record_with(value, hidden_key).ok()?;
        peer_of(&rec).or_else(|| marker_matches(&rec, marker, keys).then(|| peer_of(&rec).or_else(|| {
            (rec.kind == KIND_DIRECT && rec.hidden)
                .then(|| rec.peer.as_deref().and_then(|p| <[u8; 32]>::try_from(p).ok()))
                .flatten()
        })).flatten())
    };
    if let Some(key) = stored.and_then(|b| <[u8; 32]>::try_from(b).ok())
        && let Some(entry) = super::load(conn, Collection::Private, &key)?
        && !entry.deleted
        && !entry.value.is_empty()
        && let Ok(rec) = open_record_with(&entry.value, hidden_key)
        && let Some(peer) = peer_of(&rec)
    {
        return Ok(Some(peer));
    }
    let values: Vec<Vec<u8>> = crate::db::all(
        conn,
        "SELECT value FROM sync_state WHERE collection=?1 AND deleted=0 AND length(value)>0",
        [Collection::Private as u8],
        |r| r.get(0),
    )?;
    Ok(values.iter().find_map(|value| matches(value)))
}

/// This chat's shared sync key, backfilling the column for locks made before it existed.
pub(crate) fn key_of(conv: &[u8; 16]) -> Option<[u8; 32]> {
    let me = crate::data::identity::Identity::local_ipk();
    let markers = crate::hidden::MarkerKeys::load();
    let hidden = markers.as_ref().map(|markers| markers.hidden());
    let origin = super::this_device();
    let conn = core().db.messages().lock();
    let row: Option<(Option<Vec<u8>>, u8, Option<Vec<u8>>, bool, Option<Vec<u8>>, Vec<u8>)> = conn
        .query_row(
            "SELECT p.sync_key,c.kind,c.mls_group_id,p.hidden,p.marker,p.public_key FROM private_conversations p
             JOIN conversations c ON c.id=p.conversation_id WHERE p.conversation_id=?1",
            [conv],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )
        .optional()
        .ok()
        .flatten();
    let (stored, kind, group, local_hidden, local_marker, public_key) = row?;
    if kind == KIND_GROUP
        && let Some(hidden) = hidden
        && let Some(group) = group.as_deref().and_then(|g| <[u8; 32]>::try_from(g).ok())
    {
        let key = derived_with(hidden, &group, KIND_GROUP);
        if stored.as_deref() != Some(&key[..]) {
            if let Some(old) = stored.as_deref().and_then(|b| <[u8; 32]>::try_from(b).ok())
                && old != key
            {
                let _ = move_dropped(&conn, &old, &key);
                let _ = retire_key_on(&conn, &old, origin);
            }
            let _ = conn.execute(
                "UPDATE private_conversations SET sync_key=?2 WHERE conversation_id=?1",
                (conv.as_slice(), key.as_slice()),
            );
        }
        return Some(key);
    }
    if let Some(key) = stored.as_deref().and_then(|b| <[u8; 32]>::try_from(b).ok()) {
        return Some(key);
    }
    let key = match key_for_conversation_tx_with(&conn, conv, me, hidden) {
        Some(key) => key,
        None if kind == KIND_DIRECT && local_hidden => {
            let hidden = hidden?;
            let entries: Vec<(Vec<u8>, Vec<u8>)> = crate::db::all(
                &conn,
                "SELECT key,value FROM sync_state WHERE collection=?1 AND deleted=0",
                [Collection::Private as u8],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok()?;
            let key = entries.into_iter().find_map(|(key_bytes, value)| {
                let rec = open_record_with(&value, hidden).ok()?;
                let same_lock = rec.kind == KIND_DIRECT && rec.hidden && rec.public_key == public_key;
                let same_legacy = local_marker.as_deref().is_some_and(|marker| marker_matches(&rec, marker, markers.as_ref()));
                (same_lock || same_legacy).then(|| <[u8; 32]>::try_from(key_bytes.as_slice()).ok()).flatten()
            })?;
            let _ = conn.execute(
                "UPDATE private_conversations SET sync_key=?2 WHERE conversation_id=?1",
                (conv.as_slice(), key.as_slice()),
            );
            return Some(key);
        },
        None => return None,
    };
    let _ = conn.execute(
        "UPDATE private_conversations SET sync_key=?2 WHERE conversation_id=?1",
        (conv.as_slice(), key.as_slice()),
    );
    Some(key)
}

pub(crate) fn has_entry(key: &[u8; 32]) -> bool {
    let conn = core().db.messages().lock();
    super::load(&conn, Collection::Private, key).ok().flatten().is_some()
}

/// The live sealed record under `key`, absent if tombstoned, retired, or empty.
pub(crate) fn live_value(key: &[u8; 32]) -> Option<Vec<u8>> {
    let conn = core().db.messages().lock();
    super::load(&conn, Collection::Private, key)
        .ok()
        .flatten()
        .filter(|e| !e.deleted && !is_retirement(e) && !e.value.is_empty())
        .map(|e| e.value)
}

/// Puts back the live record a failed removal tombstoned; false when there was none.
pub(crate) fn restore_live(key: &[u8; 32], value: Option<Vec<u8>>) -> Result<bool> {
    let Some(value) = value else { return Ok(false) };
    super::write(Collection::Private, key.to_vec(), Some(value))?;
    Ok(true)
}

fn find_conv_by_key(
    conn: &Connection, key: &[u8; 32], me: Option<[u8; 32]>, hidden: Option<&[u8; 32]>,
) -> Result<Option<[u8; 16]>> {
    if let Some(conv) = conn
        .query_row(
            "SELECT conversation_id FROM private_conversations WHERE sync_key=?1",
            [key.as_slice()],
            |r| r.get(0),
        )
        .optional()?
    {
        return Ok(Some(conv));
    }
    let Some(hidden) = hidden else { return Ok(None) };
    let rows: Vec<[u8; 16]> = crate::db::all(
        conn,
        "SELECT conversation_id FROM private_conversations WHERE sync_key IS NULL",
        [],
        |r| r.get(0),
    )?;
    for conv in rows {
        if key_for_conversation_tx_with(conn, &conv, me, Some(hidden)).as_ref() == Some(key) {
            conn.execute(
                "UPDATE private_conversations SET sync_key=?2 WHERE conversation_id=?1",
                (conv.as_slice(), key.as_slice()),
            )?;
            return Ok(Some(conv));
        }
    }
    Ok(None)
}

/// A chat was rebound to a new MLS group: its lock record follows the new group key.
pub(crate) fn rebound(conv: &[u8; 16]) -> Result<()> {
    let _one = apply_lock();
    let hidden = crate::data::identity::hidden_key().ok();
    let origin = super::this_device();
    let conn = core().db.messages().lock();
    let row: Option<(u8, Option<Vec<u8>>, Option<Vec<u8>>)> = conn
        .query_row(
            "SELECT c.kind,c.mls_group_id,p.sync_key FROM private_conversations p
             JOIN conversations c ON c.id=p.conversation_id WHERE p.conversation_id=?1",
            [conv],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((kind, group, stored)) = row else { return Ok(()) };
    if kind != KIND_GROUP {
        drop(conn);
        return changed(conv);
    }
    let Some(group) = group.and_then(|g| <[u8; 32]>::try_from(g).ok()) else { return Ok(()) };
    let Some(hidden) = hidden else { return Ok(()) };
    let key = derived_with(&hidden, &group, KIND_GROUP);
    let moved = if let Some(old) = stored.as_deref().and_then(|b| <[u8; 32]>::try_from(b).ok())
        && old != key
    {
        let moved = move_dropped(&conn, &old, &key)?;
        retire_key_on(&conn, &old, origin)?;
        moved
    } else {
        false
    };
    let updated = conn.execute(
        "UPDATE private_conversations SET sync_key=?2 WHERE conversation_id=?1",
        (conv.as_slice(), key.as_slice()),
    )?;
    if updated == 0 {
        return Ok(());
    }
    let present = super::load(&conn, Collection::Private, &key)?.is_some_and(|e| !is_retirement(&e));
    drop(conn);
    if moved {
        // A removal remembered under the old key still wins after the rebind.
        tombstone(&key)
    } else if present {
        reconcile_key(&key)
    } else {
        changed(conv)
    }
}

/// A local change finished: publish the chat's full lock record.
pub(crate) fn changed(conv: &[u8; 16]) -> Result<()> {
    publish_record_for(conv, false)
}

/// A user's explicit change wins over a pending removal from another device.
pub(crate) fn changed_explicit(conv: &[u8; 16]) -> Result<()> {
    publish_record_for(conv, true)
}

fn publish_record_for(conv: &[u8; 16], explicit: bool) -> Result<()> {
    let me = crate::data::identity::Identity::local_ipk();
    let keys = crate::hidden::MarkerKeys::load();
    let hidden = keys.as_ref().map(|keys| keys.hidden());
    let origin = super::this_device();
    let found = {
        let conn = core().db.messages().lock();
        match record_tx_with(&conn, conv, me, keys.as_ref(), origin) {
            Ok(found) => found,
            Err(err) => {
                warn!("SYNC: local private record not shared: {err}");
                return Ok(());
            },
        }
    };
    let Some((key, rec)) = found else { return Err(anyhow!("chat's lock record can't be rebuilt")); };
    if !explicit {
        let pending = {
            let conn = core().db.messages().lock();
            crate::data::app_prefs::get_tx(&conn, &dropped_key(&key)).is_some()
        };
        if pending {
            return Ok(());
        }
    }
    if !valid(&rec) {
        warn!("SYNC: local private record malformed; not shared");
        return Ok(());
    }
    let value = match hidden.map(|hidden| seal_record_with(&rec, hidden)) {
        Some(Ok(value)) => value,
        Some(Err(err)) => {
            warn!("SYNC: private record not shared: {err}");
            return Ok(());
        },
        None => {
            warn!("SYNC: private record not shared: link this device again");
            return Ok(());
        },
    };
    super::write(Collection::Private, key.to_vec(), Some(value))?;
    let _ = crate::data::app_prefs::remove(&dropped_key(&key));
    Ok(())
}

pub(crate) fn tombstone(key: &[u8; 32]) -> Result<()> {
    super::write(Collection::Private, key.to_vec(), None)
}

/// Writes the removal inside the caller's transaction; queue it after commit.
pub(crate) fn tombstone_tx(
    conn: &Connection, key: &[u8; 32], origin: Option<common::proto::device::DeviceId>,
) -> Result<Option<common::proto::sync::Entry>> {
    let Some(origin) = origin else { return Ok(None) };
    let entry = common::proto::sync::Entry {
        collection: Collection::Private,
        key: key.to_vec(),
        value: Vec::new(),
        deleted: true,
        hlc: super::next_hlc(conn)?,
        origin,
    };
    Ok(super::merge(conn, &entry)?.then_some(entry))
}

pub(crate) fn queue_tombstone(entry: Option<common::proto::sync::Entry>) {
    if let Some(entry) = entry {
        super::queue(entry);
    }
}

/// Removes the lock on this device right now: the session is open by the caller's check.
fn remove_lock_now(conv: &[u8; 16], hidden: bool, vault: bool) -> Result<()> {
    if hidden && vault {
        crate::hidden::open(conv)?;
    }
    crate::privacy::remove_lock(conv)?;
    notify_changed();
    Ok(())
}

/// A stale replacement dropped the key: remove the lock, or remember to at the next unlock.
pub(crate) fn dropped(key: &[u8]) -> Result<()> {
    let key: [u8; 32] = match key.try_into() {
        Ok(key) => key,
        Err(_) => return Ok(()),
    };
    let _one = apply_lock();
    let present = {
        let conn = core().db.messages().lock();
        super::load(&conn, Collection::Private, &key)?.is_some()
    };
    if present {
        return reconcile_key(&key);
    }
    let me = crate::data::identity::Identity::local_ipk();
    let hidden = crate::data::identity::hidden_key().ok();
    let found = {
        let conn = core().db.messages().lock();
        match find_conv_by_key(&conn, &key, me, hidden.as_deref())? {
            Some(conv) => local_tx(&conn, &conv)?.map(|local| (conv, local)),
            None => None,
        }
    };
    let Some((conv, local)) = found else {
        let any = {
            let conn = core().db.messages().lock();
            conn.query_row("SELECT EXISTS(SELECT 1 FROM private_conversations)", [], |r| r.get::<_, bool>(0))?
        };
        if any {
            crate::data::app_prefs::set(&dropped_key(&key), "")?;
        } else {
            let _ = crate::data::app_prefs::remove(&dropped_key(&key));
        }
        return Ok(());
    };
    crate::data::app_prefs::set(&dropped_key(&key), &hex::encode(conv))?;
    if core().private_sessions.read().contains_key(&conv) {
        remove_lock_now(&conv, local.hidden, local.vault)?;
        let _ = crate::data::app_prefs::remove(&dropped_key(&key));
    }
    Ok(())
}

/// Applies remembered removals for chats that are open now.
pub(crate) fn finish_dropped() {
    let _one = apply_lock();
    let me = crate::data::identity::Identity::local_ipk();
    let hidden = crate::data::identity::hidden_key().ok();
    for (stored, conv_hex) in crate::data::app_prefs::with_prefix(DROPPED) {
        let Some(key) = stored
            .strip_prefix(DROPPED)
            .and_then(|k| hex::decode(k).ok())
            .and_then(|k| <[u8; 32]>::try_from(k).ok())
        else {
            let _ = crate::data::app_prefs::remove(&stored);
            continue;
        };
        let found = {
            let conn = core().db.messages().lock();
            match find_conv_by_key(&conn, &key, me, hidden.as_deref()) {
                Ok(Some(conv)) => match local_tx(&conn, &conv) {
                    Ok(local) => local.map(|local| (conv, local)),
                    Err(err) => {
                        warn!("SYNC: pending private removal not checked: {err}");
                        None
                    },
                },
                Ok(None) => {
                    if !conv_hex.is_empty() {
                        let _ = crate::data::app_prefs::remove_tx(&conn, &stored);
                    }
                    continue;
                },
                Err(err) => {
                    warn!("SYNC: pending private removal not checked: {err}");
                    continue;
                },
            }
        };
        let Some((conv, local)) = found else {
            continue;
        };
        if !core().private_sessions.read().contains_key(&conv) {
            continue;
        }
        if let Err(err) = remove_lock_now(&conv, local.hidden, local.vault) {
            warn!("SYNC: pending private removal waits: {err}");
            continue;
        }
        let _ = crate::data::app_prefs::remove(&stored);
    }
}

/// Seeds locks that existed before this collection was shared.
pub(super) fn held(
    conn: &Connection, me: Option<[u8; 32]>, keys: Option<&crate::hidden::MarkerKeys>,
    origin: Option<common::proto::device::DeviceId>,
) -> Result<Vec<(Collection, Vec<u8>, Vec<u8>)>> {
    let hidden = keys.map(|keys| keys.hidden());
    let ids: Vec<[u8; 16]> =
        crate::db::all(conn, "SELECT conversation_id FROM private_conversations", [], |r| r.get(0))?;
    let mut out = Vec::new();
    for conv in ids {
        let (key, rec) = match record_tx_with(conn, &conv, me, keys, origin) {
            Ok(Some(found)) => found,
            Ok(None) => {
                log::debug!("SYNC: a locked chat has no peer yet; it joins the seed once opened");
                continue;
            },
            Err(err) => {
                warn!("SYNC: a locked chat was not seeded: {err}");
                continue;
            },
        };
        if crate::data::app_prefs::get_tx(conn, &dropped_key(&key)).is_some() {
            continue;
        }
        if valid(&rec)
            && let Some(hidden) = hidden
            && let Ok(value) = seal_record_with(&rec, hidden)
        {
            out.push((Collection::Private, key.to_vec(), value));
        }
    }
    Ok(out)
}

fn local_tx(conn: &Connection, conv: &[u8; 16]) -> Result<Option<Local>> {
    let row = conn
        .query_row(
            "SELECT salt,public_key,wrapped_key,wrap_aad,pin,COALESCE(locked_at,0),hidden,tag,marker,sync_key,vault IS NOT NULL
             FROM private_conversations WHERE conversation_id=?1",
            [conv],
            |r| {
                Ok(Local {
                    salt: r.get(0)?,
                    public_key: r.get(1)?,
                    wrapped_key: r.get(2)?,
                    wrap_aad: r.get(3)?,
                    pin: r.get(4)?,
                    locked_at: r.get(5)?,
                    hidden: r.get(6)?,
                    tag: r.get(7)?,
                    marker: r.get(8)?,
                    sync_key: r.get(9)?,
                    vault: r.get(10)?,
                })
            },
        )
        .optional()?;
    Ok(row)
}

fn set_hidden(conv: &[u8; 16], hidden: bool, tag: Option<&str>, marker: Option<&[u8]>) -> Result<()> {
    let conn = core().db.messages().lock();
    let changed = conn.execute(
        "UPDATE private_conversations SET hidden=?2,tag=?3,marker=?4 WHERE conversation_id=?1",
        params![conv, hidden, if hidden { tag } else { None }, if hidden { marker } else { None }],
    )?;
    ensure!(changed == 1, "Chat is not locked");
    Ok(())
}

fn set_group(conn: &Connection, conv: &[u8; 16], group: &[u8]) -> Result<()> {
    let group: [u8; 32] = group.try_into().map_err(|_| anyhow!("invalid group id"))?;
    let current: Option<Option<Vec<u8>>> = conn
        .query_row("SELECT mls_group_id FROM conversations WHERE id=?1", [conv], |r| r.get(0))
        .optional()?;
    if !matches!(current, Some(None)) {
        return Ok(());
    }
    conn.execute(
        "UPDATE conversations SET mls_group_id=NULL WHERE mls_group_id=?2 AND id<>?1",
        params![conv, group.as_slice()],
    )?;
    conn.execute(
        "UPDATE conversations SET mls_group_id=?2 WHERE id=?1 AND mls_group_id IS NULL",
        params![conv, group.as_slice()],
    )?;
    Ok(())
}

fn notify_changed() {
    crate::api::privacy::settings_changed();
}

/// Brings local state in line with the latest synced record for `key`.
pub(crate) fn reconcile_key(key: &[u8]) -> Result<()> {
    let key: [u8; 32] = match key.try_into() {
        Ok(key) => key,
        Err(_) => return Ok(()),
    };
    let _one = apply_lock();
    let entry = {
        let conn = core().db.messages().lock();
        super::load(&conn, Collection::Private, &key)?
    };
    let Some(entry) = entry else { return Ok(()) };
    if is_retirement(&entry) {
        return Ok(());
    }
    let target = if entry.deleted {
        None
    } else {
        match open_record(&entry.value) {
            Ok(rec) if valid(&rec) => Some(rec),
            Ok(_) => {
                warn!("SYNC: refused a malformed private record");
                return Ok(());
            },
            Err(err) => {
                warn!("SYNC: private record not applied: {err}");
                return Ok(());
            },
        }
    };
    reconcile(&key, target)
}

fn id(value: &Option<Vec<u8>>) -> Option<[u8; 32]> {
    value.as_ref()?.as_slice().try_into().ok()
}

fn unique_tag(conv: &[u8; 16], tag: Option<String>, peer: Option<&[u8; 32]>) -> Result<(Option<String>, bool)> {
    let Some(tag) = tag else { return Ok((None, false)) };
    let taken: Vec<String> = {
        let conn = core().db.messages().lock();
        crate::db::all(
            &conn,
            "SELECT tag FROM private_conversations WHERE hidden=1 AND conversation_id<>?1 AND tag IS NOT NULL",
            [conv],
            |r| r.get(0),
        )?
    };
    let code = crate::hidden::Tag::decode(&tag).map(|t| t.code);
    let collides = code.is_some_and(|code| {
        taken.iter().any(|s| crate::hidden::Tag::decode(s).is_some_and(|t| t.code == code))
    });
    if !collides {
        return Ok((Some(tag), false));
    }
    let Some(peer) = peer else { return Ok((Some(tag), false)) };
    let fresh = crate::hidden::fresh_tag(peer, conv)?;
    Ok((Some(fresh.encode()), true))
}

fn publish_record(key: &[u8; 32], rec: &Record, hidden: Option<&[u8; 32]>) -> Result<()> {
    if !valid(rec) {
        return Err(anyhow!("private record malformed"));
    }
    let Some(hidden) = hidden else { return Err(anyhow!("link this device again to share private chats")) };
    let value = seal_record_with(rec, hidden)?;
    super::write(Collection::Private, key.to_vec(), Some(value))?;
    let _ = crate::data::app_prefs::remove(&dropped_key(key));
    Ok(())
}

fn reconcile(key: &[u8; 32], target: Option<Record>) -> Result<()> {
    let me = crate::data::identity::Identity::local_ipk();
    let hidden = crate::data::identity::hidden_key().ok();
    let direct_peer = target.as_ref().and_then(|rec| {
        (rec.kind == KIND_DIRECT).then(|| id(&rec.peer)).flatten().filter(|peer| Some(*peer) != me)
    });
    let mut conv: Option<[u8; 16]> = {
        let conn = core().db.messages().lock();
        let mut found = find_conv_by_key(&conn, key, me, hidden.as_deref())?;
        if found.is_none()
            && let Some(rec) = &target
        {
            match rec.kind {
                KIND_DIRECT => {
                    found = conn
                        .query_row(
                            "SELECT p.conversation_id FROM private_conversations p
                             JOIN conversations c ON c.id=p.conversation_id
                             WHERE p.public_key=?1 AND c.kind=?2",
                            params![&rec.public_key, KIND_DIRECT],
                            |r| r.get(0),
                        )
                        .optional()?;
                    if found.is_none()
                        && rec.hidden
                        && let Some(marker) = rec.marker.as_deref()
                    {
                        found = conn
                            .query_row(
                                "SELECT conversation_id FROM private_conversations WHERE hidden=1 AND marker=?1",
                                [marker],
                                |r| r.get(0),
                            )
                            .optional()?;
                    }
                    if found.is_none()
                        && let Some(peer) = direct_peer
                    {
                        found = Conversation::find_direct(&conn, &peer).ok().flatten();
                    }
                },
                KIND_GROUP => {
                    if let Some(group) = id(&rec.group) {
                        found = conn
                            .query_row(
                                "SELECT id FROM conversations WHERE mls_group_id=?1 AND kind=?2",
                                params![group.as_slice(), KIND_GROUP],
                                |r| r.get(0),
                            )
                            .optional()?;
                    }
                },
                _ => {},
            }
        }
        found
    };
    if conv.is_none()
        && let Some(peer) = direct_peer
    {
        // A sealed hidden chat hidden before the shared key existed has no roster to find it by;
        // the marker lookup inside covers it on main, where the legacy marker can be derived.
        conv = crate::hidden::chat_with(&peer);
    }
    if conv.is_none()
        && let Some(peer) = direct_peer
    {
        conv = Some(Conversation::for_peer_tx(&core().db.messages().lock(), &peer, me)?);
    }
    let Some(conv) = conv else { return Ok(()) };
    let local = {
        let conn = core().db.messages().lock();
        local_tx(&conn, &conv)?
    };
    let session_open = core().private_sessions.read().contains_key(&conv);
    let Some(rec) = target else {
        let Some(loc) = local else { return Ok(()) };
        if !session_open {
            crate::data::app_prefs::set(&dropped_key(key), &hex::encode(conv))?;
            return Ok(());
        }
        remove_lock_now(&conv, loc.hidden, loc.vault)?;
        let _ = crate::data::app_prefs::remove(&dropped_key(key));
        return Ok(());
    };
    let _ = crate::data::app_prefs::remove(&dropped_key(key));
    let rec_peer = id(&rec.peer);
    let (rec_tag, tag_adjusted) = if rec.hidden {
        unique_tag(&conv, rec.tag.clone(), rec_peer.as_ref())?
    } else {
        (rec.tag.clone(), false)
    };
    let mut corrected = rec.clone();
    corrected.tag = rec_tag.clone();
    if let Some(group) = rec.group.as_deref()
        && rec.kind == KIND_DIRECT
    {
        let conn = core().db.messages().lock();
        set_group(&conn, &conv, group)?;
    }
    let Some(loc) = local else {
        crate::privacy::lock_from_record(
            &conv,
            &rec.public_key,
            &rec.salt,
            &rec.wrapped_key,
            &rec.wrap_aad,
            rec.pin,
            rec.locked_at,
            rec.hidden,
            rec_tag.as_deref(),
            rec.marker.as_deref(),
            key,
        )?;
        if tag_adjusted && let Err(err) = publish_record(key, &corrected, hidden.as_deref()) {
            warn!("SYNC: resolved hidden tag not shared: {err}");
        }
        notify_changed();
        return Ok(());
    };
    if loc.public_key != rec.public_key {
        // Two locks raced with different codes. Adopt the winner's key from our open session, so
        // this device's history stays readable under its code; a locked copy waits for its code.
        if !session_open {
            return Ok(());
        }
        if loc.hidden && loc.vault {
            crate::hidden::open(&conv)?;
        }
        crate::privacy::remove_lock(&conv)?;
        crate::privacy::lock_from_record(
            &conv,
            &rec.public_key,
            &rec.salt,
            &rec.wrapped_key,
            &rec.wrap_aad,
            rec.pin,
            rec.locked_at,
            rec.hidden,
            rec_tag.as_deref(),
            rec.marker.as_deref(),
            key,
        )?;
        if tag_adjusted && let Err(err) = publish_record(key, &corrected, hidden.as_deref()) {
            warn!("SYNC: resolved hidden tag not shared: {err}");
        }
        notify_changed();
        return Ok(());
    }
    let mut modified = false;
    if loc.salt != rec.salt
        || loc.wrapped_key != rec.wrapped_key
        || loc.wrap_aad.as_deref() != Some(rec.wrap_aad.as_slice())
        || loc.pin != rec.pin
        || loc.locked_at != rec.locked_at
        || loc.sync_key.as_deref() != Some(&key[..])
    {
        crate::privacy::update_lock_meta(
            &conv,
            &rec.public_key,
            &rec.salt,
            &rec.wrapped_key,
            &rec.wrap_aad,
            rec.pin,
            rec.locked_at,
            key,
        )?;
        modified = true;
    }
    match (loc.hidden, rec.hidden) {
        (false, true) => {
            let tag = rec_tag.clone().or(loc.tag.clone());
            let marker = rec.marker.clone().or(loc.marker.clone());
            set_hidden(&conv, true, tag.as_deref(), marker.as_deref())?;
            crate::hidden::seal(&conv)?;
            modified = true;
        },
        (true, true) => {
            let tag = rec_tag.clone().or(loc.tag.clone());
            // A legacy marker from main does not replace the locally derived one, whose
            // seen_dispatch rows were moved when the person was sealed.
            let marker = loc.marker.clone().or(rec.marker.clone());
            let same = loc.tag == tag && loc.marker == marker;
            if !same {
                set_hidden(&conv, true, tag.as_deref(), marker.as_deref())?;
                modified = true;
            }
            if !session_open && !loc.vault {
                crate::hidden::seal(&conv)?;
                modified = true;
            }
        },
        (true, false) => {
            if session_open {
                if loc.vault {
                    crate::hidden::open(&conv)?;
                }
                crate::hidden::unhide(&conv)?;
                modified = true;
            }
        },
        (false, false) => {},
    }
    if tag_adjusted && let Err(err) = publish_record(key, &corrected, hidden.as_deref()) {
        warn!("SYNC: resolved hidden tag not shared: {err}");
    }
    if let Some(group) = Conversation::group_of(&conv)
        && !crate::mls::privacy::installed(&group, &conv, &rec.public_key)
    {
        let _configuration = core().private_configuration.lock();
        let _operation = crate::mls::recovery::operation_lock(&group).lock();
        crate::mls::privacy::install(&group, &conv, &rec.public_key, &rec.salt, &rec.wrapped_key)?;
    }
    if modified {
        notify_changed();
    }
    Ok(())
}

/// After a code opens a chat, pending unhides, removals or rekeys can be applied.
pub(crate) fn after_unlock(conv: &[u8; 16]) {
    finish_dropped();
    let Some(key) = key_of(conv) else { return };
    let seeded = {
        let conn = core().db.messages().lock();
        super::load(&conn, Collection::Private, &key).ok().flatten().is_none()
    };
    if seeded && let Err(err) = changed(conv) {
        warn!("SYNC: existing lock not shared: {err}");
    }
    if let Err(err) = reconcile_key(&key) {
        warn!("SYNC: private chat state not applied: {err}");
    }
}

/// A group conversation appeared; a locked record that arrived before it can now apply.
pub(crate) fn kick_group(group_id: &[u8; 32]) {
    let key = match derived(group_id, KIND_GROUP) {
        Ok(key) => key,
        Err(_) => return,
    };
    let present = {
        let conn = core().db.messages().lock();
        super::load(&conn, Collection::Private, &key).ok().flatten().is_some()
    };
    if !present {
        return;
    }
    let handle = core().spawn_blocking(move || {
        if let Err(err) = reconcile_key(&key) {
            warn!("SYNC: private chat state not applied: {err}");
        }
    });
    drop(handle);
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::proto::sync::Entry;
    use crate::data::{contact::Contact, message::Message};

    fn rec_for(conn: &Connection, conv: &[u8; 16]) -> ([u8; 32], Record) {
        let keys = crate::hidden::MarkerKeys::load();
        record_tx_with(conn, conv, crate::data::identity::Identity::local_ipk(), keys.as_ref(), crate::sync::this_device())
            .unwrap()
            .unwrap()
    }

    fn direct_chat(scope: &crate::test_support::ScopedCore) -> ([u8; 32], [u8; 16]) {
        crate::test_support::data::identity(&scope.core.db.identity().lock(), 1);
        let peer = ed25519_dalek::SigningKey::from_bytes(&[2; 32]).verifying_key().to_bytes();
        {
            let db = scope.core.db.contacts().lock();
            Contact::save_pending_tx(&db, peer, "Lennox", 0).unwrap();
            Contact::mark_paired_tx(&db, &peer).unwrap();
        }
        let conv = Conversation::for_peer(&peer).unwrap();
        Message::save_incoming(conv, peer, &[1; 16], "old secret", 1, None).unwrap();
        (peer, conv)
    }

    fn put(key: &[u8; 32], rec: &Record, deleted: bool, hlc: u64) {
        let e = Entry {
            collection: Collection::Private,
            key: key.to_vec(),
            value: if deleted { Vec::new() } else { seal_record(rec).unwrap() },
            deleted,
            hlc,
            origin: 2,
        };
        let conn = core().db.messages().lock();
        super::super::merge(&conn, &e).unwrap();
    }

    #[tokio::test]
    async fn a_hidden_record_seals_plaintext_and_a_tombstone_waits_for_the_code() {
        let scope = crate::test_support::ScopedCore::new();
        let (peer, conv) = direct_chat(&scope);
        crate::privacy::lock(&conv, "hidden code").unwrap();
        crate::privacy::unlock("hidden code").unwrap();
        crate::hidden::hide(&conv).unwrap();
        let (key, rec) = {
            let conn = scope.core.db.messages().lock();
            rec_for(&conn, &conv)
        };
        assert!(rec.hidden);
        assert_eq!(rec.peer.as_deref(), Some(peer.as_slice()));
        put(&key, &rec, false, 10);
        // Another device's plaintext copy starts from scratch.
        crate::hidden::unhide(&conv).unwrap();
        crate::privacy::remove_lock(&conv).unwrap();
        assert!(!crate::privacy::is_private(&conv));
        reconcile_key(&key).unwrap();
        assert!(!Contact::exists(&peer), "the synced hidden record seals the person");
        let raw: String = scope
            .core
            .db
            .messages()
            .lock()
            .query_row("SELECT content FROM messages", [], |r| r.get(0))
            .unwrap();
        assert!(!raw.contains("old secret"));
        assert_eq!(crate::hidden::chat_with(&peer), Some(conv));

        // Locking seals the person; a removal wait for the code rather than strand the history.
        crate::api::privacy::lock_private_conversations();
        assert!(!Contact::exists(&peer));
        put(&key, &rec, true, 20);
        reconcile_key(&key).unwrap();
        assert!(crate::privacy::is_private(&conv));
        assert_eq!(crate::privacy::unlock("hidden code").unwrap(), Some(conv));
        assert!(!crate::privacy::is_private(&conv));
        assert!(Contact::exists(&peer));
        assert_eq!(Message::get_messages(&conv, 10, "")[0].content, "old secret");
    }

    #[tokio::test]
    async fn a_dropped_key_removes_the_lock_at_the_next_unlock_and_stays_gone() {
        let scope = crate::test_support::ScopedCore::new();
        let (_peer, conv) = direct_chat(&scope);
        crate::privacy::lock(&conv, "hidden code").unwrap();
        let (key, rec) = {
            let conn = scope.core.db.messages().lock();
            rec_for(&conn, &conv)
        };
        put(&key, &rec, false, 10);
        reconcile_key(&key).unwrap();
        // A stale replacement drops the key outright instead of leaving a tombstone.
        {
            let conn = scope.core.db.messages().lock();
            conn.execute("DELETE FROM sync_state WHERE collection=?1 AND key=?2", (Collection::Private as u8, key.as_slice())).unwrap();
        }
        dropped(&key).unwrap();
        assert!(crate::privacy::is_private(&conv));
        // A rebind's automatic republish must not bring a pending removal back.
        changed(&conv).unwrap();
        let still_gone = {
            let conn = scope.core.db.messages().lock();
            super::super::load(&conn, Collection::Private, &key).unwrap().is_none()
        };
        assert!(still_gone, "the pending removal is not republished");
        assert_eq!(crate::privacy::unlock("hidden code").unwrap(), Some(conv));
        assert!(!crate::privacy::is_private(&conv));
        assert_eq!(Message::get_messages(&conv, 10, "")[0].content, "old secret");
        let gone = {
            let conn = scope.core.db.messages().lock();
            super::super::load(&conn, Collection::Private, &key).unwrap().is_none()
        };
        assert!(gone, "the removal is not republished");
    }

    #[tokio::test]
    async fn a_pending_tombstone_wins_over_an_unlock_that_would_rewrap() {
        let scope = crate::test_support::ScopedCore::new();
        let (_peer, conv) = direct_chat(&scope);
        crate::privacy::lock(&conv, "hidden code").unwrap();
        let (key, rec) = {
            let conn = scope.core.db.messages().lock();
            rec_for(&conn, &conv)
        };
        put(&key, &rec, false, 10);
        put(&key, &rec, true, 20);
        crate::data::app_prefs::set("private_salt", &hex::encode([7u8; 16])).unwrap();
        assert_eq!(crate::privacy::unlock("hidden code").unwrap(), Some(conv));
        assert!(!crate::privacy::is_private(&conv), "the synced removal wins");
        let entry = {
            let conn = scope.core.db.messages().lock();
            super::super::load(&conn, Collection::Private, &key).unwrap().unwrap()
        };
        assert!(entry.deleted, "the tombstone is not overwritten by a live record");
    }

    #[tokio::test]
    async fn a_group_record_carries_its_group_key() {
        let scope = crate::test_support::ScopedCore::new();
        crate::test_support::data::identity(&scope.core.db.identity().lock(), 1);
        let conv = Conversation::create_group("Private group", &[[2; 32]]).unwrap();
        let group = [7u8; 32];
        {
            let conn = scope.core.db.messages().lock();
            Conversation::bind_group_tx(&conn, &conv, &group).unwrap();
        }
        crate::privacy::lock(&conv, "group code").unwrap();
        let conn = scope.core.db.messages().lock();
        let (key, rec) = rec_for(&conn, &conv);
        let hidden = crate::data::identity::hidden_key().unwrap();
        assert_eq!(rec.kind, KIND_GROUP);
        assert_eq!(rec.peer, None);
        assert_eq!(rec.group.as_deref(), Some(group.as_slice()));
        assert_eq!(key, derived_with(&hidden, &group, KIND_GROUP));
    }

    #[tokio::test]
    async fn a_sealed_hidden_chat_finds_its_legacy_marker_record() {
        let scope = crate::test_support::ScopedCore::new();
        let (peer, conv) = direct_chat(&scope);
        crate::privacy::lock(&conv, "hidden code").unwrap();
        crate::privacy::unlock("hidden code").unwrap();
        crate::hidden::hide(&conv).unwrap();
        let (key, mut rec) = {
            let conn = scope.core.db.messages().lock();
            rec_for(&conn, &conv)
        };
        let legacy = crate::hidden::markers_of(&peer).unwrap()[1];
        rec.marker = Some(legacy.to_vec());
        put(&key, &rec, false, 10);
        crate::api::privacy::lock_private_conversations();
        assert!(!Contact::exists(&peer));
        let keys = crate::hidden::MarkerKeys::load();
        let origin = crate::sync::this_device();
        let found = {
            let conn = scope.core.db.messages().lock();
            record_tx_with(&conn, &conv, crate::data::identity::Identity::local_ipk(), keys.as_ref(), origin)
                .unwrap()
        };
        let (found_key, found_rec) = found.expect("a sealed hidden chat still finds its peer");
        assert_eq!(found_key, key);
        assert_eq!(found_rec.peer.as_deref(), Some(peer.as_slice()));
    }

    #[tokio::test]
    async fn a_sealed_hidden_rebind_updates_its_record() {
        let scope = crate::test_support::ScopedCore::new();
        let (peer, conv) = direct_chat(&scope);
        crate::privacy::lock(&conv, "hidden code").unwrap();
        crate::privacy::unlock("hidden code").unwrap();
        crate::hidden::hide(&conv).unwrap();
        let (key, rec) = {
            let conn = scope.core.db.messages().lock();
            rec_for(&conn, &conv)
        };
        put(&key, &rec, false, 10);
        crate::api::privacy::lock_private_conversations();
        assert!(!Contact::exists(&peer));
        let new_group = [9u8; 32];
        {
            let conn = scope.core.db.messages().lock();
            Conversation::bind_group_tx(&conn, &conv, &new_group).unwrap();
        }
        let keys = crate::hidden::MarkerKeys::load();
        let origin = crate::sync::this_device();
        let conn = scope.core.db.messages().lock();
        let (fresh_key, fresh) = record_tx_with(
            &conn, &conv, crate::data::identity::Identity::local_ipk(), keys.as_ref(), origin,
        )
            .unwrap()
            .unwrap();
        assert_eq!(fresh_key, key);
        assert_eq!(fresh.group.as_deref(), Some(new_group.as_slice()));
        assert_eq!(fresh.peer.as_deref(), Some(peer.as_slice()));
    }

    #[tokio::test]
    async fn a_legacy_lock_without_a_key_or_date_still_syncs() {
        let scope = crate::test_support::ScopedCore::new();
        let (_peer, conv) = direct_chat(&scope);
        crate::privacy::lock(&conv, "hidden code").unwrap();
        {
            let conn = scope.core.db.messages().lock();
            conn.execute(
                "UPDATE private_conversations SET sync_key=NULL, locked_at=NULL WHERE conversation_id=?1",
                [conv.as_slice()],
            )
            .unwrap();
        }
        let (key, rec) = {
            let conn = scope.core.db.messages().lock();
            rec_for(&conn, &conv)
        };
        assert_eq!(rec.locked_at, 0);
        put(&key, &rec, true, 30);
        reconcile_key(&key).unwrap();
        assert!(crate::privacy::is_private(&conv));
        assert_eq!(crate::privacy::unlock("hidden code").unwrap(), Some(conv));
        assert!(!crate::privacy::is_private(&conv));
    }
}
