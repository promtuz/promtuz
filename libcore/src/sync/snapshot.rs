//! History for a device main just linked, or one back after its relay queue lapsed (spec 8.1,
//! 8.3). The device asks, and main packs and sends one piece at a time, each after the device
//! merged the last. Only the place reached is saved, so an interruption resumes there. Messages
//! merge by dispatch id, so a resend or a live copy is harmless.
//!
//! The cut (8.2): chats the device isn't seated in when the sending starts get a cut at their
//! newest message. Once the device shows up in such a chat, main sends it what came after.

use std::collections::HashMap;
use std::time::Duration;

use anyhow::Result;
use common::proto::device::DeviceId;
use common::proto::sync::SyncMsg;
use common::utils::now_ms;
use log::{info, warn};
use parking_lot::Mutex;

use crate::db::app_prefs;
use crate::account::backup::ALL;
use crate::account::backup::Main;
use crate::account::backup::NEWEST;
use crate::account::backup::Place;
use crate::account::backup::merge_snapshot;
use crate::account::backup::piece;
use crate::state::core;

// ponytail: every own device downloads each blob and drops the ones not for it; per-device
// delivery or an own-device P2P pull (phase 4) would spare them.
const BUDGET: usize = 512 * 1024;
const RESEND_AFTER: Duration = Duration::from_secs(30);
/// Resends of one blob per run before the hourly announce tries again.
const TRIES: u32 = 10;
/// A blob the device failed to merge this often is skipped, so it can't hold the rest back.
const SKIP_AFTER: u32 = 5;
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
/// Just linked, and not yet through the first pass that seats them in our chats.
static UNSEATED: Mutex<Vec<DeviceId>> = Mutex::new(Vec::new());
static FLUSHING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// By the id each blob was sent under: whose it is, and main's place and count once merged. A resend
/// is packed again, so it may end elsewhere.
static SENT: Mutex<Option<Sent>> = Mutex::new(None);
type Sent = HashMap<u64, (DeviceId, Option<(Place, u32)>)>;

/// Main's progress sending one device its history.
#[derive(Clone)]
struct Cursor {
    at:       Place,
    done:     u32,
    total:    u32,
    tries:    u32,
    acked_at: u64,
}

fn key(device: DeviceId) -> String {
    format!("{PREFIX}{device}")
}

fn cursor(device: DeviceId) -> Option<Cursor> {
    let v = app_prefs::get(&key(device))?;
    let [stage, chat, id, inline, done, total, tries, acked_at] = v.split(' ').collect::<Vec<_>>().try_into().ok()?;
    Some(Cursor {
        at:       Place {
            stage:  stage.parse().ok()?,
            chat:   hex::decode(chat).ok()?.try_into().ok()?,
            id:     id.into(),
            inline: inline.parse().ok()?,
        },
        done:     done.parse().ok()?,
        total:    total.parse().ok()?,
        tries:    tries.parse().ok()?,
        acked_at: acked_at.parse().ok()?,
    })
}

fn save(device: DeviceId, c: &Cursor) {
    let Place { stage, chat, id, inline } = &c.at;
    let v = format!("{stage} {} {id} {inline} {} {} {} {}", hex::encode(chat), c.done, c.total, c.tries, c.acked_at);
    if let Err(e) = app_prefs::set(&key(device), &v) {
        warn!("SNAPSHOT: progress not saved: {e}");
    }
}

fn forget(device: DeviceId) {
    if let Some(sent) = &mut *SENT.lock() {
        sent.retain(|_, (to, _)| *to != device);
    }
}

fn finish(device: DeviceId) {
    let _ = app_prefs::remove(&key(device));
}

fn listed(device: DeviceId) -> bool {
    crate::devices::own_list().is_some_and(|l| l.devices.iter().any(|d| d.device_id == device))
}

/// Main heads the list: a restore mints a list naming only it, and links append.
fn main_id() -> Option<DeviceId> {
    crate::devices::own_list()?.devices.first().map(|d| d.device_id)
}

/// Main: a device was just linked and will ask for its history. Until then it shows as waiting.
pub(crate) fn linked(device: DeviceId) {
    UNSEATED.lock().push(device);
    if app_prefs::get(&key(device)).is_none() {
        let _ = app_prefs::set(&key(device), "pending");
    }
}

/// Main: the first pass over our chats after the link is done.
pub(crate) fn seated(device: DeviceId) {
    UNSEATED.lock().retain(|d| *d != device);
}

/// A linked device: ask main for history until all of it arrived.
pub(crate) fn expect_history() {
    let _ = app_prefs::remove(PROGRESS);
    let _ = app_prefs::set(ASKING, "1");
}

