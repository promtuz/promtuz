//! Attachment transfer: chunked-manifest pulls over a [`crate::net::p2p`] link, not store-and-forward.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use crate::net::p2p::diagnostics;
use crate::net::p2p::diagnostics::Event;
use crate::state::Core;
use crate::state::core;
use common::utils::now_secs;
use parking_lot::Mutex;
use tokio::sync::Semaphore;
use tokio::time::timeout;

use pull::DownloadTrigger;
use pull::download_with_policy;
pub use pull::pause;
use serve::offered_to;
use serve::serve_streams;

pub mod downloads;
pub mod preparing;
pub mod staging;
pub mod auth;
pub(crate) mod progress;
mod pull;
pub(crate) mod ranges;
mod serve;
pub(crate) mod sharing;
pub mod store;
pub mod stream;
#[cfg(test)]
mod tests;
pub(crate) mod v2;
pub mod wire;

const DEAD_PARTIAL_TTL_SECS: u64 = 7 * 24 * 60 * 60;

const CONTROL_TIMEOUT: Duration = Duration::from_secs(8);
const CHUNK_TIMEOUT: Duration = Duration::from_secs(30);
const CHUNK_DEADLINE: Duration = Duration::from_secs(5 * 60);
const HELPING_STREAMS: usize = 2;

pub(crate) struct Transfers {
    pub(crate) activity: progress::Activities,
    receivers:      store::Receivers,
    /// Pulls in flight, so two `download`s of one file never co-write its partial.
    downloading:    Mutex<HashMap<[u8; 32], pull::ActiveDownload>>,
    online:         Mutex<HashSet<[u8; 32]>>,
    pulling:        Semaphore,
    serving:        Semaphore,
    helping:        Semaphore,
    /// Recovery scans can read GiB, so they run blocking under a bound of their own.
    recovery_scans: Arc<Semaphore>,
    policy:         Mutex<sharing::Policy>,
    pub(crate) streams: stream::Streams,
}

impl Default for Transfers {
    fn default() -> Self {
        Self {
            activity: Default::default(),
            receivers:      Default::default(),
            downloading:    Default::default(),
            online:         Default::default(),
            pulling:        Semaphore::new(4),
            serving:        Semaphore::new(16),
            helping:        Semaphore::new(HELPING_STREAMS),
            recovery_scans: Arc::new(Semaphore::new(2)),
            policy:         Default::default(),
            streams:        Default::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FailureKind {
    Transport,
    Authentication,
    InvalidData,
    Storage,
    Unavailable,
    Cancelled,
}

#[derive(Debug, thiserror::Error)]
#[error("{kind:?}: {source}")]
struct Failure {
    kind: FailureKind,
    #[source]
    source: anyhow::Error,
}
impl Failure {
    fn new(kind: FailureKind, source: impl Into<anyhow::Error>) -> Self {
        Self { kind, source: source.into() }
    }
    fn wire(e: anyhow::Error) -> Self {
        if let Some(code) = e.downcast_ref::<v2::ErrorCode>() {
            return remote_failure(*code);
        }
        let kind = if e.is::<auth::AuthenticationFailed>() {
            FailureKind::Authentication
        } else if e.is::<wire::InvalidFrame>() {
            FailureKind::InvalidData
        } else {
            FailureKind::Transport
        };
        Self::new(kind, e)
    }
    fn storage(e: impl Into<anyhow::Error>) -> Self {
        let e = e.into();
        let kind =
            if e.is::<store::Cancelled>() { FailureKind::Cancelled } else { FailureKind::Storage };
        Self::new(kind, e)
    }
}

fn remote_failure(code: v2::ErrorCode) -> Failure {
    let kind = match code {
        v2::ErrorCode::Unavailable => FailureKind::Unavailable,
        v2::ErrorCode::Busy => FailureKind::Transport,
        v2::ErrorCode::Storage => FailureKind::Storage,
        v2::ErrorCode::InvalidRequest | v2::ErrorCode::Unsupported => FailureKind::InvalidData,
    };
    Failure::new(kind, code)
}

/// quinn finishes a dropped send stream. An interrupted frame must reset instead, so a stall is
/// not mistaken for a clean but malformed EOF.
struct TransferSend {
    stream: quinn::SendStream,
    finished: bool,
    _request: Option<tokio::sync::OwnedSemaphorePermit>,
}
impl TransferSend {
    fn new(stream: quinn::SendStream) -> Self {
        Self { stream, finished: false, _request: None }
    }
    fn finish(&mut self) -> Result<(), quinn::ClosedStream> {
        self.stream.finish()?;
        self.finished = true;
        Ok(())
    }
}
impl std::ops::Deref for TransferSend {
    type Target = quinn::SendStream;
    fn deref(&self) -> &Self::Target {
        &self.stream
    }
}
impl std::ops::DerefMut for TransferSend {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.stream
    }
}
impl Drop for TransferSend {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.stream.reset(0u32.into());
        }
    }
}

