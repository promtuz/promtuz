//! App-state sync between our own devices (spec 7): collections of `key → (value, stamp, deleted)`
//! merged by deterministic rules, carried in the own group, healed by bucketed digests.

use anyhow::Result;
use common::proto::device::DeviceId;
use common::proto::mls_wire::AppPayload;
use common::proto::sync::{Collection, Entry, SyncMsg};
use common::utils::now_ms;
use log::warn;
use parking_lot::Mutex;
use rusqlite::{Connection, OptionalExtension};

use crate::chats::conversation::Conversation;
use crate::state::core;

pub mod app_prefs;
pub(crate) mod chat_state;
pub(crate) mod contacts;
pub(crate) mod deleted;
pub(crate) mod invites;
pub(crate) mod prefs;
pub(crate) mod snapshot;
pub(crate) mod stickers;

const DAY_MS: u64 = 24 * 3600 * 1000;
/// Tombstones expire this long after their stamp, and a device that last agreed with ours longer
/// ago than this takes our state wholesale instead of bringing expired deletions back.
const HORIZON_MS: u64 = 90 * DAY_MS;
const HLC: &str = "sync_hlc";
// ponytail: one match time for all peers; per-peer if a long-idle third device needs it.
const MATCHED: &str = "sync_matched_ms";
/// Digests and replies are worth nothing late; only mutations wait for an offline device.
pub(crate) const EXCHANGE_TTL_MS: u64 = 10 * 60 * 1000;
/// Entries per message, so a large bucket set stays under the MLS frame limit.
const BATCH: usize = 200;

const ALL: [Collection; 12] = [
    Collection::ChatState,
    Collection::Deleted,
    Collection::Contacts,
    Collection::Pairs,
    Collection::Requests,
    Collection::Stickers,
    Collection::Settings,
    Collection::Grants,
    Collection::Calls,
    Collection::Invites,
    Collection::Private,
    Collection::Drafts,
];

/// Read only: `ThisDevice::get` would mint a device as a side effect of a pref write.
pub(crate) fn this_device() -> Option<DeviceId> {
    let auth = crate::devices::auth_tx(&core().db.identity().lock()).ok().flatten();
    auth.map(|a| a.device_id)
}

/// The order merging keeps: the larger entry wins (spec 7.4).
fn rank(e: &Entry) -> (Vec<u8>, u64, u8, DeviceId) {
    let live = !e.deleted;
    let primary = match e.collection {
        // A read or cleared mark is `accepted_at_ms ‖ dispatch id`; the later mark wins.
        Collection::ChatState if e.key.starts_with(b"read:") || e.key.starts_with(b"cleared:") => {
            if live { e.value.clone() } else { vec![] }
        },
        // Delete-for-me never comes back.
        Collection::Deleted => vec![u8::from(live)],
        // accepted > declined > pending, as the first value byte.
        Collection::Requests => vec![if live { e.value.first().copied().unwrap_or(0) } else { 0 }],
        _ => vec![],
    };
    // On an equal clock a block beats an unblock.
    let tie = u8::from(e.collection == Collection::Contacts && live && e.key.starts_with(b"blocked:"));
    (primary, e.hlc, tie, e.origin)
}

pub(crate) fn load(conn: &Connection, c: Collection, key: &[u8]) -> Result<Option<Entry>> {
    Ok(conn
        .query_row(
            "SELECT value, deleted, hlc, origin FROM sync_state WHERE collection = ?1 AND key = ?2",
            (c as u8, key),
            |r| {
                Ok(Entry {
                    collection: c,
                    key: key.to_vec(),
                    value: r.get(0)?,
                    deleted: r.get(1)?,
                    hlc: r.get(2)?,
                    origin: r.get(3)?,
                })
            },
        )
        .optional()?)
}

fn entries(conn: &Connection, c: Collection) -> Result<Vec<Entry>> {
    let sql = "SELECT key, value, deleted, hlc, origin FROM sync_state WHERE collection = ?1";
    Ok(store::all(conn, sql, [c as u8], |r| {
        Ok(Entry {
            collection: c,
            key: r.get(0)?,
            value: r.get(1)?,
            deleted: r.get(2)?,
            hlc: r.get(3)?,
            origin: r.get(4)?,
        })
    })?)
}