/// Messages copied of `total`, or 0 of 0 before the first blob.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct HistoryProgress {
    pub done:  u32,
    pub total: u32,
}

/// A linked device still waiting for history from main.
pub fn incoming() -> Option<HistoryProgress> {
    // A link that failed after asking can leave the marker behind on what became a main.
    if crate::devices::is_main() {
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
    if app_prefs::get(&key(device))? == "pending" {
        return Some(HistoryProgress { done: 0, total: 0 });
    }
    cursor(device).map(|c| HistoryProgress { done: c.done, total: c.total })
}

/// Main: where a device's copy starts. The cuts come first, so a message landing in between is sent
/// twice rather than missed.
fn begin(device: DeviceId) -> Result<()> {
    let cut = cuts(device)?;
    let (at, messages) = Place::start()?;
    cut_off(device, "REPLACE", cut)?;
    // ponytail: earlier versions kept packed blobs here; drop once none are left.
    let _ = std::fs::remove_dir_all(core().db.files_dir("snapshots"));
    info!("SNAPSHOT: {messages} messages for device {device}");
    // Two more: one once every chat has its newest message, one so no earlier blob reads as the end.
    save(device, &Cursor { at, done: 0, total: messages + 3, tries: 0, acked_at: now_ms() });
    Ok(())
}

fn cut_off(device: DeviceId, or: &str, cuts: Vec<([u8; 16], String)>) -> Result<()> {
    let conn = core().db.messages().lock();
    for (conversation, after) in cuts {
        conn.execute(
            &format!("INSERT OR {or} INTO snapshot_cuts (device_id, conversation_id, after_id, at_ms) VALUES (?1, ?2, ?3, ?4)"),
            (device, conversation.as_slice(), after, now_ms()),
        )?;
    }
    Ok(())
}

/// The chats `device` isn't seated in yet, each with its newest message id.
fn cuts(device: DeviceId) -> Result<Vec<([u8; 16], String)>> {
    let Some(ipk) = crate::account::identity::Identity::local_ipk() else { return Ok(vec![]) };
    let provider = crate::mls::PromtuzMlsProvider::shared();
    let mut out = vec![];
    for row in crate::chats::conversation::Conversation::list() {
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
    if !crate::devices::is_main() {
        return;
    }
    if let Some(list) = crate::devices::own_list() {
        let ids: Vec<String> = list.devices.iter().map(|d| d.device_id.to_string()).collect();
        let _ = core().db.messages().lock().execute(
            &format!("DELETE FROM snapshot_cuts WHERE device_id NOT IN ({}) OR at_ms < ?1", ids.join(",")),
            [now_ms().saturating_sub(QUEUE_TTL_MS)],
        );
    }
    for (k, _) in app_prefs::with_prefix(PREFIX) {
        if let Some(device) = k.strip_prefix(PREFIX).and_then(|d| d.parse().ok()).filter(|d| cursor(*d).is_some()) {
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
    if let Some(me) = super::this_device()
        && let Err(e) = send_all(me, device).await
    {
        warn!("SNAPSHOT: history for device {device} stopped until it asks again: {e}");
    }
    forget(device);
    RUNNING.lock().retain(|d| *d != device);
}

async fn send_all(me: DeviceId, device: DeviceId) -> Result<()> {
    if cursor(device).is_none() {
        tokio::task::spawn_blocking(move || begin(device)).await??;
    }
    let mut tries = 0;
    while let Some(c) = cursor(device) {
        if !listed(device) {
            info!("SNAPSHOT: device {device} is gone");
            finish(device);
            return Ok(());
        }
        if now_ms().saturating_sub(c.acked_at) > GIVE_UP_MS {
            warn!("SNAPSHOT: device {device} acked nothing for a week, stopping");
            finish(device);
            return Ok(());
        }
        // A chat started before the device is seated only reaches it through the last stage.
        while c.at.stage == ALL && UNSEATED.lock().contains(&device) {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let at = c.at.clone();
        let packed = tokio::task::spawn_blocking(move || piece(&at, BUDGET)).await??;
        if packed.next.is_none() {
            // A chat that appeared meanwhile has no cut, so all of it follows once the device is seated.
            tokio::task::spawn_blocking(move || {
                let new = cuts(device)?.into_iter().map(|(chat, _)| (chat, String::new())).collect();
                cut_off(device, "IGNORE", new)
            })
            .await??;
        }
        let landed = packed.next.as_ref().is_some_and(|at| at.stage > NEWEST);
        let done = (c.done.max(landed as u32) + packed.count).min(c.total - 2);
        let seq = if packed.next.is_some() { done } else { c.total - 1 };
        let id = rand::random();
        SENT.lock().get_or_insert_default().insert(id, (device, packed.next.map(|at| (at, done))));
        let acked = ACKED.notified();
        tokio::pin!(acked);
        acked.as_mut().enable();
        super::send(SyncMsg::Snapshot { from: me, to: device, generation: id, seq, total: c.total, blob: packed.blob }).await;
        let _ = tokio::time::timeout(RESEND_AFTER, acked).await;
        if cursor(device).is_none_or(|now| now.at != c.at) {
            tries = 0;
        } else {
            tries += 1;
            if tries >= TRIES {
                return Ok(());
            }
        }
    }
    Ok(())
}

/// Main: for each cut whose device is now seated in its chat, send what came after the cut.
async fn flush_cuts() {
    let (Some(me), Some(ipk)) = (super::this_device(), crate::account::identity::Identity::local_ipk()) else {
        return;
    };
    let cuts: Vec<(DeviceId, [u8; 16], String, u64)> = {
        let conn = core().db.messages().lock();
        crate::db::all(&conn, "SELECT device_id, conversation_id, after_id, at_ms FROM snapshot_cuts", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .unwrap_or_default()
    };
    if cuts.is_empty() {
        return;
    }
    let provider = crate::mls::PromtuzMlsProvider::shared();
    for (device, conversation, after, since) in cuts {
        let Some(gid) = crate::chats::conversation::Conversation::get(&conversation)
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
        let blobs = match crate::account::backup::chat_since(&conversation, &after, (since / 1000).saturating_sub(3600), BUDGET) {
            Ok(blobs) => blobs,
            Err(e) => {
                warn!("SNAPSHOT: messages after the cut not packed: {e}");
                continue;
            },
        };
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

/// Our devices' snapshot messages. History is taken from main only.
pub(super) async fn receive(me: DeviceId, msg: SyncMsg) {
    let from_main = |from: DeviceId| from != me && main_id() == Some(from);
    match msg {
        SyncMsg::Snapshot { from, to, generation, seq, total, blob } if to == me && from_main(from) => {
            let merged = tokio::task::spawn_blocking(move || merge_snapshot(&blob, Main::History))
                .await
                .unwrap_or_else(|e| Err(e.into()));
            if let Err(e) = &merged {
                warn!("SNAPSHOT: blob {seq} not merged: {e}");
            } else {
                let _ = app_prefs::set(PROGRESS, &format!("{}/{total}", seq + 1));
            }
            // Main skips a last blob that keeps failing and finishes, so the ask can't wait on it.
            if seq + 1 >= total {
                let _ = app_prefs::remove(ASKING);
            }
            super::send(SyncMsg::SnapshotAck { from: me, to: from, generation, seq, merged: merged.is_ok() }).await;
        },
        SyncMsg::SnapshotAck { from, to, generation, merged, .. } if to == me => {
            let sent = SENT.lock().as_ref().and_then(|s| s.get(&generation).cloned());
            let (Some((_, after)), Some(c)) = (sent.filter(|s| s.0 == from), cursor(from)) else { return };
            let tries = c.tries + 1;
            if !merged && tries < SKIP_AFTER {
                save(from, &Cursor { tries, acked_at: now_ms(), ..c });
            } else {
                if !merged {
                    warn!("SNAPSHOT: device {from} couldn't merge a blob at {:?}, skipping it", c.at);
                }
                // The other copies of this blob would move main on again.
                forget(from);
                match after {
                    Some((at, done)) => save(from, &Cursor { at, done, total: c.total, tries: 0, acked_at: now_ms() }),
                    None => {
                        info!("SNAPSHOT: device {from} has its history");
                        finish(from);
                    },
                }
            }
            ACKED.notify_waiters();
        },
        SyncMsg::LateHistory { from, to, blob } if to == me && from_main(from) => {
            if let Ok(Err(e)) = tokio::task::spawn_blocking(move || merge_snapshot(&blob, Main::Late)).await {
                warn!("SNAPSHOT: late messages not merged: {e}");
            }
        },
        SyncMsg::SnapshotAsk { from } if from != me && crate::devices::is_main() && listed(from) => {
            // A week with main off isn't a week of silence.
            if let Some(c) = cursor(from) {
                save(from, &Cursor { acked_at: now_ms(), ..c });
            }
            core().spawn(run(from));
        },
        _ => {},
    }
}

/// A linked device away longer than its queue lasts, or one still missing its first history, asks
/// main on each announce until the last blob arrives.
pub(super) async fn check_away(me: DeviceId, now: u64) {
    if crate::devices::is_main() {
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
