//! A video served while it is still being encoded. The receiver follows its stable chunks under a
//! key derived from the message, so older peers simply answer that it is unavailable. At completion
//! the followed file seeds the real partial, whose chunks are rechecked against the final manifest:
//! whatever the encoder rewrote when it finished, such as the MP4 header, is fetched again.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::Result;
use common::proto::mls_wire::AppPayload;
use common::utils::now_secs;
use parking_lot::Mutex;
use rusqlite::{OptionalExtension, params};

use super::ranges::ChunkRange;
use super::{
    CHUNK_DEADLINE, CONTROL_TIMEOUT, Failure, FailureKind, TransferSend, bounded, expect_fin,
    remote_failure, store, v2, wire,
};
use crate::chats::message::STATUS_PREPARING;
use crate::state::{Core, core};

const CHUNK: u64 = ::store::files::CHUNK_SIZE as u64;
const POLL: Duration = Duration::from_secs(1);

/// Conversation ids are local to each device, so the key names the author and its dispatch id.
pub(crate) fn key(author: &[u8; 32], target: &[u8; 16]) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(b"promtuz/transfer/stream/v2");
    h.update(author);
    h.update(target);
    *h.finalize().as_bytes()
}

#[derive(Default)]
pub(crate) struct Streams {
    sources: Mutex<HashMap<[u8; 32], Source>>,
    /// The flag clears when the followed file is handed to the real download; no write follows it.
    follows: Mutex<HashMap<[u8; 32], Arc<Mutex<bool>>>>,
    serial: AtomicU64,
}

struct Source {
    conversation: [u8; 16],
    target: [u8; 16],
    path: String,
    chunks: Vec<[u8; 32]>,
    serial: u64,
}

pub(crate) struct Published {
    core: &'static Core,
    key: [u8; 32],
    serial: u64,
}

impl Drop for Published {
    fn drop(&mut self) {
        let mut sources = self.core.transfers.streams.sources.lock();
        if sources.get(&self.key).is_some_and(|s| s.serial == self.serial) {
            sources.remove(&self.key);
        }
    }
}

/// Serves `path` while it grows, until the returned guard drops.
pub(crate) fn publish(conversation: [u8; 16], target: [u8; 16], path: String) -> Option<Published> {
    let me = crate::account::identity::Identity::local_ipk()?;
    Some(publish_in(core(), me, conversation, target, path))
}

fn publish_in(c: &'static Core, me: [u8; 32], conversation: [u8; 16], target: [u8; 16], path: String) -> Published {
    let streams = &c.transfers.streams;
    let serial = streams.serial.fetch_add(1, Ordering::Relaxed);
    let key = key(&me, &target);
    streams.sources.lock().insert(key, Source { conversation, target, path, chunks: Vec::new(), serial });
    Published { core: c, key, serial }
}

/// Every whole chunk written so far. A muxer only patches its header when it finishes.
fn snapshot(c: &Core, key: &[u8; 32]) -> Option<(String, ::store::files::Manifest)> {
    let (path, mut chunks, serial) = {
        let sources = c.transfers.streams.sources.lock();
        let s = sources.get(key)?;
        (s.path.clone(), s.chunks.clone(), s.serial)
    };
    let stable = (std::fs::metadata(&path).ok()?.len() / CHUNK) as usize;
    if stable > chunks.len() {
        let mut file = std::fs::File::open(&path).ok()?;
        file.seek(SeekFrom::Start(chunks.len() as u64 * CHUNK)).ok()?;
        let mut buf = vec![0; CHUNK as usize];
        while chunks.len() < stable {
            file.read_exact(&mut buf).ok()?;
            chunks.push(*blake3::hash(&buf).as_bytes());
        }
        let mut sources = c.transfers.streams.sources.lock();
        if let Some(s) = sources.get_mut(key).filter(|s| s.serial == serial && s.chunks.len() < chunks.len()) {
            s.chunks = chunks.clone();
        }
    }
    Some((path, ::store::files::Manifest { total_size: chunks.len() as u64 * CHUNK, chunk_size: CHUNK as u32, chunks }))
}

fn rehash(c: &Core, key: &[u8; 32], index: usize, hash: [u8; 32]) {
    if let Some(s) = c.transfers.streams.sources.lock().get_mut(key)
        && let Some(slot) = s.chunks.get_mut(index) { *slot = hash; }
}