fn store(conn: &Connection, e: &Entry) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO sync_state (collection, key, value, deleted, hlc, origin)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        (e.collection as u8, &e.key, &e.value, e.deleted, e.hlc, e.origin),
    )?;
    Ok(())
}

/// Keeps `e` if it outranks what we hold. True when it changed our state.
pub(crate) fn merge(conn: &Connection, e: &Entry) -> Result<bool> {
    if load(conn, e.collection, &e.key)?.is_some_and(|held| rank(&held) >= rank(e)) {
        return Ok(false);
    }
    store(conn, e)?;
    Ok(true)
}

fn expired(e: &Entry, now: u64) -> bool {
    e.deleted && e.hlc.saturating_add(HORIZON_MS) < now
}

fn bucket(key: &[u8]) -> u8 {
    blake3::hash(key).as_bytes()[0]
}

/// Stamps are left out, so devices that agree on values agree on digests.
fn entry_digest(e: &Entry) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(&[e.collection as u8]);
    h.update(&(e.key.len() as u64).to_be_bytes());
    h.update(&e.key);
    h.update(&(e.value.len() as u64).to_be_bytes());
    h.update(&e.value);
    h.update(&[u8::from(e.deleted)]);
    *h.finalize().as_bytes()
}

fn xor(into: &mut [u8; 32], d: &[u8; 32]) {
    into.iter_mut().zip(d).for_each(|(a, b)| *a ^= b);
}

fn buckets(conn: &Connection, c: Collection, now: u64) -> Result<Vec<[u8; 32]>> {
    let mut out = vec![[0u8; 32]; 256];
    for e in entries(conn, c)?.iter().filter(|e| !expired(e, now)) {
        xor(&mut out[usize::from(bucket(&e.key))], &entry_digest(e));
    }
    Ok(out)
}

fn top(buckets: &[[u8; 32]]) -> [u8; 32] {
    let mut t = [0u8; 32];
    buckets.iter().for_each(|b| xor(&mut t, b));
    t
}

pub(crate) fn next_hlc(conn: &Connection) -> Result<u64> {
    let last = app_prefs::get_tx(conn, HLC).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    let hlc = now_ms().max(last + 1);
    app_prefs::set_tx(conn, HLC, &hlc.to_string())?;
    Ok(hlc)
}

fn observe(conn: &Connection, hlc: u64) -> Result<()> {
    let last = app_prefs::get_tx(conn, HLC).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    if hlc > last {
        app_prefs::set_tx(conn, HLC, &hlc.to_string())?;
    }
    Ok(())
}

/// Records a local change: `None` deletes the key. The caller has already written the app table.
pub(crate) fn write(collection: Collection, key: Vec<u8>, value: Option<Vec<u8>>) -> Result<()> {
    let Some(origin) = this_device() else { return Ok(()) };
    write_with(origin, collection, key, value, |_| Ok(()))
}

pub(crate) fn write_with(
    origin: DeviceId, collection: Collection, key: Vec<u8>, value: Option<Vec<u8>>, apply: impl FnOnce(&Connection) -> Result<()>,
) -> Result<()> {
    let entry = {
        let mut conn = core().db.messages().lock();
        let tx = conn.transaction()?;
        apply(&tx)?;
        let entry = Entry {
            collection,
            key,
            deleted: value.is_none(),
            value: value.unwrap_or_default(),
            hlc: next_hlc(&tx)?,
            origin,
        };
        let changed = merge(&tx, &entry)?;
        tx.commit()?;
        changed.then_some(entry)
    };
    if let Some(entry) = entry {
        queue(entry);
    }
    Ok(())
}

static PENDING: Mutex<Vec<Entry>> = Mutex::new(Vec::new());

/// Batches local changes made close together into one message.
pub(crate) fn queue(entry: Entry) {
    let first = {
        let mut pending = PENDING.lock();
        pending.push(entry);
        pending.len() == 1
    };
    if first {
        core().spawn(async {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            let batch = std::mem::take(&mut *PENDING.lock());
            send_mutations(batch).await;
        });
    }
}

/// Saved Messages, whose control messages travel on the device channel, once there's another device.
pub(crate) fn own_group() -> Option<[u8; 16]> {
    crate::devices::own_list().filter(|l| l.devices.len() > 1).and_then(|_| Conversation::ensure_own())
}