async fn bounded<T>(
    limit: Duration, work: impl std::future::Future<Output = anyhow::Result<T>>,
) -> Result<T, Failure> {
    timeout(limit, work)
        .await
        .map_err(|_| Failure::new(FailureKind::Transport, anyhow::anyhow!("transfer stalled")))?
        .map_err(Failure::wire)
}

/// Complete is terminal: trailing bytes are a protocol error, and a missing FIN times out.
async fn expect_fin(r: &mut quinn::RecvStream) -> Result<(), Failure> {
    bounded(CONTROL_TIMEOUT, async {
        let mut byte = [0; 1];
        if r.read(&mut byte).await?.is_some() {
            return Err(wire::InvalidFrame("data after completed request".into()).into());
        }
        Ok(())
    })
    .await
}

fn report_failure(kind: FailureKind) {
    let event = match kind {
        FailureKind::Authentication => Event::AuthenticationFailed,
        FailureKind::InvalidData => Event::ValidationFailed,
        FailureKind::Storage => Event::StorageFailed,
        FailureKind::Unavailable => Event::Unavailable,
        FailureKind::Transport | FailureKind::Cancelled => return,
    };
    diagnostics::record(event);
}

/// Sender retention is not aged here: its row is also the sender's own copy, so expiry only stops
/// serving.
pub fn gc(now: u64) {
    let _ = store::gc_dead_partials_tx(
        &core().db.transfers().lock(),
        &core().transfers.receivers,
        now.saturating_sub(DEAD_PARTIAL_TTL_SECS),
    );
    sharing::gc(now);
}

/// A retried message's files must still be here, and are kept as long as newly sent ones. In a
/// locked chat they keep the time they had.
pub(crate) fn check_retry_media(conversation: &[u8; 16], dispatch: &[u8; 16]) -> anyhow::Result<()> {
    let ids = {
        let db = core().db.messages().lock();
        crate::chats::media::file_ids_tx(&db, conversation, dispatch)?
    };
    let private = crate::locked::is_private(conversation);
    for file in ids.as_slice() {
        let here = if private {
            let conn = core().db.messages().lock();
            crate::locked::files::retention_tx(&conn, conversation, file)?
                .is_some_and(|kept| kept.expires_at > now_secs() && ::store::files::present(&kept.path))
        } else {
            retain_for_forward(file)?
        };
        if !here {
            return Err(crate::platform::Refused("Choose this file again to send it.".into()).into());
        }
    }
    Ok(())
}

/// At startup: a staged chip that died with the process leaves retention that nothing names.
pub fn sweep_orphaned_retention(started: std::time::SystemTime) {
    let fids = store::retention_file_ids_tx(&core().db.transfers().lock());
    crate::chats::media::unlink_orphaned(core(), &core().db.messages().lock(), &fids);
    ::store::files::sweep_stages(started);
}

/// A whole file we hold, read from any place. Each part is given out only once it matches what the
/// sender named. A locked chat's can't be opened.
pub struct Reader { file: ::store::files::StorageFile, manifest: ::store::files::Manifest, held: Option<(usize, zeroize::Zeroizing<Vec<u8>>)> }

impl Reader {
    pub fn open(file_id: &[u8; 32]) -> anyhow::Result<Self> {
        let partial = store::partial_get(file_id).filter(|p| p.is_complete());
        let held = partial.and_then(|p| Some((p.path, p.manifest?))).or_else(|| store::retention_get(file_id).map(|r| (r.path, r.manifest)));
        let (path, manifest) = held.ok_or_else(|| anyhow::anyhow!("This file isn't on this device"))?;
        anyhow::ensure!(!crate::locked::files::is_private_path(&path)?, "Chat is locked");
        let manifest: ::store::files::Manifest = postcard::from_bytes(&manifest)?;
        anyhow::ensure!(manifest.file_id() == *file_id && (1..=::store::files::CHUNK_SIZE).contains(&(manifest.chunk_size as usize)), "This file is damaged");
        Ok(Self { file: ::store::files::StorageFile::open(&path, false)?, manifest, held: None })
    }

    pub fn size(&self) -> u64 {
        self.manifest.total_size
    }