/// Only to a member the message went to, and only while it is still preparing.
fn offered(c: &Core, conversation: &[u8; 16], target: &[u8; 16], peer: &[u8; 32], me: &[u8; 32]) -> bool {
    let paired = crate::people::contact::Contact::is_paired_tx(&c.db.contacts().lock(), peer);
    c.db.messages().lock().query_row(
        "SELECT 1 FROM messages m
           JOIN conversations c ON c.id = m.conversation_id
           JOIN conversation_members cm ON cm.conversation_id = m.conversation_id
           LEFT JOIN conversation_members mine
             ON mine.conversation_id = m.conversation_id AND mine.member_ipk = ?4
          WHERE m.conversation_id = ?1 AND m.dispatch_id = ?2 AND m.outgoing = 1 AND m.deleted = 0
            AND m.status = ?5 AND cm.member_ipk = ?3 AND cm.active = 1
            AND ((c.kind = ?6 AND mine.active = 1) OR (c.kind = ?7 AND ?8))",
        params![
            conversation.as_slice(), target.as_slice(), peer.as_slice(), me.as_slice(), STATUS_PREPARING,
            crate::chats::conversation::KIND_GROUP, crate::chats::conversation::KIND_DIRECT, paired,
        ],
        |_| Ok(()),
    ).is_ok()
}

/// None when `id` names no stream of ours for this peer, so the ordinary lookup answers instead.
pub(super) async fn serve(
    c: &Core, peer: &[u8; 32], me: &[u8; 32], s: &mut TransferSend, limits: v2::Limits, id: [u8; 32],
    requested: Option<Vec<ChunkRange>>,
) -> Option<Result<(), Failure>> {
    let (conversation, target) = {
        let sources = c.transfers.streams.sources.lock();
        let source = sources.get(&id)?;
        (source.conversation, source.target)
    };
    if !offered(c, &conversation, &target, peer, me) { return None; }
    Some(serve_snapshot(c, s, limits, id, requested).await)
}

async fn serve_snapshot(
    c: &Core, s: &mut TransferSend, limits: v2::Limits, id: [u8; 32], requested: Option<Vec<ChunkRange>>,
) -> Result<(), Failure> {
    let Some((path, manifest)) = snapshot(c, &id) else {
        return super::serve::v2_error(s, v2::ErrorCode::Unavailable).await;
    };
    let Some(requested) = requested else {
        bounded(CONTROL_TIMEOUT, v2::write_frame(s, &v2::Frame::Manifest(manifest))).await?;
        bounded(CONTROL_TIMEOUT, v2::write_frame(s, &v2::Frame::Complete { chunks_sent: 0 })).await?;
        return s.finish().map_err(|e| Failure::wire(e.into()));
    };
    let Ok(count) = v2::validate_ranges(&requested, &manifest, limits) else {
        return super::serve::v2_error(s, v2::ErrorCode::InvalidRequest).await;
    };
    let Ok(mut file) = std::fs::File::open(&path) else {
        return super::serve::v2_error(s, v2::ErrorCode::Unavailable).await;
    };
    for index in requested.iter().flat_map(|r| r.start..r.end) {
        let mut bytes = vec![0; CHUNK as usize];
        if file.seek(SeekFrom::Start(index as u64 * CHUNK)).is_err() || file.read_exact(&mut bytes).is_err() {
            return super::serve::v2_error(s, v2::ErrorCode::Storage).await;
        }
        let hash = *blake3::hash(&bytes).as_bytes();
        if hash != manifest.chunks[index as usize] {
            // Rewritten since it was described. The next Describe carries the new hash.
            rehash(c, &id, index as usize, hash);
            return super::serve::v2_error(s, v2::ErrorCode::Busy).await;
        }
        bounded(CHUNK_DEADLINE, v2::write_frame(s, &v2::Frame::Chunk { index, bytes })).await?;
    }
    bounded(CONTROL_TIMEOUT, v2::write_frame(s, &v2::Frame::Complete { chunks_sent: count })).await?;
    s.finish().map_err(|e| Failure::wire(e.into()))
}

struct Follow {
    conversation: [u8; 16],
    target: [u8; 16],
    peer: [u8; 32],
    path: String,
    have: u32,
}