pub(crate) async fn send_now(msg: SyncMsg) -> Result<()> {
    let own = own_group().ok_or(anyhow::anyhow!("no other devices to tell"))?;
    crate::messaging::send_control(own, AppPayload::Sync(msg)).await
}

async fn send(msg: SyncMsg) {
    let Some(own) = own_group() else { return };
    if let Err(e) = crate::messaging::send_control(own, AppPayload::Sync(msg)).await {
        warn!("SYNC: not sent: {e}");
    }
}

async fn send_mutations(entries: Vec<Entry>) {
    for chunk in entries.chunks(BATCH) {
        send(SyncMsg::Mutations(chunk.to_vec())).await;
    }
}

const SEEDED: &str = "sync_seeded";
/// Bumped when a collection joins the seed; seeding only fills keys nobody has.
const SEED_VERSION: &str = "3";

/// Puts what this device held before sync into sync_state once. Clock 0, so any real change made
/// elsewhere wins and a seed only fills a key nobody has.
fn seed(me: DeviceId) -> Result<()> {
    let ipk = crate::account::identity::Identity::local_ipk();
    if app_prefs::get(SEEDED).as_deref() == Some(SEED_VERSION) {
        return Ok(());
    }
    let markers = crate::locked::hidden::MarkerKeys::load();
    let origin = this_device();
    let mut held = contacts::held();
    held.extend(stickers::held());
    {
        let conn = core().db.messages().lock();
        held.extend(prefs::held(&conn)?);
        held.extend(chat_state::held(&conn, ipk)?);
        held.extend(crate::locked::sync::held(&conn, ipk, markers.as_ref(), origin)?);
    }
    // Checked without the lock: finding a hidden chat's person takes it.
    let held: Vec<_> = held.into_iter().filter(|(_, key, _)| !prefs::private_key(key)).collect();
    let seeded = {
        let mut conn = core().db.messages().lock();
        let tx = conn.transaction()?;
        let mut seeded = Vec::new();
        for (collection, key, value) in held {
            if load(&tx, collection, &key)?.is_none() {
                let e = Entry { collection, key, value, deleted: false, hlc: 0, origin: me };
                store(&tx, &e)?;
                seeded.push(e);
            }
        }
        if markers.is_some() {
            app_prefs::set_tx(&tx, SEEDED, SEED_VERSION)?;
        }
        tx.commit()?;
        seeded
    };
    seeded.into_iter().for_each(queue);
    Ok(())
}

/// Rewrites app state from sync_state, for rows a crash skipped or chats that arrived later.
fn reapply() -> Result<()> {
    crate::locked::sync::finish_dropped();
    let rest = {
        let mut conn = core().db.messages().lock();
        let tx = conn.transaction()?;
        // A read mark applies when merged or when its message arrives; rerunning it is a full scan.
        for e in entries(&tx, Collection::ChatState)?.iter().filter(|e| !chat_state::is_read_key(&e.key)) {
            chat_state::apply(&tx, e)?;
        }
        let mut rest = entries(&tx, Collection::Contacts)?;
        rest.retain(|e| contacts::is_contact_key(&e.key) || e.key.starts_with(b"checked:"));
        rest.extend(entries(&tx, Collection::Invites)?);
        rest.extend(entries(&tx, Collection::Stickers)?);
        rest.extend(entries(&tx, Collection::Private)?);
        tx.commit()?;
        rest
    };
    for e in &rest {
        match e.collection {
            Collection::Invites => invites::ensure(e),
            Collection::Stickers => stickers::ensure(e),
            Collection::Private => {
                if let Err(err) = crate::locked::sync::reconcile_key(&e.key) {
                    warn!("SYNC: private chat state not applied: {err}");
                }
            },
            _ if e.key.starts_with(b"checked:") => prefs::ensure(e),
            _ => contacts::ensure(e),
        }
    }
    Ok(())
}

