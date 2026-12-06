//! History for a device main just linked, or one back after its relay queue lapsed (spec 8.1,
//! 8.3). Main builds the snapshot once, keeps its blobs on disk and sends them through the own
//! group one at a time, each after the device merged the last, so an interruption resumes at the
//! blob that wasn't acked. Messages merge by dispatch id, so a resend or a live copy is harmless.
//!
//! The cut (8.2): chats the device isn't seated in when the snapshot is built get a cut at their
//! newest message. Once the device shows up in such a chat, main sends it what came after.

use std::collections::HashSet;
use std::time::Duration;

use anyhow::Result;
use common::proto::device::DeviceId;
use common::proto::sync::SyncMsg;
use common::utils::now_ms;
use log::{info, warn};
use parking_lot::Mutex;

use crate::data::app_prefs;
use crate::state::core;

// ponytail: every own device downloads each blob and drops the ones not for it; per-device
// delivery or an own-device P2P pull (phase 4) would spare them.
const BUDGET: usize = 512 * 1024;
const RESEND_AFTER: Duration = Duration::from_secs(30);
/// Resends of one blob per run before the hourly announce tries again.
const TRIES: u32 = 10;
/// A blob the device failed to merge this often is skipped, so it can't hold the rest back.
const SKIP_AFTER: u32 = 5;
/// A pending marker this old was left by a restart; younger ones are the link's own to build.
const PENDING_STALE_MS: u64 = 5 * 60 * 1000;
/// A device that acks nothing for this long is presumed gone until it asks again (8.3).
const GIVE_UP_MS: u64 = 7 * super::DAY_MS;
/// A relay queue lapses after this, so a device away longer missed messages (spec 8.3).
const QUEUE_TTL_MS: u64 = 30 * super::DAY_MS;
const ONLINE: &str = "sync_online_ms";
const ASKING: &str = "sync_snapshot_ask";
pub(crate) const PROGRESS: &str = "sync_snapshot_progress";
const PREFIX: &str = "sync_snapshot:";

static ACKED: tokio::sync::Notify = tokio::sync::Notify::const_new();
static RUNNING: Mutex<Vec<DeviceId>> = Mutex::new(Vec::new());
static BUILDING: Mutex<Vec<DeviceId>> = Mutex::new(Vec::new());
static FLUSHING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Main's progress sending one snapshot.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Cursor {
    generation: u64,
    next:       u32,
    total:      u32,
    tries:      u32,
    acked_at:   u64,
}

fn key(device: DeviceId) -> String {
    format!("{PREFIX}{device}")
}

fn dir(device: DeviceId, generation: u64) -> String {
    format!("{}/{device}-{generation}", core().db.files_dir("snapshots"))
}

fn cursor(device: DeviceId) -> Option<Cursor> {
    let v = app_prefs::get(&key(device))?;
    let mut n = v.split(' ').map(|x| x.parse::<u64>().ok());
    let mut next = || n.next().flatten();
    Some(Cursor {
        generation: next()?,
        next:       u32::try_from(next()?).ok()?,
        total:      u32::try_from(next()?).ok()?,
        tries:      u32::try_from(next()?).ok()?,
        acked_at:   next()?,
    })
}

fn save(device: DeviceId, c: Cursor) {
    let v = format!("{} {} {} {} {}", c.generation, c.next, c.total, c.tries, c.acked_at);
    if let Err(e) = app_prefs::set(&key(device), &v) {
        warn!("SNAPSHOT: progress not saved: {e}");
    }
}

/// Drops every build for `device` but `keep`.
fn clear(device: DeviceId, keep: Option<u64>) {
    let root = core().db.files_dir("snapshots");
    let Ok(dirs) = std::fs::read_dir(&root) else { return };
    let ours = format!("{device}-");
    for d in dirs.flatten() {
        let name = d.file_name().to_string_lossy().into_owned();
        if name.strip_prefix(&ours).is_some_and(|g| keep.is_none_or(|k| g != k.to_string())) {
            let _ = std::fs::remove_dir_all(d.path());
        }
    }
}

fn finish(device: DeviceId) {
    clear(device, None);
    let _ = app_prefs::remove(&key(device));
}

fn listed(device: DeviceId) -> bool {
    crate::data::device::own_list().is_some_and(|l| l.devices.iter().any(|d| d.device_id == device))
}

/// Main heads the list: a restore mints a list naming only it, and links append.
fn main_id() -> Option<DeviceId> {
    crate::data::device::own_list()?.devices.first().map(|d| d.device_id)
}