fn follow_row(c: &Core, key: &[u8; 32]) -> Option<Follow> {
    c.db.transfers().lock().query_row(
        "SELECT conversation_id, dispatch_id, peer, path, have FROM stream_follows WHERE key = ?1",
        [key.as_slice()],
        |r| {
            let conversation: Vec<u8> = r.get(0)?;
            let target: Vec<u8> = r.get(1)?;
            let peer: Vec<u8> = r.get(2)?;
            Ok((conversation, target, peer, r.get::<_, String>(3)?, r.get::<_, u32>(4)?))
        },
    ).optional().ok().flatten().and_then(|(conversation, target, peer, path, have)| Some(Follow {
        conversation: conversation.try_into().ok()?, target: target.try_into().ok()?,
        peer: peer.try_into().ok()?, path, have,
    }))
}

/// The author of an incoming video that is still preparing, or None once it is complete or gone.
fn preparing_author(c: &Core, conversation: &[u8; 16], target: &[u8; 16]) -> Option<[u8; 32]> {
    let author: Vec<u8> = c.db.messages().lock().query_row(
        "SELECT m.sender_ipk FROM messages m JOIN message_media mm
           ON mm.conversation_id = m.conversation_id AND mm.dispatch_id = m.dispatch_id
          WHERE m.conversation_id = ?1 AND m.dispatch_id = ?2 AND m.outgoing = 0 AND m.deleted = 0
            AND mm.file_id IS NULL AND mm.mime = 'video/mp4'",
        (conversation.as_slice(), target.as_slice()),
        |r| r.get(0),
    ).optional().ok().flatten()?;
    author.try_into().ok()
}

/// Pulls a preparing video as the sender encodes it. Once complete, the ordinary download takes
/// over with what was already pulled.
pub async fn follow(conversation: [u8; 16], target: [u8; 16]) -> Result<()> {
    let c = core();
    anyhow::ensure!(!crate::locked::is_private(&conversation), "a locked chat downloads once the video is ready");
    let Some(peer) = preparing_author(c, &conversation, &target) else {
        anyhow::bail!("this video is no longer preparing");
    };
    let key = key(&peer, &target);
    c.db.transfers().lock().execute(
        "INSERT OR IGNORE INTO stream_follows (key, conversation_id, dispatch_id, peer, path, have, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6)",
        params![key.as_slice(), conversation.as_slice(), target.as_slice(), peer.as_slice(),
            store::partial_path(c.db, &key), now_secs() as i64],
    )?;
    run(c, key).await;
    Ok(())
}

/// Stops following and drops what was pulled.
pub fn unfollow(conversation: [u8; 16], target: [u8; 16]) {
    let c = core();
    let Ok(key) = c.db.transfers().lock().query_row(
        "SELECT key FROM stream_follows WHERE conversation_id = ?1 AND dispatch_id = ?2",
        (conversation.as_slice(), target.as_slice()), |r| r.get::<_, Vec<u8>>(0),
    ) else { return };
    let Ok(key) = <[u8; 32]>::try_from(key) else { return };
    let alive = c.transfers.streams.follows.lock().get(&key).cloned();
    let _stopped = alive.as_ref().map(|a| { let mut g = a.lock(); *g = false; g });
    forget(c, &key);
}

fn forget(c: &Core, key: &[u8; 32]) {
    if let Some(row) = follow_row(c, key) { let _ = std::fs::remove_file(&row.path); }
    let _ = c.db.transfers().lock().execute("DELETE FROM stream_follows WHERE key = ?1", [key.as_slice()]);
}

/// A FileWant naming a stream we serve to this peer.
pub(crate) fn offered_key(c: &Core, key: &[u8; 32], peer: &[u8; 32], me: &[u8; 32]) -> bool {
    let Some((conversation, target)) = c.transfers.streams.sources.lock().get(key).map(|s| (s.conversation, s.target)) else { return false };
    offered(c, &conversation, &target, peer, me)
}

/// A link to `peer` formed, so followers that gave up on reaching it try again.
pub(crate) fn resume_for(peer: &[u8; 32]) {
    let keys: Vec<Vec<u8>> = {
        let db = core().db.transfers().lock();
        let Ok(mut stmt) = db.prepare("SELECT key FROM stream_follows WHERE peer = ?1") else { return };
        stmt.query_map([peer.as_slice()], |r| r.get(0)).map(|rows| rows.filter_map(|r| r.ok()).collect()).unwrap_or_default()
    };
    for key in keys.into_iter().filter_map(|k| <[u8; 32]>::try_from(k).ok()) {
        core().spawn(run(core(), key));
    }
}