/// Tells our other devices where our state stands; run after the queue drains and hourly.
pub(crate) async fn announce() {
    let (Some(_), Some(from)) = (own_group(), this_device()) else { return };
    if let Err(e) = seed(from) {
        warn!("SYNC: existing state not seeded: {e}");
    }
    match core().spawn_blocking(reapply).await {
        Ok(Ok(())) => {},
        Ok(Err(e)) => warn!("SYNC: state not reapplied: {e}"),
        Err(e) => warn!("SYNC: state reapply task failed: {e}"),
    }
    snapshot::check_away(from, now_ms()).await;
    snapshot::resume();
    let tops = {
        let conn = core().db.messages().lock();
        let now = now_ms();
        let _ = conn.execute(
            "DELETE FROM sync_state WHERE deleted = 1 AND hlc < ?1",
            [now.saturating_sub(HORIZON_MS)],
        );
        if let Ok(spent) = entries(&conn, Collection::Invites) {
            for e in spent.iter().filter(|e| invites::until(e).is_none_or(|t| t <= now)) {
                let _ = conn.execute(
                    "DELETE FROM sync_state WHERE collection = ?1 AND key = ?2",
                    (Collection::Invites as u8, &e.key),
                );
            }
        }
        ALL.iter()
            .map(|c| Ok((*c, top(&buckets(&conn, *c, now)?))))
            .collect::<Result<Vec<_>>>()
    };
    match tops {
        Ok(tops) => send(SyncMsg::Digests { from, tops }).await,
        Err(e) => warn!("SYNC: digests not computed: {e}"),
    }
    send(crate::devices::link::this_info(from)).await;
}

pub(crate) async fn send_info() {
    if let Some(from) = this_device() {
        send(crate::devices::link::this_info(from)).await;
    }
}

/// What a sync message from one of our own devices asks of us.
pub(crate) async fn receive(msg: SyncMsg) {
    let Some(me) = this_device() else { return };
    if matches!(msg, SyncMsg::Digests { .. }) {
        core().spawn(crate::account::backup::rotate_if_due());
        core().spawn(crate::account::backup::resend_key());
    }
    if let SyncMsg::BackupKey { generation, key, sig } = msg {
        if let Err(e) = crate::account::backup::take_key(generation, key.0, sig.0) {
            warn!("SYNC: new backup key not stored: {e}");
        }
        return;
    }
    if let SyncMsg::Reseat { from, group, sig } = msg {
        return crate::groups::devices::reseat(from, group.0, sig.0).await;
    }
    if let SyncMsg::Leaving { from, sig } = msg {
        return crate::devices::link::left(from, sig.0).await;
    }
    if let SyncMsg::DeviceInfo { from, platform, app, system, open } = &msg {
        if crate::devices::link::told(*from, platform, app, system, *open) {
            send(crate::devices::link::this_info(me)).await;
        }
        return;
    }
    if matches!(msg, SyncMsg::Snapshot { .. } | SyncMsg::SnapshotAck { .. } | SyncMsg::SnapshotAsk { .. } | SyncMsg::LateHistory { .. }) {
        return snapshot::receive(me, msg).await;
    }
    let (replies, applied) = {
        let mut conn = core().db.messages().lock();
        let saved_taken = TAKEN.lock().clone();
        let saved_latest = LATEST.lock().clone();
        let result = (|| {
            let tx = conn.transaction()?;
            let (replies, applied) = handle(&tx, me, msg, now_ms())?;
            for e in &applied {
                apply(&tx, e)?;
            }
            tx.commit()?;
            anyhow::Ok((replies, applied))
        })();
        match result {
            Ok(done) => done,
            Err(e) => {
                *TAKEN.lock() = saved_taken;
                *LATEST.lock() = saved_latest;
                return warn!("SYNC: message not applied: {e}");
            },
        }
    };
    let mut private = Vec::new();
    for e in &applied {
        match e.collection {
            Collection::Deleted => deleted::remove(e),
            Collection::Contacts if contacts::is_contact_key(&e.key) => contacts::ensure(e),
            Collection::Contacts | Collection::Settings => prefs::applied(e),
            Collection::Invites => invites::ensure(e),
            Collection::Stickers => stickers::ensure(e),
            Collection::Private => private.push(e.clone()),
            _ => {},
        }
    }
    if !private.is_empty() {
        let task = core().spawn_blocking(move || {
            for e in private {
                let present = {
                    let conn = core().db.messages().lock();
                    load(&conn, Collection::Private, &e.key).ok().flatten().is_some()
                };
                let result = if crate::locked::sync::is_retirement(&e) {
                    Ok(())
                } else if e.deleted && !present {
                    crate::locked::sync::dropped(&e.key)
                } else {
                    crate::locked::sync::reconcile_key(&e.key)
                };
                if let Err(err) = result {
                    warn!("SYNC: private chat state not applied: {err}");
                }
            }
        });
        if let Err(err) = task.await {
            warn!("SYNC: private chat apply task failed: {err}");
        }
    }
    for (reply, stamp) in replies {
        match reply {
            SyncMsg::Entries { from, to, collection, buckets, entries, reply, .. } => {
                send_chunks(from, to, collection, buckets, entries, reply, stamp.unwrap_or_else(next_chunk_stamp)).await
            },
            other => send(other).await,
        }
    }
}