/// Main: a device was just linked. Recorded first, so a restart before the build still builds.
pub(crate) fn linked(device: DeviceId) {
    let _ = app_prefs::set(&key(device), &format!("pending {}", now_ms()));
}

/// Main: a chat was locked, so snapshots still being sent are built again without it.
pub(crate) fn rebuild_pending() {
    for (k, _) in app_prefs::with_prefix(PREFIX) {
        if let Some(device) = k.strip_prefix(PREFIX).and_then(|d| d.parse().ok()) {
            start(device);
        }
    }
}

/// A linked device: ask main for history until all of it arrived.
pub(crate) fn expect_history() {
    let _ = app_prefs::remove(PROGRESS);
    let _ = app_prefs::set(ASKING, "1");
}

/// Blobs merged of `total`; `total` 0 while the snapshot isn't built or hasn't started arriving.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct HistoryProgress {
    pub done:  u32,
    pub total: u32,
}

/// A linked device still waiting for history from main.
pub fn incoming() -> Option<HistoryProgress> {
    // A link that failed after asking can leave the marker behind on what became a main.
    if crate::data::device::is_main() {
        return None;
    }
    app_prefs::get(ASKING)?;
    let (done, total) = app_prefs::get(PROGRESS)
        .and_then(|v| {
            let (d, t) = v.split_once('/')?;
            Some((d.parse().ok()?, t.parse().ok()?))
        })
        .unwrap_or((0, 0));
    Some(HistoryProgress { done, total })
}

/// Main: history still being sent to `device`.
pub fn outgoing(device: DeviceId) -> Option<HistoryProgress> {
    if app_prefs::get(&key(device))?.starts_with("pending") {
        return Some(HistoryProgress { done: 0, total: 0 });
    }
    cursor(device).map(|c| HistoryProgress { done: c.next.min(c.total), total: c.total })
}

/// Main: build a fresh snapshot for `device` and send it.
pub(crate) fn start(device: DeviceId) {
    {
        let mut building = BUILDING.lock();
        if building.contains(&device) {
            return;
        }
        building.push(device);
    }
    core().spawn(async move {
        let built = tokio::task::spawn_blocking(move || build(device)).await;
        BUILDING.lock().retain(|d| *d != device);
        match built {
            Ok(Ok(c)) => {
                info!("SNAPSHOT: {} blobs for device {device}", c.total);
                run(device).await;
            },
            Ok(Err(e)) => warn!("SNAPSHOT: not built: {e}"),
            Err(e) => warn!("SNAPSHOT: not built: {e}"),
        }
    });
}

/// The pending marker or the old cursor stays until the new cursor replaces it, so a failed build
/// is retried on the next announce.
fn build(device: DeviceId) -> Result<Cursor> {
    let generation = rand::random::<u64>() >> 12;
    let dir = dir(device, generation);
    std::fs::create_dir_all(&dir)?;
    let cut = cuts(device)?;
    let mut total = 0u32;
    crate::data::backup::snapshot(BUDGET, &mut |blob| {
        std::fs::write(format!("{dir}/{total}"), blob)?;
        total += 1;
        Ok(())
    })?;
    {
        let conn = core().db.messages().lock();
        for (conversation, after) in cut {
            conn.execute(
                "INSERT OR REPLACE INTO snapshot_cuts (device_id, conversation_id, after_id, at_ms) VALUES (?1, ?2, ?3, ?4)",
                (device, conversation.as_slice(), after, now_ms()),
            )?;
        }
    }
    let c = Cursor { generation, next: 0, total, tries: 0, acked_at: now_ms() };
    save(device, c);
    clear(device, Some(generation));
    Ok(c)
}

/// The chats `device` isn't seated in yet, each with its newest message id. Read before the dump,
/// so a message landing in between is sent twice rather than missed.
fn cuts(device: DeviceId) -> Result<Vec<([u8; 16], String)>> {
    let Some(ipk) = crate::data::identity::Identity::local_ipk() else { return Ok(vec![]) };
    let provider = crate::mls::PromtuzMlsProvider::shared();
    let mut out = vec![];
    for row in crate::data::conversation::Conversation::list() {
        let Some(gid) = row.mls_group_id.as_deref().and_then(|g| <[u8; 32]>::try_from(g).ok()) else { continue };
        let seated = matches!(crate::mls::MlsGroupHandle::load(&provider, &gid), Ok(Some(g))
            if crate::groups::devices::present(&g, &ipk).contains(&device));
        if !seated {
            let newest: Option<String> = core().db.messages().lock().query_row(
                "SELECT (SELECT id FROM messages WHERE conversation_id = ?1 ORDER BY rowid DESC LIMIT 1)",
                [row.id.as_slice()],
                |r| r.get(0),
            )?;
            out.push((row.id, newest.unwrap_or_default()));
        }
    }
    Ok(out)
}