pub(crate) async fn resume() {
    let keys: Vec<Vec<u8>> = {
        let db = core().db.transfers().lock();
        let Ok(mut stmt) = db.prepare("SELECT key FROM stream_follows") else { return };
        stmt.query_map([], |r| r.get(0)).map(|rows| rows.filter_map(|r| r.ok()).collect()).unwrap_or_default()
    };
    for key in keys.into_iter().filter_map(|k| <[u8; 32]>::try_from(k).ok()) {
        core().spawn(run(core(), key));
    }
}

struct Running {
    key: [u8; 32],
    alive: Arc<Mutex<bool>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        let mut follows = core().transfers.streams.follows.lock();
        if follows.get(&self.key).is_some_and(|a| Arc::ptr_eq(a, &self.alive)) { follows.remove(&self.key); }
    }
}

async fn run(c: &'static Core, key: [u8; 32]) {
    let alive = {
        let mut follows = c.transfers.streams.follows.lock();
        if follows.contains_key(&key) { return; }
        let alive = Arc::new(Mutex::new(true));
        follows.insert(key, alive.clone());
        alive
    };
    let _running = Running { key, alive: alive.clone() };
    let Ok(local) = super::auth::local_auth() else { return };
    let mut failures = 0;
    loop {
        if !*alive.lock() { return; }
        let Some(row) = follow_row(c, &key) else { return };
        // It was locked meanwhile, and this is written as it is.
        if crate::locked::is_private(&row.conversation) { return forget(c, &key); }
        if preparing_author(c, &row.conversation, &row.target).is_none() {
            // Complete hands the row to the download first, so only a deleted message is left here.
            let gone = c.db.messages().lock().query_row(
                "SELECT NOT EXISTS(SELECT 1 FROM messages WHERE conversation_id = ?1 AND dispatch_id = ?2 AND deleted = 0)",
                (row.conversation.as_slice(), row.target.as_slice()), |r| r.get::<_, bool>(0),
            ).unwrap_or(false);
            if gone { forget(c, &key); }
            return;
        }
        let step = async {
            let link = bounded(Duration::from_secs(30), async {
                crate::net::p2p::link(row.peer).await
            }).await?;
            pull_more(c, &link, &local, key, &alive, &row).await
        };
        match step.await {
            Ok(true) => failures = 0,
            Ok(false) => tokio::time::sleep(POLL).await,
            // An older sender, or one that just finished: the completion seeds the download.
            Err(e) if matches!(e.kind, FailureKind::Unavailable | FailureKind::Cancelled) => return,
            Err(e) => {
                failures += 1;
                log::debug!("transfer: following {} failed: {e}", hex::encode(&key[..4]));
                if failures == 1 && e.kind == FailureKind::Transport {
                    // As for an ordinary download: the sender dials back, and its link restarts this.
                    let want = AppPayload::FileWant { file_id: key };
                    let _ = tokio::time::timeout(CONTROL_TIMEOUT,
                        crate::messaging::send_control_wake_to(row.conversation, want, row.peer)).await;
                }
                if failures >= 5 { return; }
                tokio::time::sleep(Duration::from_secs(2)).await;
            },
        }
    }
}