const CHUNK_MARKER: &[u8] = b"promtuz-sync-replacement-v1:";

fn marker_collection(collection: Collection) -> Collection {
    if collection == Collection::Deleted { Collection::Settings } else { Collection::Deleted }
}

fn next_chunk_stamp() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = now_ms();
    let mut prev = LAST.load(Ordering::Relaxed);
    loop {
        let next = now.max(prev.saturating_add(1));
        match LAST.compare_exchange_weak(prev, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return next,
            Err(current) => prev = current,
        }
    }
}

fn chunk_marker(
    collection: Collection, id: [u8; 8], index: u32, total: u32, from: DeviceId, stamp: u64,
) -> Entry {
    Entry {
        collection: marker_collection(collection),
        key: [CHUNK_MARKER, &id, &index.to_be_bytes(), &total.to_be_bytes()].concat(),
        value: Vec::new(),
        deleted: false,
        hlc: stamp,
        origin: from,
    }
}

fn parse_marker(entries: &[Entry], collection: Collection) -> Option<(u64, [u8; 8], usize, usize)> {
    entries.iter().find_map(|e| {
        if e.collection == collection {
            return None;
        }
        let rest = e.key.strip_prefix(CHUNK_MARKER)?;
        let id: [u8; 8] = rest.get(..8)?.try_into().ok()?;
        let index = u32::from_be_bytes(rest.get(8..12)?.try_into().ok()?) as usize;
        let total = u32::from_be_bytes(rest.get(12..16)?.try_into().ok()?) as usize;
        (total > 0 && total <= 1 << 16 && index < total).then_some((e.hlc, id, index, total))
    })
}

/// Splits a bucket set across messages; only the last asks for a reply or ends a replacement.
async fn send_chunks(
    from: DeviceId, to: DeviceId, collection: Collection, buckets: Vec<u8>, entries: Vec<Entry>, reply: bool, stamp: u64,
) {
    let chunks: Vec<Vec<Entry>> =
        if entries.is_empty() { vec![vec![]] } else { entries.chunks(BATCH).map(<[Entry]>::to_vec).collect() };
    let n = chunks.len();
    let id: [u8; 8] = rand::random();
    for (i, mut entries) in chunks.into_iter().enumerate() {
        entries.push(chunk_marker(collection, id, i as u32, n as u32, from, stamp));
        let last = i + 1 == n;
        send(SyncMsg::Entries { from, to, collection, buckets: buckets.clone(), entries, reply: reply && last, last })
            .await;
    }
}

fn stale(conn: &Connection, now: u64) -> bool {
    app_prefs::get_tx(conn, MATCHED)
        .and_then(|v| v.parse::<u64>().ok())
        .is_some_and(|t| now.saturating_sub(t) > HORIZON_MS)
}

#[derive(Clone)]
struct Taken {
    id: Option<[u8; 8]>,
    stamp: u64,
    updated: u64,
    from: DeviceId,
    collection: Collection,
    total: usize,
    seen: std::collections::BTreeSet<usize>,
    keys: Vec<Vec<u8>>,
    last: Option<Vec<u8>>,
    reply: bool,
}

/// Keys a stale device took from each peer during one replacement, until all its chunks arrive.
static TAKEN: Mutex<Vec<Taken>> = Mutex::new(Vec::new());
/// Newest replacement stamp seen from each peer for a collection.
static LATEST: Mutex<Vec<(DeviceId, Collection, u64, u64)>> = Mutex::new(Vec::new());

type Reply = (SyncMsg, Option<u64>);
pub(crate) type Held = (Collection, Vec<u8>, Vec<u8>);

