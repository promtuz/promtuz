use std::time::Duration;

use common::utils::now_secs;
use tokio::time::timeout;

use super::CHUNK_DEADLINE;
use super::CONTROL_TIMEOUT;
use super::Failure;
use super::FailureKind;
use super::TransferSend;
use super::auth;
use super::bounded;
use super::expect_fin;
use super::ranges;
use super::remote_failure;
use super::report_failure;
use super::sharing;
use super::store;
use super::v2;
use super::wire;
use crate::net::p2p::diagnostics;
use crate::net::p2p::diagnostics::Event;
use crate::state::Core;

const WAKE_BACKOFF_SECS: u64 = 60;
pub(super) const RETRY_DELAYS: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(3)];
const RETRY_COOLDOWN_SECS: u64 = 60;

fn protocol_failure(message: &'static str) -> Failure {
    Failure::new(FailureKind::InvalidData, wire::InvalidFrame(message.into()))
}

#[derive(Default)]
pub(super) struct ActiveDownload {
    pending: Option<DownloadTrigger>,
    changed: tokio_util::sync::CancellationToken,
}

pub(super) struct PullGuard {
    pub(super) core: &'static Core,
    pub(super) file: [u8; 32],
    pub(super) registered: bool,
}
impl Drop for PullGuard {
    fn drop(&mut self) {
        if self.registered { self.core.transfers.downloading.lock().remove(&self.file); }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DownloadTrigger {
    Requested,
    Automatic(u8),
    Reconnect,
    NetworkChange,
    PeerOnline,
    WakeResponse,
}

pub(super) async fn download_with_policy(
    c: &'static Core, file_id: [u8; 32], trigger: DownloadTrigger,
) -> anyhow::Result<()> {
    schedule_download(c, file_id, trigger, |trigger| download_episode(c, file_id, trigger)).await
}

/// Stops it until it is asked for again, and keeps the parts that are here.
pub fn pause(file_id: [u8; 32]) -> anyhow::Result<()> {
    let c = crate::state::core();
    c.spawn(pause_in(c, file_id)?);
    Ok(())
}

pub(super) fn pause_in(
    c: &'static Core, file_id: [u8; 32],
) -> anyhow::Result<impl std::future::Future<Output = ()>> {
    store::set_origin_tx(&c.db.transfers().lock(), &file_id, crate::transfer::downloads::ORIGIN_PAUSED)?;
    if let Some(job) = c.transfers.downloading.lock().get_mut(&file_id) { job.pending = None; }
    // The next episode finds that it may not run, and leaves the file held.
    Ok(async move {
        if let Err(e) = download_with_policy(c, file_id, DownloadTrigger::NetworkChange).await {
            log::warn!("transfer: pause failed: {e}");
        }
    })
}

async fn schedule_download<F, Fut>(
    c: &'static Core, file_id: [u8; 32], trigger: DownloadTrigger, mut episode: F,
) -> anyhow::Result<()>
where
    F: FnMut(DownloadTrigger) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<()>>,
{
    let mut changed = {
        let mut active = c.transfers.downloading.lock();
        if let Some(job) = active.get_mut(&file_id) {
            let requested = job.pending == Some(DownloadTrigger::Requested);
            match trigger {
                // One that runs by itself no longer pauses, and one that just did goes on.
                DownloadTrigger::Requested => {
                    store::set_origin_tx(&c.db.transfers().lock(), &file_id, crate::transfer::downloads::ORIGIN_MANUAL)?;
                    job.pending = Some(trigger);
                },
                DownloadTrigger::NetworkChange => {
                    job.pending = Some(trigger);
                    job.changed.cancel();
                },
                DownloadTrigger::PeerOnline => {
                    if job.pending != Some(DownloadTrigger::NetworkChange) {
                        job.pending = Some(trigger);
                    }
                    if store::partial_get_tx(&c.db.transfers().lock(), &file_id)
                        .is_some_and(|p| matches!(p.state, store::CONNECTING | store::HELD)) {
                        job.changed.cancel();
                    }
                },
                DownloadTrigger::WakeResponse if job.pending.is_none() => job.pending = Some(trigger),
                _ => {},
            }
            // Only a request goes past the policy and a failure, so nothing takes its place.
            if requested {
                job.pending = Some(DownloadTrigger::Requested);
            }
            return Ok(());
        }
        let job = ActiveDownload::default();
        let changed = job.changed.clone();
        active.insert(file_id, job);
        changed
    };
    let mut guard = PullGuard { core: c, file: file_id, registered: true };
    let mut trigger = trigger;
    loop {
        let result = tokio::select! {
            biased;
            _ = changed.cancelled() => Ok(()),
            result = episode(trigger) => result,
        };
        let mut active = c.transfers.downloading.lock();
        let job = active.get_mut(&file_id).expect("registered download");
        match job.pending.take() {
            Some(next) => {
                trigger = next;
                job.changed = tokio_util::sync::CancellationToken::new();
                changed = job.changed.clone();
            },
            None => {
                active.remove(&file_id);
                guard.registered = false;
                return result;
            },
        }
    }
}

async fn download_episode(
    c: &'static Core, file_id: [u8; 32], trigger: DownloadTrigger,
) -> anyhow::Result<()> {
    if trigger == DownloadTrigger::Requested {
        store::set_origin_tx(&c.db.transfers().lock(), &file_id, crate::transfer::downloads::ORIGIN_MANUAL)?;
    }
    // Recheck after owning the writer slot, since another worker may have just finished. Only a
    // requested download retries a FAILED file.
    let current = store::partial_get_tx(&c.db.transfers().lock(), &file_id);
    if let Some(partial)=current.as_ref().filter(|p|p.is_complete()) {
        if !crate::state::owns_stores(c.db) || !crate::locked::files::is_private_path(&partial.path)? {
            return Ok(())
        }
        // Only the owning unlocked chat may reuse a private partial. An ordinary duplicate
        // downloads its own copy instead of gaining a private-file capability.
        let conn=c.db.messages().lock();
        let ordinary:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM message_media WHERE file_id=?1) OR EXISTS(SELECT 1 FROM message_media_renditions WHERE file_id=?1)",[file_id],|r|r.get(0))?;
        drop(conn);
        if !ordinary && crate::locked::files::available_retention(&file_id)?.is_some() { return Ok(()) }
    }
    if let Some(partial) = current.as_ref()
        && !super::origin_allowed(c, partial.origin, partial.total)
    {
        // The app may have ended in the middle of it. Only a held file offers a tap.
        if matches!(partial.state, store::ACTIVE | store::CONNECTING) {
            let lease = store::receiver_lease(c, file_id);
            set_state(c, &file_id, partial.source_ipk, store::HELD, &lease)?;
        }
        return Ok(());
    }
    if matches!(trigger, DownloadTrigger::Reconnect | DownloadTrigger::NetworkChange | DownloadTrigger::PeerOnline) {
        if current.as_ref().is_none_or(|p| p.state == store::FAILED) {
            return Ok(());
        }
        if trigger == DownloadTrigger::Reconnect
            && store::retry_after_tx(&c.db.transfers().lock(), &file_id) > now_secs()
        {
            return Ok(());
        }
    }
    if trigger == DownloadTrigger::WakeResponse
        && !store::claim_ready_retry_tx(&c.db.transfers().lock(), &file_id)?
    {
        return Ok(());
    }
    // Register before looking up the message: deletion before registration is
    // caught by the lookup, deletion after it cancels this generation.
    let lease = store::receiver_lease(c, file_id);
    let _slot = tokio::select! {
        slot = c.transfers.pulling.acquire() => slot?,
        _ = lease.cancel.cancelled() => return Ok(()),
    };
    let offer = crate::chats::media::attachment_offer_tx(&c.db.messages().lock(), &file_id)?;
    let Some((peer, offered_size)) = offer else {
        if lease.cancel.is_cancelled() {
            return Ok(());
        }
        // No incoming provider does not imply no holder: an outgoing message
        // or staged composer may still own this content-addressed file.
        let partial = store::partial_get_tx(&c.db.transfers().lock(), &file_id);
        if let Some(p) = partial {
            set_state(c, &file_id, p.source_ipk, store::FAILED, &lease)?;
        }
        crate::chats::media::unlink_orphaned(c, &c.db.messages().lock(), [file_id]);
        anyhow::bail!("no incoming offer for that file_id");
    };
    let origin = match trigger {
        DownloadTrigger::Automatic(kind) if current.is_none() => kind,
        _ => current.as_ref().map_or(crate::transfer::downloads::ORIGIN_MANUAL, |p| p.origin),
    };
    if origin != crate::transfer::downloads::ORIGIN_MANUAL && !super::origin_allowed(c, origin, offered_size) {
        return Ok(());
    }
    if let DownloadTrigger::Automatic(kind) = trigger
        && current.is_none()
    {
        let placeholder = store::Partial {
            file_id,
            source_ipk: peer,
            total: offered_size,
            chunk_size: 0,
            manifest: None,
            have: 0,
            state: store::HELD,
            path: store::partial_path(c.db, &file_id),
            updated_at: now_secs(),
            origin: kind,
        };
        store::partial_put_live_tx(&c.db.transfers().lock(), &placeholder, &lease)?;
    }
    let local = match auth::local_auth() {
        Ok(local) => local,
        Err(e) => {
            set_state(c, &file_id, peer, store::FAILED, &lease)?;
            report_failure(FailureKind::Authentication);
            return Err(e);
        },
    };
    let helpers = sharing::candidates(c, &file_id, &peer, &local.ipk)?;
    let original = drive_download_inner(c, Offer { file_id, peer, size: offered_size }, &local, &lease,
        &RETRY_DELAYS, !helpers.is_empty(),
        || async { crate::net::p2p::link(peer).await.map_err(Failure::wire) }).await;
    let original = match original {
        Err(e) if unavailable(&e) => other_devices(c, file_id, peer, offered_size, &local, &lease).await.unwrap_or(Err(e)),
        other => other,
    };
    let needs_help = matches!(original, Ok(true)) || original.as_ref().is_err_and(unavailable);
    let wake_original = matches!(original, Ok(true));
    let helped = if needs_help {
        try_helpers(c, file_id, offered_size, &local, &lease, helpers.clone(), |peer| async move {
            bounded(Duration::from_secs(30), crate::net::p2p::link(peer)).await
        }).await?
    } else { false };
    let helpers_remain = helpers.iter().any(|(provider, grant)|
        sharing::permitted(c, grant, &file_id, &local.ipk, provider).is_some());
    let held = if helped { false } else if needs_help && helpers_remain {
        // Helpers with live grants may come back online, so this is HELD, not FAILED.
        set_state(c, &file_id, peer, store::HELD, &lease)?;
        let until = now_secs() + RETRY_COOLDOWN_SECS;
        store::defer_retry_tx(&c.db.transfers().lock(), &file_id, until)?;
        true
    } else {
        if needs_help {
            set_state(c, &file_id, peer, if original.is_ok() { store::HELD } else { store::FAILED }, &lease)?;
        }
        original?
    };
    // Release the file before FileWant. A fast dial-back is queued by the scheduler until
    // this episode exits, so its ready event cannot lose to the single-writer guard.
    drop(_slot);
    drop(lease);
    if held
        && wake_original
        && trigger != DownloadTrigger::WakeResponse
        && store::claim_wake_tx(
            &mut c.db.transfers().lock(),
            &file_id,
            now_secs(),
            WAKE_BACKOFF_SECS,
        )?
    {
        let paired = crate::people::contact::Contact::is_paired_tx(&c.db.contacts().lock(), &peer);
        let me = crate::account::identity::Identity::local_ipk_tx(&c.db.identity().lock());
        let conversation = me.and_then(|me| {
            let db = c.db.messages().lock();
            crate::chats::conversation::Conversation::for_peer_transport_tx(&db, &me, &peer, paired)
        });
        if let Some(conversation) = conversation {
            let _ = timeout(
                CONTROL_TIMEOUT,
                crate::messaging::send_control_wake_to(
                    conversation,
                    common::proto::mls_wire::AppPayload::FileWant { file_id },
                    peer,
                ),
            )
            .await;
        }
    }
    Ok(())
}

fn unavailable(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Failure>().is_some_and(|e| e.kind == FailureKind::Unavailable)
}

/// The sender may have posted from a device that isn't the one we reached; ask the others once.
/// `None` when none of them had it or answered, so the original outcome stands.
async fn other_devices(
    c: &'static Core, file_id: [u8; 32], peer: [u8; 32], size: u64, local: &wire::Auth, lease: &store::ReceiverLease,
) -> Option<anyhow::Result<bool>> {
    let me = crate::net::p2p::me().ok()?;
    for d in crate::devices::devices_of(peer).await {
        if (peer, d) == me {
            continue;
        }
        let r = drive_download_inner(c, Offer { file_id, peer, size }, local, lease, &[], true,
            || async move { bounded(Duration::from_secs(30), crate::net::p2p::link_to((peer, d))).await }).await;
        if matches!(r, Ok(false)) || r.as_ref().is_err_and(|e| !unavailable(e)) {
            return Some(r);
        }
    }
    None
}

pub(super) struct Offer {
    pub file_id: [u8; 32],
    pub peer: [u8; 32],
    pub size: u64,
}

pub(super) async fn drive_download_inner<F, Fut>(
    c: &'static Core, offer: Offer, local: &wire::Auth,
    lease: &store::ReceiverLease, retry_delays: &[Duration], may_help: bool, mut connect: F,
) -> anyhow::Result<bool>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<crate::net::p2p::PeerLink, Failure>>,
{
    let Offer { file_id, peer, size: offered_size } = offer;
    for attempt in 0..=retry_delays.len() {
        if lease.cancel.is_cancelled() {
            return Ok(false);
        }
        if !super::automatic_allowed(c, &file_id) {
            set_state(c, &file_id, peer, store::HELD, lease)?;
            return Ok(false);
        }
        let consent = crate::people::consent::may_connect_in(c.db, &peer);
        if consent == crate::net::p2p::Decision::No {
            set_state(c, &file_id, peer, store::FAILED, lease)?;
            report_failure(FailureKind::Unavailable);
            anyhow::bail!("attachment sender is no longer permitted");
        }
        set_state(c, &file_id, peer, store::CONNECTING, lease)?;
        let attempt_result = tokio::select! {
            _ = lease.cancel.cancelled() => return Ok(false),
            result = async {
                let link = connect().await?;
                let result = pull_live(c, &link, file_id, offered_size, local, lease).await;
                if result.as_ref().is_err_and(|e|
                    matches!(e.kind, FailureKind::Transport | FailureKind::Authentication)
                        && e.source.downcast_ref::<v2::ErrorCode>() != Some(&v2::ErrorCode::Busy)
                ) {
                    // Close only this connection, as another worker may have a newer one. Busy is
                    // an explicit answer, not a broken connection.
                    link.conn.close(0u32.into(), b"transfer link invalidated");
                }
                result
            } => result,
        };
        match attempt_result {
            Ok(()) => {
                diagnostics::record(Event::TransferComplete);
                return Ok(false);
            },
            Err(e) if e.kind == FailureKind::Cancelled => return Ok(false),
            Err(e) if e.kind != FailureKind::Transport => {
                if !(may_help && e.kind == FailureKind::Unavailable) {
                    report_failure(e.kind);
                    set_state(c, &file_id, peer, store::FAILED, lease)?;
                }
                return Err(e.into());
            },
            Err(e) => {
                log::info!("transfer: transient failure, attempt {}: {e}", attempt + 1);
                set_state(c, &file_id, peer, store::HELD, lease)?;
                if let Some(delay) = retry_delays.get(attempt) {
                    diagnostics::record(Event::TransportRetry);
                    tokio::select! {
                        _ = lease.cancel.cancelled() => return Ok(false),
                        _ = tokio::time::sleep(*delay) => {},
                    }
                } else {
                    diagnostics::record(Event::RetryExhausted);
                    let until = now_secs() + RETRY_COOLDOWN_SECS;
                    store::defer_retry_tx(&c.db.transfers().lock(), &file_id, until)?;
                }
            },
        }
    }
    Ok(true)
}

/// A provider's error skips that provider and keeps verified chunks; a local disk error or a
/// cancellation stops the receiver.
pub(super) async fn try_helpers<F, Fut>(
    c: &'static Core, file: [u8; 32], size: u64, local: &wire::Auth, lease: &store::ReceiverLease,
    candidates: Vec<([u8; 32], [u8; 32])>, mut connect: F,
) -> anyhow::Result<bool>
where
    F: FnMut([u8; 32]) -> Fut,
    Fut: std::future::Future<Output = Result<crate::net::p2p::PeerLink, Failure>>,
{
    for (peer, grant) in candidates.into_iter().take(sharing::MAX_PROVIDERS) {
        if lease.cancel.is_cancelled() { return Ok(true); }
        if sharing::permitted(c, &grant, &file, &local.ipk, &peer).is_none() { continue; }
        set_state(c, &file, peer, store::CONNECTING, lease)?;
        let result = tokio::select! {
            biased;
            _ = lease.cancel.cancelled() => return Ok(true),
            result = async {
                let link = connect(peer).await?;
                let result = pull_v2_from(c, &link, file, size, local, lease, Some(grant)).await;
                if result.as_ref().is_err_and(|e| matches!(e.kind, FailureKind::Authentication | FailureKind::InvalidData)
                    && e.source.downcast_ref::<v2::ErrorCode>() != Some(&v2::ErrorCode::Unsupported)) {
                    link.conn.close(0u32.into(), b"invalid attachment provider");
                }
                result
            } => result,
        };
        match result {
            Ok(()) => { diagnostics::record(Event::TransferComplete); return Ok(true); },
            Err(e) if e.kind == FailureKind::Cancelled => return Ok(true),
            Err(e) if e.kind == FailureKind::Storage && !e.source.is::<v2::ErrorCode>() => {
                set_state(c, &file, peer, store::FAILED, lease)?;
                report_failure(e.kind);
                return Err(e.into());
            },
            Err(e) => log::debug!("transfer: helper unavailable: {e}"),
        }
    }
    Ok(false)
}

/// Update progress without replacing independently persisted wake/retry history.
pub(super) fn set_state(
    c: &Core, file_id: &[u8; 32], peer: [u8; 32], state: u8, lease: &store::ReceiverLease,
) -> anyhow::Result<()> {
    let current = store::partial_get_tx(&c.db.transfers().lock(), file_id);
    let origin = current.as_ref().map_or(crate::transfer::downloads::ORIGIN_MANUAL, |p| p.origin);
    let mut p = current.unwrap_or(store::Partial {
        file_id: *file_id,
        source_ipk: peer,
        total: 0,
        chunk_size: 0,
        manifest: None,
        have: 0,
        state,
        path: store::partial_path(c.db, file_id),
        updated_at: 0,
        origin,
    });
    p.state = state;
    p.source_ipk = peer;
    p.updated_at = now_secs();
    store::partial_put_live_tx(&c.db.transfers().lock(), &p, lease)
}

pub(super) async fn pull_live(
    c: &'static Core, link: &crate::net::p2p::PeerLink, file_id: [u8; 32], offered_size: u64,
    local: &wire::Auth, lease: &store::ReceiverLease,
) -> Result<(), Failure> {
    tokio::select! {
        biased;
        _ = lease.cancel.cancelled() => Err(Failure::new(FailureKind::Cancelled, store::Cancelled)),
        result = pull_v2_from(c, link, file_id, offered_size, local, lease, None) => result,
    }
}

fn coordinator_failure(error: anyhow::Error) -> Failure {
    if error.is::<wire::InvalidFrame>() { Failure::wire(error) } else { Failure::storage(error) }
}

pub(super) async fn open_v2_request(
    link: &crate::net::p2p::PeerLink, local: &wire::Auth,
) -> Result<(TransferSend, quinn::RecvStream, v2::Limits), Failure> {
    // Match the peer's serving bound across files, not just within one download. Queueing
    // locally does not consume a remote stream or its handshake deadline.
    let slot = link.requests.clone().acquire_owned().await.map_err(Failure::storage)?;
    let (s, mut r) = bounded(CONTROL_TIMEOUT, async { Ok(link.conn.open_bi().await?) }).await?;
    let mut s = TransferSend::new(s);
    s._request = Some(slot);
    bounded(CONTROL_TIMEOUT, auth::exchange_on(link, &mut s, &mut r, local)).await?;
    let limits = bounded(CONTROL_TIMEOUT, v2::exchange_hello(&mut s, &mut r)).await?;
    Ok((s, r, limits))
}

async fn pull_v2_from(
    c: &'static Core, link: &crate::net::p2p::PeerLink, file_id: [u8; 32], offered_size: u64,
    local: &wire::Auth, lease: &store::ReceiverLease, grant: Option<[u8; 32]>,
) -> Result<(), Failure> {
    if !super::automatic_allowed(c, &file_id) {
        set_state(c, &file_id, link.ipk, store::HELD, lease).map_err(coordinator_failure)?;
        return Err(Failure::new(FailureKind::Cancelled, anyhow::anyhow!("automatic download paused")));
    }
    let (mut s, mut r, limits) = open_v2_request(link, local).await?;
    if grant.is_some() && !limits.sharing { return Err(remote_failure(v2::ErrorCode::Unsupported)); }
    let describe = match grant {
        Some(grant) => v2::Frame::DescribeShared { file_id, grant },
        None => v2::Frame::Describe { file_id },
    };
    bounded(CONTROL_TIMEOUT, v2::write_frame(&mut s, &describe)).await?;
    s.finish().map_err(|e| Failure::wire(e.into()))?;
    let manifest = match bounded(
        CONTROL_TIMEOUT,
        v2::read_frame_for(&mut r, v2::ReadPhase::Manifest),
    )
    .await?
    {
        v2::Frame::Manifest(manifest) => manifest,
        v2::Frame::Error(code) => return Err(remote_failure(code)),
        _ => return Err(protocol_failure("expected attachment manifest")),
    };
    if manifest.file_id() != file_id || manifest.total_size != offered_size {
        return Err(protocol_failure("manifest does not match the attachment offer"));
    }
    match bounded(CONTROL_TIMEOUT, v2::read_frame_for(&mut r, v2::ReadPhase::Complete)).await? {
        v2::Frame::Complete { chunks_sent: 0 } => {},
        v2::Frame::Error(code) => return Err(remote_failure(code)),
        _ => return Err(protocol_failure("invalid manifest completion")),
    }
    expect_fin(&mut r).await?;
    drop(s);
    let mut receiver =
        ranges::Receiver::open_async(c, file_id, link.ipk, manifest.clone(), offered_size, lease)
            .await
            .map_err(coordinator_failure)?;
    let activity = c.transfers.activity.start(file_id, link.ipk, false, &manifest, Some(receiver.verified()));
    // Bounded streams share one writer. Refill each freed slot immediately rather than
    // waiting for the slowest range; assignments skip every already-verified chunk.
    let missing = receiver.missing(manifest.chunks.len(), manifest.chunks.len() as u32);
    let mut indices = missing.into_iter().flat_map(|range| range.start..range.end).peekable();
    let (tx, mut rx) = tokio::sync::mpsc::channel(4);
    let mut workers = tokio::task::JoinSet::new();
    let parallelism = if grant.is_some() { super::HELPING_STREAMS } else { crate::net::p2p::protocol::STREAMS_PER_LINK };
    let mut policy_tick = tokio::time::interval(std::time::Duration::from_secs(1));
    while indices.peek().is_some() || !workers.is_empty() || !rx.is_empty() {
        while workers.len() < parallelism && indices.peek().is_some() {
            let mut requested: Vec<ranges::ChunkRange> = Vec::new();
            for _ in 0..limits.max_chunks.min(16) {
                let Some(&index) = indices.peek() else { break };
                if requested.len() == limits.max_ranges as usize
                    && requested.last().is_some_and(|range| range.end != index) { break; }
                indices.next();
                match requested.last_mut() {
                    Some(range) if range.end == index => range.end += 1,
                    _ => requested.push(ranges::ChunkRange { start: index, end: index + 1 }),
                }
            }
            v2::validate_ranges(&requested, &manifest, limits).map_err(Failure::wire)?;
            let (link, local, tx) = (link.clone(), local.clone(), tx.clone());
            workers.spawn(c.tasks.track_future(async move {
                pull_ranges(c, &link, file_id, &local, requested, grant, tx).await
            }));
        }
        tokio::select! {
            biased;
            _ = policy_tick.tick() => {
                if !super::automatic_allowed(c, &file_id) {
                    set_state(c, &file_id, link.ipk, store::HELD, lease).map_err(coordinator_failure)?;
                    return Err(Failure::new(FailureKind::Cancelled, anyhow::anyhow!("automatic download paused")));
                }
            },
            Some((index, bytes)) = rx.recv() => {
                receiver.commit(index, &bytes, lease).map_err(coordinator_failure)?;
                activity.record(index, bytes.len()).map_err(Failure::storage)?;
            },
            result = workers.join_next(), if !workers.is_empty() => {
                result.expect("range worker").map_err(Failure::storage)??;
            },
        }
    }
    if grant.as_ref().is_some_and(|id| sharing::permitted(c, id, &file_id, &local.ipk, &link.ipk).is_none()) {
        return Err(remote_failure(v2::ErrorCode::Unavailable));
    }
    receiver.finish(lease).map_err(coordinator_failure)?;
    store::defer_retry_tx(&c.db.transfers().lock(), &file_id, 0).map_err(Failure::storage)?;
    Ok(())
}

async fn pull_ranges(
    c: &Core, link: &crate::net::p2p::PeerLink, file_id: [u8; 32], local: &wire::Auth,
    requested: Vec<ranges::ChunkRange>, grant: Option<[u8; 32]>,
    tx: tokio::sync::mpsc::Sender<(u32, Vec<u8>)>,
) -> Result<(), Failure> {
    let (mut s, mut r, limits) = open_v2_request(link, local).await?;
    let permitted = || grant.as_ref().is_none_or(|id| limits.sharing
        && sharing::permitted(c, id, &file_id, &local.ipk, &link.ipk).is_some());
    if !permitted() { return Err(remote_failure(v2::ErrorCode::Unavailable)); }
    let pending: Vec<u32> = requested.iter().flat_map(|range| range.start..range.end).collect();
    let expected = pending.len() as u32;
    if requested.len() > limits.max_ranges as usize || expected > u32::from(limits.max_chunks) {
        return Err(protocol_failure("inconsistent attachment range limits"));
    }
    let request = match grant {
        Some(grant) => v2::Frame::PullShared { file_id, grant, ranges: requested },
        None => v2::Frame::Pull { file_id, ranges: requested },
    };
    bounded(CONTROL_TIMEOUT, v2::write_frame(&mut s, &request)).await?;
    s.finish().map_err(|e| Failure::wire(e.into()))?;
    for expected_index in pending {
        match bounded(CHUNK_DEADLINE, v2::read_frame_for(&mut r, v2::ReadPhase::Chunk)).await? {
            v2::Frame::Chunk { index, bytes } if index == expected_index => {
                if !permitted() { return Err(remote_failure(v2::ErrorCode::Unavailable)); }
                tx.send((index, bytes)).await.map_err(|_| Failure::new(FailureKind::Cancelled, store::Cancelled))?;
            },
            v2::Frame::Error(code) => return Err(remote_failure(code)),
            _ => return Err(protocol_failure("unexpected, duplicate or missing attachment chunk")),
        }
    }
    match bounded(CONTROL_TIMEOUT, v2::read_frame_for(&mut r, v2::ReadPhase::Complete)).await? {
        v2::Frame::Complete { chunks_sent } if chunks_sent == expected => {},
        v2::Frame::Error(code) => return Err(remote_failure(code)),
        _ => return Err(protocol_failure("invalid range completion")),
    }
    expect_fin(&mut r).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn route_change_interrupts_the_old_path_and_coalesces_into_one_new_episode() {
        let device = crate::test_support::transfer::device();
        let c = device.core;
        let file = [21; 32];
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let task = tokio::spawn(schedule_download(c, file, DownloadTrigger::Requested, move |trigger| {
            tx.send(trigger).unwrap();
            async move {
                if trigger == DownloadTrigger::Requested { std::future::pending::<()>().await; }
                Ok(())
            }
        }));
        assert!(rx.recv().await == Some(DownloadTrigger::Requested));
        for trigger in [DownloadTrigger::PeerOnline, DownloadTrigger::NetworkChange,
            DownloadTrigger::WakeResponse, DownloadTrigger::NetworkChange] {
            download_with_policy(c, file, trigger).await.unwrap();
        }
        task.await.unwrap().unwrap();
        assert!(rx.recv().await == Some(DownloadTrigger::NetworkChange));
        assert!(rx.recv().await.is_none());
        assert!(c.transfers.downloading.lock().is_empty());
    }

    #[tokio::test]
    async fn a_paused_download_stops_at_once_and_only_goes_on_when_asked() {
        let scope = crate::test_support::ScopedCore::new();
        let c = scope.core;
        let (file, peer) = ([23; 32], [24; 32]);
        let lease = store::receiver_lease(c, file);
        set_state(c, &file, peer, store::ACTIVE, &lease).unwrap();
        drop(lease);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let task = tokio::spawn(schedule_download(c, file, DownloadTrigger::Reconnect, move |trigger| {
            tx.send(trigger).unwrap();
            async move {
                if trigger == DownloadTrigger::Reconnect { std::future::pending::<()>().await; }
                download_episode(c, file, trigger).await
            }
        }));
        assert!(rx.recv().await == Some(DownloadTrigger::Reconnect));
        download_with_policy(c, file, DownloadTrigger::Requested).await.unwrap();
        pause_in(c, file).unwrap().await;
        task.await.unwrap().unwrap();
        let is = || store::partial_get_tx(&c.db.transfers().lock(), &file).map(|p| (p.state, p.origin)).unwrap();
        let paused = (store::HELD, crate::transfer::downloads::ORIGIN_PAUSED);
        assert!(is() == paused);
        for trigger in [DownloadTrigger::PeerOnline, DownloadTrigger::NetworkChange, DownloadTrigger::Reconnect,
            DownloadTrigger::Automatic(crate::transfer::downloads::ORIGIN_FILES)] {
            download_with_policy(c, file, trigger).await.unwrap();
            assert!(is() == paused);
        }
        assert!(download_with_policy(c, file, DownloadTrigger::Requested).await.is_err(), "it goes on, and nobody offers it here");
    }

    #[tokio::test]
    async fn a_ready_signal_at_episode_exit_is_not_lost_or_allowed_to_interrupt_healthy_work() {
        let device = crate::test_support::transfer::device();
        let c = device.core;
        let file = [22; 32];
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let gate = std::sync::Arc::new(tokio::sync::Notify::new());
        let wait = gate.clone();
        let task = tokio::spawn(schedule_download(c, file, DownloadTrigger::Requested, move |trigger| {
            tx.send(trigger).unwrap();
            let gate = wait.clone();
            async move {
                if trigger == DownloadTrigger::Requested { gate.notified().await; }
                Ok(())
            }
        }));
        assert!(rx.recv().await == Some(DownloadTrigger::Requested));
        download_with_policy(c, file, DownloadTrigger::WakeResponse).await.unwrap();
        download_with_policy(c, file, DownloadTrigger::PeerOnline).await.unwrap();
        tokio::task::yield_now().await;
        assert!(rx.try_recv().is_err(), "presence must not restart a healthy stream");
        gate.notify_one();
        task.await.unwrap().unwrap();
        assert!(rx.recv().await == Some(DownloadTrigger::PeerOnline));
        assert!(rx.recv().await.is_none());
        assert!(c.transfers.downloading.lock().is_empty());
    }

    #[tokio::test]
    async fn a_returning_sender_interrupts_retry_backoff_without_spending_a_wake() {
        let device = crate::test_support::transfer::device();
        let c = device.core;
        let file = [23; 32];
        let lease = store::receiver_lease(c, file);
        set_state(c, &file, [24; 32], store::HELD, &lease).unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let task = tokio::spawn(schedule_download(c, file, DownloadTrigger::Reconnect, move |trigger| {
            tx.send(trigger).unwrap();
            async move {
                if trigger == DownloadTrigger::Reconnect { std::future::pending::<()>().await; }
                Ok(())
            }
        }));
        assert!(rx.recv().await == Some(DownloadTrigger::Reconnect));
        download_with_policy(c, file, DownloadTrigger::PeerOnline).await.unwrap();
        timeout(Duration::from_secs(1), task).await.unwrap().unwrap().unwrap();
        assert!(rx.recv().await == Some(DownloadTrigger::PeerOnline));
        assert!(rx.recv().await.is_none());
        assert!(!store::claim_ready_retry_tx(&c.db.transfers().lock(), &file).unwrap());
    }

    #[tokio::test]
    async fn automatic_resume_stops_when_the_policy_disallows_it() {
        let scope = crate::test_support::ScopedCore::new();
        let c = scope.core;
        let file = [31; 32];
        let lease = store::receiver_lease(c, file);
        set_state(c, &file, [24; 32], store::HELD, &lease).unwrap();
        store::set_origin_tx(&c.db.transfers().lock(), &file, crate::transfer::downloads::ORIGIN_FILES).unwrap();
        drop(lease);
        crate::transfer::downloads::set(true, 5, true).unwrap();
        sharing::set_network(c, false);
        download_with_policy(c, file, DownloadTrigger::Reconnect).await.unwrap();
        let held = store::partial_get_tx(&c.db.transfers().lock(), &file).unwrap();
        assert_eq!((held.state, held.origin), (store::HELD, crate::transfer::downloads::ORIGIN_FILES));
        assert!(!crate::transfer::automatic_allowed(c, &file));
        // A manual tap turns it into a requested download that policy no longer pauses.
        let result = download_with_policy(c, file, DownloadTrigger::Requested).await;
        assert!(result.is_err(), "without an offer, a manual request reaches the offer check");
        assert!(store::partial_get_tx(&c.db.transfers().lock(), &file).is_none());
    }

    /// Every other test pauses one that had never begun.
    #[tokio::test]
    async fn one_cut_off_by_a_restart_is_held_when_the_policy_no_longer_allows_it() {
        let scope = crate::test_support::ScopedCore::new();
        let (c, file) = (scope.core, [32; 32]);
        let lease = store::receiver_lease(c, file);
        set_state(c, &file, [24; 32], store::ACTIVE, &lease).unwrap();
        store::set_origin_tx(&c.db.transfers().lock(), &file, crate::transfer::downloads::ORIGIN_FILES).unwrap();
        drop(lease);
        download_with_policy(c, file, DownloadTrigger::Reconnect).await.unwrap();
        assert_eq!(store::partial_get_tx(&c.db.transfers().lock(), &file).unwrap().state, store::HELD);
    }

    #[tokio::test]
    async fn a_tap_on_a_waiting_automatic_download_runs_after_it() {
        let device = crate::test_support::transfer::device();
        let (c, file) = (device.core, [33; 32]);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let gate = std::sync::Arc::new(tokio::sync::Notify::new());
        let wait = gate.clone();
        let automatic = DownloadTrigger::Automatic(crate::transfer::downloads::ORIGIN_FILES);
        let task = tokio::spawn(schedule_download(c, file, automatic, move |trigger| {
            tx.send(trigger).unwrap();
            let gate = wait.clone();
            async move {
                if trigger != DownloadTrigger::Requested { gate.notified().await; }
                Ok(())
            }
        }));
        assert!(rx.recv().await == Some(automatic));
        download_with_policy(c, file, DownloadTrigger::Requested).await.unwrap();
        download_with_policy(c, file, DownloadTrigger::NetworkChange).await.unwrap();
        task.await.unwrap().unwrap();
        assert!(rx.recv().await == Some(DownloadTrigger::Requested));
        assert!(rx.recv().await.is_none());
    }
}