/// True when chunks arrived, false when the sender has nothing new yet.
async fn pull_more(
    c: &Core, link: &crate::net::p2p::PeerLink, local: &wire::Auth, key: [u8; 32], alive: &Mutex<bool>, row: &Follow,
) -> Result<bool, Failure> {
    let invalid = |m: &'static str| Failure::new(FailureKind::InvalidData, wire::InvalidFrame(m.into()));
    let (mut s, mut r, limits) = super::pull::open_v2_request(link, local).await?;
    bounded(CONTROL_TIMEOUT, v2::write_frame(&mut s, &v2::Frame::Describe { file_id: key })).await?;
    s.finish().map_err(|e| Failure::wire(e.into()))?;
    let manifest = match bounded(CONTROL_TIMEOUT, v2::read_frame_for(&mut r, v2::ReadPhase::Manifest)).await? {
        v2::Frame::Manifest(m) => m,
        v2::Frame::Error(code) => return Err(remote_failure(code)),
        _ => return Err(invalid("expected a stream manifest")),
    };
    match bounded(CONTROL_TIMEOUT, v2::read_frame_for(&mut r, v2::ReadPhase::Complete)).await? {
        v2::Frame::Complete { chunks_sent: 0 } => {},
        v2::Frame::Error(code) => return Err(remote_failure(code)),
        _ => return Err(invalid("invalid stream manifest completion")),
    }
    expect_fin(&mut r).await?;
    drop(s);
    if manifest.chunk_size as u64 != CHUNK || manifest.total_size != manifest.chunks.len() as u64 * CHUNK {
        return Err(invalid("a stream manifest names whole chunks only"));
    }
    let start = row.have as usize;
    if manifest.chunks.len() <= start { return Ok(false); }
    let end = manifest.chunks.len().min(start + limits.max_chunks as usize);
    let (mut s, mut r, _) = super::pull::open_v2_request(link, local).await?;
    let ranges = vec![ChunkRange { start: start as u32, end: end as u32 }];
    bounded(CONTROL_TIMEOUT, v2::write_frame(&mut s, &v2::Frame::Pull { file_id: key, ranges })).await?;
    s.finish().map_err(|e| Failure::wire(e.into()))?;
    let mut file = ::store::files::StorageFile::open(&row.path, true)
        .map_err(Failure::storage)?;
    for (index, want) in (start..).zip(&manifest.chunks[start..end]) {
        let (got, bytes) = match bounded(CHUNK_DEADLINE, v2::read_frame_for(&mut r, v2::ReadPhase::Chunk)).await? {
            v2::Frame::Chunk { index, bytes } => (index, bytes),
            v2::Frame::Error(code) => return Err(remote_failure(code)),
            _ => return Err(invalid("expected a stream chunk")),
        };
        if got as usize != index || bytes.len() as u64 != CHUNK || *blake3::hash(&bytes).as_bytes() != *want {
            return Err(invalid("stream chunk does not match its description"));
        }
        let live = alive.lock();
        if !*live { return Err(Failure::new(FailureKind::Cancelled, store::Cancelled)); }
        file.seek(SeekFrom::Start(index as u64 * CHUNK)).and_then(|_| file.write_all(&bytes)).map_err(Failure::storage)?;
        c.db.transfers().lock().execute(
            "UPDATE stream_follows SET have = ?2, updated_at = ?3 WHERE key = ?1",
            params![key.as_slice(), index as u32 + 1, now_secs() as i64],
        ).map_err(Failure::storage)?;
        drop(live);
    }
    match bounded(CONTROL_TIMEOUT, v2::read_frame_for(&mut r, v2::ReadPhase::Complete)).await? {
        v2::Frame::Complete { .. } => {},
        v2::Frame::Error(code) => return Err(remote_failure(code)),
        _ => return Err(invalid("invalid stream completion")),
    }
    expect_fin(&mut r).await?;
    Ok(true)
}

/// On completion: the followed file becomes the partial of the finished file, and the download
/// the user asked for continues from it.
pub(crate) fn seed(author: &[u8; 32], target: &[u8; 16], file_id: [u8; 32], size: u64) {
    let c = core();
    let key = key(author, target);
    let alive = c.transfers.streams.follows.lock().get(&key).cloned();
    let stopped = alive.as_ref().map(|a| { let mut g = a.lock(); *g = false; g });
    let Some(row) = follow_row(c, &key) else { return };
    if crate::locked::is_private(&row.conversation) { return forget(c, &key); }
    let _ = c.db.transfers().lock().execute("DELETE FROM stream_follows WHERE key = ?1", [key.as_slice()]);
    drop(stopped);
    let chunks = size.div_ceil(CHUNK) as u32;
    let fresh = store::partial_get_tx(&c.db.transfers().lock(), &file_id).is_none();
    let usable = fresh && std::path::Path::new(&row.path).exists() && ::store::files::StorageFile::open(&row.path, true)
        .and_then(|mut f| if f.len() > size { Ok(f.set_len(size)?) } else { Ok(()) }).is_ok();
    if usable {
        let partial = store::Partial {
            file_id, source_ipk: row.peer, total: size, chunk_size: CHUNK as u32, manifest: None,
            have: row.have.min(chunks), state: store::PENDING, path: row.path, updated_at: now_secs(),
            origin: crate::transfer::downloads::ORIGIN_MANUAL,
        };
        if store::partial_seed_tx(&c.db.transfers().lock(), &partial).is_err() { return; }
    } else {
        let _ = std::fs::remove_file(&row.path);
    }
    c.spawn(async move {
        if let Err(e) = super::download(file_id).await {
            log::debug!("transfer: download after following failed: {e}");
        }
    });
}

#[derive(uniffi::Record)]
pub struct FollowingRecord {
    pub conversation_id: Vec<u8>,
    pub dispatch_id: Vec<u8>,
    pub bytes: u64,
    pub active: bool,
}