/// Main: carry on with unfinished snapshots and pass on what a newly seated device missed.
pub(crate) fn resume() {
    if !crate::data::device::is_main() {
        return;
    }
    if let Some(list) = crate::data::device::own_list() {
        let ids: Vec<String> = list.devices.iter().map(|d| d.device_id.to_string()).collect();
        let _ = core().db.messages().lock().execute(
            &format!("DELETE FROM snapshot_cuts WHERE device_id NOT IN ({}) OR at_ms < ?1", ids.join(",")),
            [now_ms().saturating_sub(QUEUE_TTL_MS)],
        );
    }
    for (k, v) in app_prefs::with_prefix(PREFIX) {
        let Some(device) = k.strip_prefix(PREFIX).and_then(|d| d.parse().ok()) else { continue };
        if let Some(at) = v.strip_prefix("pending ") {
            if at.parse::<u64>().is_ok_and(|at| now_ms().saturating_sub(at) > PENDING_STALE_MS) {
                start(device);
            }
        } else {
            core().spawn(run(device));
        }
    }
    if !FLUSHING.swap(true, std::sync::atomic::Ordering::AcqRel) {
        core().spawn(async {
            flush_cuts().await;
            FLUSHING.store(false, std::sync::atomic::Ordering::Release);
        });
    }
}

async fn run(device: DeviceId) {
    {
        let mut running = RUNNING.lock();
        if running.contains(&device) {
            return;
        }
        running.push(device);
    }
    if let Some(me) = super::this_device() {
        send_all(me, device).await;
    }
    RUNNING.lock().retain(|d| *d != device);
}

async fn send_all(me: DeviceId, device: DeviceId) {
    let mut tries = 0;
    while let Some(mut c) = cursor(device) {
        if c.next >= c.total || !listed(device) {
            info!("SNAPSHOT: device {device} {}", if c.next >= c.total { "has its history" } else { "is gone" });
            return finish(device);
        }
        if now_ms().saturating_sub(c.acked_at) > GIVE_UP_MS {
            warn!("SNAPSHOT: device {device} acked nothing for a week, stopping");
            return finish(device);
        }
        if c.tries >= SKIP_AFTER {
            warn!("SNAPSHOT: device {device} couldn't merge blob {}, skipping it", c.next);
            c = Cursor { next: c.next + 1, tries: 0, ..c };
            save(device, c);
            continue;
        }
        let Ok(blob) = std::fs::read(format!("{}/{}", dir(device, c.generation), c.next)) else {
            warn!("SNAPSHOT: blob {} for device {device} is missing, building a new one", c.next);
            return start(device);
        };
        let acked = ACKED.notified();
        tokio::pin!(acked);
        acked.as_mut().enable();
        let (generation, seq, total) = (c.generation, c.next, c.total);
        super::send(SyncMsg::Snapshot { from: me, to: device, generation, seq, total, blob }).await;
        let _ = tokio::time::timeout(RESEND_AFTER, acked).await;
        if cursor(device).is_some_and(|now| now.generation != generation || now.next > seq) {
            tries = 0;
        } else {
            tries += 1;
            if tries >= TRIES {
                return;
            }
        }
    }
}