    /// The bytes from there to the end of their part. None at the end of the file.
    pub fn at(&mut self, at: u64) -> anyhow::Result<&[u8]> {
        use std::io::{Read, Seek, SeekFrom};
        let chunk = self.manifest.chunk_size as u64;
        let (i, from) = ((at / chunk) as usize, (at % chunk) as usize);
        if at >= self.size() {
            return Ok(&[]);
        }
        if self.held.as_ref().is_none_or(|(held, _)| *held != i) {
            let hash = self.manifest.chunks.get(i).ok_or_else(|| anyhow::anyhow!("This file is damaged"))?;
            let start = i as u64 * chunk;
            let mut part = zeroize::Zeroizing::new(vec![0; (self.size() - start).min(chunk) as usize]);
            self.file.seek(SeekFrom::Start(start))?;
            self.file.read_exact(&mut part)?;
            anyhow::ensure!(blake3::hash(&part).as_bytes() == hash, "This file is damaged");
            self.held = Some((i, part));
        }
        Ok(self.held.as_ref().map_or(&[], |(_, part)| &part[from..]))
    }
}

/// Writes out a whole file we hold.
pub fn export(file_id: &[u8; 32], out: &mut impl std::io::Write) -> anyhow::Result<()> {
    let (mut file, mut at) = (Reader::open(file_id)?, 0);
    while at < file.size() {
        let part = file.at(at)?;
        out.write_all(part)?;
        at += part.len() as u64;
    }
    Ok(())
}

pub fn should_auto_download(ipk: &[u8; 32], size: u64) -> bool {
    crate::transfer::downloads::allowed(crate::transfer::downloads::ORIGIN_FILES, size, sharing::unmetered(core()))
        && crate::people::contact::Contact::is_paired(ipk)
}

pub(crate) fn origin_allowed(c: &Core, origin: u8, size: u64) -> bool {
    crate::transfer::downloads::allowed(origin, size, sharing::unmetered(c))
}

pub(crate) fn automatic_allowed(c: &Core, file_id: &[u8; 32]) -> bool {
    let Some(partial) = store::partial_get_tx(&c.db.transfers().lock(), file_id) else { return true };
    origin_allowed(c, partial.origin, partial.total)
}

/// It was asked for, and others may be before it.
pub fn is_wanted(file_id: &[u8; 32]) -> bool {
    core().transfers.downloading.lock().contains_key(file_id)
}

/// We paused it, or our own settings or network hold it back, not its sender.
pub fn is_paused(file_id: &[u8; 32]) -> bool {
    !automatic_allowed(core(), file_id)
}

/// Resumes auto-started partials after an unmetered network arrives or the policy is relaxed.
pub(crate) fn resume_automatic_downloads() {
    let files = store::incomplete_file_ids_tx(&core().db.transfers().lock());
    for file_id in files {
        // Apart, since the policy takes the messages lock, which comes before this one.
        let partial = store::partial_get_tx(&core().db.transfers().lock(), &file_id);
        let runnable = partial.is_some_and(|p| p.origin != crate::transfer::downloads::ORIGIN_MANUAL && origin_allowed(core(), p.origin, p.total));
        if !runnable { continue; }
        core().spawn(async move {
            if let Err(e) = download_with_policy(core(), file_id, DownloadTrigger::Reconnect).await {
                log::debug!("transfer: automatic resume {} failed: {e}", hex::encode(&file_id[..4]));
            }
        });
    }
}

pub async fn download_automatic(file_id: [u8; 32], saved: bool) -> anyhow::Result<()> {
    let origin = if saved { crate::transfer::downloads::ORIGIN_SAVED } else { crate::transfer::downloads::ORIGIN_FILES };
    download_with_policy(core(), file_id, DownloadTrigger::Automatic(origin)).await
}

/// Moves `path` into core's storage as the sender's copy, named by content so a resend replaces
/// it. The caller hands over a private copy, never the user's original. `hold` gets the file id
/// before the copy is retained, for its owner to name it.
pub fn prepare_send(
    path: &str, ttl_secs: u64, hold: impl FnOnce([u8; 32]),
) -> anyhow::Result<([u8; 32], u64)> {
    let size = std::fs::metadata(path)?.len();
    let (kept,m) = ::store::files::stage_reader(&mut std::fs::File::open(path)?,size)?;
    let file_id = m.file_id();
    hold(file_id);
    let expires = now_secs() + ttl_secs;
    let manifest = postcard::to_allocvec(&m)?;
    let db = core().db.transfers().lock();
    if let Some(old) = store::retention_get_tx(&db,&file_id).filter(|old| ::store::files::present(&old.path)) {
        // An already retained file can be shared by other messages. Leave it immutable.
        ::store::files::remove_temporary(&kept);
        store::retention_put_tx(&db,&file_id,&old.path,size,m.chunk_size,&manifest,old.expires_at.max(expires))?;
    } else {
        store::retention_put_tx(&db,&file_id,&kept,size,m.chunk_size,&manifest,expires)?;
    }
    // The caller handed over a disposable copy, never the source document.
    if !path.starts_with("/proc/self/fd/") && !path.starts_with("/dev/fd/") { let _=std::fs::remove_file(path); }
    Ok((file_id, size))
}