pub fn following() -> Vec<FollowingRecord> {
    let c = core();
    let active: Vec<[u8; 32]> = c.transfers.streams.follows.lock().keys().copied().collect();
    let db = c.db.transfers().lock();
    let Ok(mut stmt) = db.prepare("SELECT key, conversation_id, dispatch_id, have FROM stream_follows") else { return Vec::new() };
    stmt.query_map([], |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?, r.get::<_, Vec<u8>>(2)?, r.get::<_, u32>(3)?)))
        .map(|rows| rows.filter_map(|r| r.ok()).filter_map(|(key, conversation, target, have)| Some(FollowingRecord {
            active: active.iter().any(|k| k.as_slice() == key.as_slice()),
            conversation_id: <[u8; 16]>::try_from(conversation).ok()?.into(), dispatch_id: <[u8; 16]>::try_from(target).ok()?.into(),
            bytes: have as u64 * CHUNK,
        })).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::transfer::{device, identity, linked, manifest};

    fn chunks(seeds: &[u8], tail: usize) -> Vec<u8> {
        let mut bytes: Vec<u8> = seeds.iter().flat_map(|s| vec![*s; CHUNK as usize]).collect();
        bytes.extend(vec![0xee; tail]);
        bytes
    }

    /// The receiver pulls only whole chunks as the file grows, and after completion it fetches
    /// just the header the encoder rewrote and the tail it had never seen.
    #[tokio::test]
    async fn a_growing_file_is_followed_and_completion_refetches_only_what_changed() {
        let (sender, receiver) = (identity(91), identity(92));
        let (s, r) = (device(), device());
        s.pair(receiver.ipk);
        let conversation = s.group(&[sender.ipk, receiver.ipk]);
        let target: [u8; 16] = {
            let db = s.core.db.messages().lock();
            let sent = crate::chats::message::Message::save_outgoing_tx(&db, conversation, "", None, Some(sender.ipk)).unwrap();
            db.execute("UPDATE messages SET status = ?1 WHERE dispatch_id = ?2", params![STATUS_PREPARING, sent.inner.dispatch_id]).unwrap();
            sent.inner.dispatch_id.try_into().unwrap()
        };
        let output = s.dir.path().join("encoding.mp4");
        std::fs::write(&output, chunks(&[1, 2], 100)).unwrap();
        let _served = publish_in(s.core, sender.ipk, conversation, target, output.to_string_lossy().into_owned());
        let link = linked(&sender, &receiver).await;
        tokio::spawn(super::super::serve::serve_streams(s.core, link.server.clone(), sender.clone()));

        let key = key(&sender.ipk, &target);
        let path = r.dir.path().join("followed").to_string_lossy().into_owned();
        let alive = Mutex::new(true);
        // Each device mints its own id for the same chat.
        let mut row = Follow { conversation: [0x33; 16], target, peer: sender.ipk, path: path.clone(), have: 0 };
        assert!(pull_more(r.core, &link.client, &receiver, key, &alive, &row).await.unwrap());
        row.have = 2;
        assert!(!pull_more(r.core, &link.client, &receiver, key, &alive, &row).await.unwrap(), "the short tail is not stable yet");

        std::fs::write(&output, chunks(&[1, 2, 3, 4], 100)).unwrap();
        assert!(pull_more(r.core, &link.client, &receiver, key, &alive, &row).await.unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), chunks(&[1, 2, 3, 4], 0));

        let finished = chunks(&[9, 2, 3, 4], 100);
        let file = manifest(&finished, CHUNK as usize);
        let seeded = store::Partial {
            file_id: file.file_id(), source_ipk: sender.ipk, total: file.total_size, chunk_size: CHUNK as u32,
            manifest: None, have: 4, state: store::PENDING, path: path.clone(), updated_at: 0,
            origin: crate::transfer::downloads::ORIGIN_MANUAL,
        };
        store::partial_seed_tx(&r.core.db.transfers().lock(), &seeded).unwrap();
        let lease = store::receiver_lease(r.core, file.file_id());
        let receiver_end = super::super::ranges::Receiver::open_async(r.core, file.file_id(), sender.ipk, file.clone(), file.total_size, &lease).await.unwrap();
        assert_eq!(receiver_end.missing(5, 5), vec![ChunkRange { start: 0, end: 1 }, ChunkRange { start: 4, end: 5 }]);
    }
}