/// Main: for each cut whose device is now seated in its chat, send what came after the cut.
async fn flush_cuts() {
    let (Some(me), Some(ipk)) = (super::this_device(), crate::data::identity::Identity::local_ipk()) else {
        return;
    };
    let cuts: Vec<(DeviceId, [u8; 16], String)> = {
        let conn = core().db.messages().lock();
        crate::db::all(&conn, "SELECT device_id, conversation_id, after_id FROM snapshot_cuts", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap_or_default()
    };
    if cuts.is_empty() {
        return;
    }
    let Ok(key) = crate::data::backup::account_backup_key() else { return };
    let provider = crate::mls::PromtuzMlsProvider::shared();
    for (device, conversation, after) in cuts {
        let Some(gid) = crate::data::conversation::Conversation::get(&conversation)
            .and_then(|r| r.mls_group_id)
            .and_then(|g| <[u8; 32]>::try_from(g).ok())
        else {
            continue;
        };
        let seated = matches!(crate::mls::MlsGroupHandle::load(&provider, &gid), Ok(Some(g))
            if crate::groups::devices::present(&g, &ipk).contains(&device));
        if !seated {
            continue;
        }
        let mut blobs = vec![];
        if let Err(e) = crate::data::backup::chat_since(&key, &conversation, &after, BUDGET, &mut |b| {
            blobs.push(b);
            Ok(())
        }) {
            warn!("SNAPSHOT: messages after the cut not packed: {e}");
            continue;
        }
        info!("SNAPSHOT: device {device} joined a chat, passing {} blobs from before", blobs.len());
        // ponytail: sent once under the exchange TTL; the device was just seated, so it's online.
        for blob in blobs {
            super::send(SyncMsg::LateHistory { from: me, to: device, blob }).await;
        }
        let _ = core().db.messages().lock().execute(
            "DELETE FROM snapshot_cuts WHERE device_id = ?1 AND conversation_id = ?2",
            (device, conversation.as_slice()),
        );
    }
}

/// Seq numbers merged per snapshot generation, so a resend isn't merged twice.
static MERGED: Mutex<Option<(u64, HashSet<u32>)>> = Mutex::new(None);

/// Our devices' snapshot messages. History is taken from main only.
pub(super) async fn receive(me: DeviceId, msg: SyncMsg) {
    let from_main = |from: DeviceId| from != me && main_id() == Some(from);
    match msg {
        SyncMsg::Snapshot { from, to, generation, seq, total, blob } if to == me && from_main(from) => {
            let fresh = {
                let mut merged = MERGED.lock();
                let set = match &mut *merged {
                    Some((g, set)) if *g == generation => set,
                    other => &mut other.insert((generation, HashSet::new())).1,
                };
                !set.contains(&seq)
            };
            let merged = if fresh {
                tokio::task::spawn_blocking(move || crate::data::backup::merge_snapshot(&blob))
                    .await
                    .unwrap_or_else(|e| Err(e.into()))
            } else {
                Ok(())
            };
            if let Err(e) = &merged {
                warn!("SNAPSHOT: blob {seq} not merged: {e}");
            } else {
                if let Some((_, set)) = &mut *MERGED.lock() {
                    set.insert(seq);
                }
                let _ = app_prefs::set(PROGRESS, &format!("{}/{total}", seq + 1));
            }
            // Main skips a last blob that keeps failing and finishes, so the ask can't wait on it.
            if seq + 1 >= total {
                let _ = app_prefs::remove(ASKING);
            }
            super::send(SyncMsg::SnapshotAck { from: me, to: from, generation, seq, merged: merged.is_ok() }).await;
        },
        SyncMsg::SnapshotAck { from, to, generation, seq, merged } if to == me => {
            if let Some(c) = cursor(from).filter(|c| c.generation == generation && c.next == seq) {
                if merged {
                    save(from, Cursor { next: seq + 1, tries: 0, acked_at: now_ms(), ..c });
                } else {
                    save(from, Cursor { tries: c.tries + 1, acked_at: now_ms(), ..c });
                }
                ACKED.notify_waiters();
            }
        },
        SyncMsg::LateHistory { from, to, blob } if to == me && from_main(from) => {
            if let Ok(Err(e)) = tokio::task::spawn_blocking(move || crate::data::backup::merge_snapshot(&blob)).await {
                warn!("SNAPSHOT: late messages not merged: {e}");
            }
        },
        SyncMsg::SnapshotAsk { from } if from != me && crate::data::device::is_main() && listed(from) => {
            // A device mid-snapshot or just linked gets one already.
            if app_prefs::get(&key(from)).is_none() && !BUILDING.lock().contains(&from) {
                info!("SNAPSHOT: device {from} is back after its queue lapsed");
                start(from);
            }
        },
        _ => {},
    }
}

/// A linked device away longer than its queue lasts, or one still missing its first history, asks
/// main on each announce until the last blob arrives.
pub(super) async fn check_away(me: DeviceId, now: u64) {
    if crate::data::device::is_main() {
        return;
    }
    let last = app_prefs::get(ONLINE).and_then(|v| v.parse::<u64>().ok());
    if last.is_some_and(|t| now.saturating_sub(t) > QUEUE_TTL_MS) {
        expect_history();
    }
    let _ = app_prefs::set(ONLINE, &now.to_string());
    if app_prefs::get(ASKING).is_some() {
        super::send(SyncMsg::SnapshotAsk { from: me }).await;
    }
}