/// Merges or answers one message. Returns the replies and the entries the app tables need.
fn handle(conn: &Connection, me: DeviceId, msg: SyncMsg, now: u64) -> Result<(Vec<Reply>, Vec<Entry>)> {
    let mut applied = Vec::new();
    let mut replies = Vec::new();
    match msg {
        SyncMsg::Mutations(incoming) => {
            for e in incoming {
                if accept(conn, &e, now)? && merge(conn, &e)? {
                    applied.push(e);
                }
            }
        },
        SyncMsg::Digests { from, tops } => {
            let mut differ = false;
            for (c, theirs) in tops {
                let ours = buckets(conn, c, now)?;
                if top(&ours) != theirs {
                    differ = true;
                    replies.push((SyncMsg::Buckets { from: me, to: from, collection: c, digests: ours }, None));
                }
            }
            if !differ {
                app_prefs::set_tx(conn, MATCHED, &now.to_string())?;
            }
        },
        SyncMsg::Buckets { from, to, collection, digests } if to == me && digests.len() == 256 => {
            let ours = buckets(conn, collection, now)?;
            let differ: Vec<u8> =
                (0..=255u8).filter(|b| ours[usize::from(*b)] != digests[usize::from(*b)]).collect();
            if differ.is_empty() {
                app_prefs::set_tx(conn, MATCHED, &now.to_string())?;
            } else {
                // A stale device sends nothing first: its expired deletions would come back.
                let entries = if stale(conn, now) { vec![] } else { in_buckets(conn, collection, &differ, now)? };
                let stamp = next_chunk_stamp();
                replies.push((SyncMsg::Entries {
                    from: me,
                    to: from,
                    collection,
                    buckets: differ,
                    entries,
                    reply: true,
                    last: true,
                }, Some(stamp)));
            }
        },
        SyncMsg::Entries { from, to, collection, buckets, entries, reply, last } if to == me => {
            let marker = parse_marker(&entries, collection);
            let incoming = entries
                .into_iter()
                .filter(|e| e.collection == collection && buckets.contains(&bucket(&e.key)));
            let was_stale = stale(conn, now);
            if was_stale {
                // Theirs are the truth for these buckets: take each entry, then drop what they lack.
                let superseded = if let Some((stamp, _, _, _)) = marker {
                    let mut latest = LATEST.lock();
                    latest.retain(|(_, _, _, updated)| now.saturating_sub(*updated) <= EXCHANGE_TTL_MS);
                    match latest.iter_mut().find(|(f, c, _, _)| *f == from && *c == collection) {
                        Some((_, _, latest_stamp, updated)) => {
                            if stamp < *latest_stamp {
                                true
                            } else {
                                if stamp > *latest_stamp {
                                    *latest_stamp = stamp;
                                }
                                *updated = now;
                                false
                            }
                        },
                        None => {
                            latest.push((from, collection, stamp, now));
                            false
                        },
                    }
                } else {
                    false
                };
                if !superseded {
                    // ponytail: markerless old senders share one replacement bucket until TTL.
                    let (stamp, index, id, total) = match marker {
                        Some((stamp, id, index, total)) => (stamp, index, Some(id), total),
                        None => (0, 0, None, 1),
                    };
                    let mut keys = Vec::new();
                    for e in incoming {
                        if accept(conn, &e, now)? {
                            keys.push(e.key.clone());
                            if load(conn, collection, &e.key)?.as_ref() != Some(&e) {
                                store(conn, &e)?;
                                applied.push(e);
                            }
                        }
                    }
                    let completion = {
                        let mut all = TAKEN.lock();
                        all.retain(|t| now.saturating_sub(t.updated) <= EXCHANGE_TTL_MS);
                        if id.is_some() {
                            all.retain(|t| {
                                !(t.from == from && t.collection == collection && t.stamp != stamp)
                            });
                        }
                        let idx = match all.iter().position(|t| {
                            t.id == id
                                && t.stamp == stamp
                                && t.from == from
                                && t.collection == collection
                                && t.total == total
                        }) {
                            Some(idx) => idx,
                            None => {
                                all.push(Taken {
                                    id,
                                    stamp,
                                    updated: now,
                                    from,
                                    collection,
                                    total,
                                    seen: Default::default(),
                                    keys: Vec::new(),
                                    last: None,
                                    reply: false,
                                });
                                all.len() - 1
                            },
                        };
                        let state = &mut all[idx];
                        state.updated = now;
                        if index < total {
                            state.seen.insert(index);
                        }
                        state.keys.extend(keys);
                        state.reply |= reply;
                        if last {
                            state.last = Some(buckets.clone());
                        }
                        if state.last.is_some() && state.seen.len() == total {
                            let state = all.remove(idx);
                            Some((state.last.expect("checked"), state.keys, state.reply))
                        } else {
                            None
                        }
                    };
                    if let Some((buckets, taken, wants_reply)) = completion {
                        for held in in_buckets(conn, collection, &buckets, now)? {
                            if !taken.contains(&held.key) {
                                conn.execute(
                                    "DELETE FROM sync_state WHERE collection = ?1 AND key = ?2",
                                    (collection as u8, &held.key),
                                )?;
                                if !crate::locked::sync::is_retirement(&held) {
                                    applied.push(Entry { deleted: true, value: vec![], ..held });
                                }
                            }
                        }
                        if wants_reply {
                            let entries = in_buckets(conn, collection, &buckets, now)?;
                            let stamp = next_chunk_stamp();
                            replies.push((SyncMsg::Entries {
                                from: me,
                                to: from,
                                collection,
                                buckets,
                                entries,
                                reply: false,
                                last: true,
                            }, Some(stamp)));
                        }
                    }
                }
            } else {
                for e in incoming {
                    if accept(conn, &e, now)? && merge(conn, &e)? {
                        applied.push(e);
                    }
                }
            }
            if reply && last && !was_stale {
                let entries = in_buckets(conn, collection, &buckets, now)?;
                let stamp = next_chunk_stamp();
                replies.push((SyncMsg::Entries { from: me, to: from, collection, buckets, entries, reply: false, last: true }, Some(stamp)));
            }
        },
        _ => {},
    }
    Ok((replies, applied))
}