/// Keeps a file we sent or received servable for the chosen window so a forward can offer it
/// again. False when we hold no complete copy.
pub fn retain_for_forward(file_id: &[u8; 32]) -> anyhow::Result<bool> {
    let expires = now_secs() + crate::chats::retention::secs();
    let db = core().db.transfers().lock();
    if let Some(old) = store::retention_get_tx(&db, file_id)
        && ::store::files::present(&old.path)
    {
        store::retention_put_tx(&db, file_id, &old.path, old.size, old.chunk_size, &old.manifest, old.expires_at.max(expires))?;
        return Ok(true);
    }
    let Some(p) = store::partial_get_tx(&db, file_id).filter(|p| p.is_complete()) else { return Ok(false) };
    let Some(manifest) = p.manifest else { return Ok(false) };
    store::retention_put_tx(&db, file_id, &p.path, p.total, p.chunk_size, &manifest, expires)?;
    Ok(true)
}

/// Every stream starts with the mutual [`auth`] handshake; one that fails is dropped before any
/// pull is read.
pub async fn serve_link(link: crate::net::p2p::PeerLink) {
    let local = match auth::local_auth() {
        Ok(a) => a,
        Err(e) => {
            log::warn!("transfer: cannot serve without local auth: {e}");
            return;
        },
    };
    serve_streams(core(), link, local).await
}

pub async fn download(file_id: [u8; 32]) -> anyhow::Result<()> {
    download_with_policy(core(), file_id, DownloadTrigger::Requested).await
}

/// `peer` became reachable; without this, held pulls wait for our own next reconnect.
pub fn peer_presence(peer: [u8; 32], online: bool) {
    let changed = if online {
        core().transfers.online.lock().insert(peer)
    } else {
        core().transfers.online.lock().remove(&peer);
        false
    };
    if !changed { return; }
    stream::resume_for(&peer);
    let files = store::incomplete_file_ids_for_tx(&core().db.transfers().lock(), &peer);
    for file_id in files.into_iter().filter(|file_id| automatic_allowed(core(), file_id)) {
        core().spawn(async move {
            let trigger = DownloadTrigger::PeerOnline;
            if let Err(e) = download_with_policy(core(), file_id, trigger).await {
                log::warn!("transfer: resume {} failed: {e}", hex::encode(&file_id[..4]));
            }
        });
    }
}

pub fn on_link_ready(peer: [u8; 32]) {
    stream::resume_for(&peer);
    // A claimed wake permits one early resume. Links alone never replenish retry budgets,
    // otherwise two failed downloads could keep restarting one another.
    let files = store::ready_file_ids_for_tx(&core().db.transfers().lock(), &peer);
    for file_id in files.into_iter().filter(|file_id| automatic_allowed(core(), file_id)) {
        core().spawn(async move {
            let trigger = DownloadTrigger::WakeResponse;
            if let Err(e) = download_with_policy(core(), file_id, trigger).await {
                log::debug!("transfer: ready-link resume failed: {e}");
            }
        });
    }
}

/// A reverse wake: the peer gave up dialing us, so we open the link and their side pulls once it
/// forms.
pub fn on_file_want(peer: [u8; 32], file_id: [u8; 32]) {
    let Some(me) = crate::account::identity::Identity::local_ipk() else { return };
    if !offered_to(core(), &file_id, &peer, &me) && !stream::offered_key(core(), &file_id, &peer, &me) {
        return;
    }
    log::info!(
        "transfer: {} asks for {}",
        hex::encode(&peer[..4]),
        hex::encode(&file_id[..4]),
    );
    core().spawn(async move {
        if let Err(e) = crate::net::p2p::link(peer).await {
            log::info!("transfer: dial back to {} failed: {e}", hex::encode(&peer[..4]));
        }
    });
}

/// On reconnect and app open. FAILED is excluded, so a real error never auto-loops.
pub async fn resume_incomplete_downloads() {
    stream::resume().await;
    let files = store::incomplete_file_ids_tx(&core().db.transfers().lock());
    for file_id in files {
        core().spawn(async move {
            let trigger = DownloadTrigger::Reconnect;
            if let Err(e) = download_with_policy(core(), file_id, trigger).await {
                log::warn!("transfer: resume {} failed: {e}", hex::encode(&file_id[..4]));
            }
        });
    }
}

/// A network change makes the old path's cooldown obsolete, so incomplete work gets a new bounded
/// episode. LinkReady never calls this, so it cannot replenish retry budgets.
pub(crate) async fn on_network_changed() {
    let files = store::incomplete_file_ids_tx(&core().db.transfers().lock());
    for file_id in files.into_iter().filter(|file_id| automatic_allowed(core(), file_id)) {
        core().spawn(async move {
            let trigger = DownloadTrigger::NetworkChange;
            if let Err(e) = download_with_policy(core(), file_id, trigger).await {
                log::debug!("transfer: network-change resume failed: {e}");
            }
        });
    }
}