/// Refuses a stamp more than a day ahead, so a fast clock can't win every write.
fn accept(conn: &Connection, e: &Entry, now: u64) -> Result<bool> {
    if e.hlc > now.saturating_add(DAY_MS) {
        warn!("SYNC: refused a {:?} change stamped {} ms ahead", e.collection, e.hlc - now);
        return Ok(false);
    }
    observe(conn, e.hlc)?;
    Ok(true)
}

fn in_buckets(conn: &Connection, c: Collection, which: &[u8], now: u64) -> Result<Vec<Entry>> {
    Ok(entries(conn, c)?
        .into_iter()
        .filter(|e| !expired(e, now) && which.contains(&bucket(&e.key)))
        .collect())
}

/// Writes a merged entry into the app tables.
fn apply(conn: &Connection, e: &Entry) -> Result<()> {
    match e.collection {
        Collection::ChatState => chat_state::apply(conn, e),
        Collection::Contacts | Collection::Settings => prefs::apply(conn, e),
        Collection::Deleted => deleted::apply(conn, e),
        // ponytail: the other collections land with their app wiring (spec 7.1).
        _ => Ok(()),
    }
}

/// The key a chat has on every device: its peer for a direct chat, its group for a group chat.
pub(crate) fn chat_key(conn: &Connection, conversation: &[u8; 16], me: Option<[u8; 32]>) -> Option<[u8; 32]> {
    let row = Conversation::get_tx(conn, conversation)?;
    match row.kind {
        crate::chats::conversation::KIND_DIRECT => Conversation::peer_of_tx(conn, conversation, me),
        crate::chats::conversation::KIND_GROUP => row.mls_group_id.and_then(|g| g.try_into().ok()),
        crate::chats::conversation::KIND_SELF => me,
        _ => None,
    }
}

/// The chat a shared key names here, if we have it.
pub(crate) fn chat_of(conn: &Connection, key: &[u8; 32]) -> Option<[u8; 16]> {
    if crate::account::identity::Identity::local_ipk().as_ref() == Some(key) {
        return Conversation::own_tx(conn);
    }
    Conversation::for_group_tx(conn, key).or_else(|| Conversation::find_direct(conn, key).ok().flatten())
}

#[cfg(test)]
mod tests;
