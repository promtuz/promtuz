//! What the client does with its home relay: connect, drain the inbox, then serve what arrives.

use std::collections::HashSet;
use std::net::IpAddr;
use std::net::SocketAddr;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use anyhow::Result;
use anyhow::anyhow;
use anyhow::bail;
use common::proto::Sender;
use common::proto::client_rel::CRelayPacket;
use common::proto::client_rel::SRelayPacket;
use common::proto::client_rel::ServerHandshakeResultP as SHSRP;
use common::proto::client_res::ClientRequest;
use common::proto::client_res::ClientResponse;
use common::proto::dht_p2p;
use common::proto::pack::UnpackError;
use common::proto::pack::Packer;
use common::proto::pack::Unpacker;
use common::quic::id::NodeId;
use common::types::bytes::Bytes;
use common::utils::now_ms;
use ed25519_dalek::Signer as _;
use ed25519_dalek::VerifyingKey;
use log::debug;
use log::info;
use log::warn;
use net::addr_short;
use net::node_short;
use quinn::ConnectionError;
use quinn::SendStream;
use thiserror::Error;
use tokio::io::AsyncRead;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;

use crate::devices::key_packages::run_scheduler_loop;
use crate::events::Emittable;
use crate::events::connection::ConnectionState;
use crate::messaging::receive::process_deliver;
use crate::net::dialer;
use crate::net::dialer::DialerError;
use crate::net::relay_dht_client::RelayDhtClient;
use crate::net::relays::Relay;
use crate::net::relays::RelayError;
use crate::net::seeds::ResolverSeed;
use crate::net::server::Session;
use crate::net::server::authenticate;
use crate::people::presence::handle_activity;
use crate::people::presence::handle_presence;
use crate::state::core;

pub enum RelayConnError {
    Continue,
    Error(anyhow::Error),
}

const MAX_CONCURRENT_STREAMS: usize = 16;
/// Below half of `PRESENCE_LEASE_MAX_MS`, so a single missed renewal leaves the
/// claim standing and only a real departure lets it lapse.
const PRESENCE_RENEW_INTERVAL: Duration = Duration::from_secs(4 * 60);

/// EOF between frames ends a drain; truncation and transport errors do not.
async fn read_relay_packet<R: AsyncRead + Unpin + Send>(
    rx: &mut R,
) -> Result<Option<SRelayPacket>> {
    let mut first = [0u8; 1];
    if rx.read(&mut first).await? == 0 { return Ok(None); }
    let mut framed = first.as_slice().chain(rx);
    Ok(Some(SRelayPacket::unpack(&mut framed).await?))
}

struct InboxSync {
    connection: quinn::Connection,
    completed: bool,
}

impl Drop for InboxSync {
    fn drop(&mut self) {
        if !self.completed {
            // A cancelled worker must not leave an old drain mutating the
            // relay's pending batch while its replacement starts another.
            self.connection.close(0u32.into(), b"inbox-sync-interrupted");
        }
    }
}

#[derive(Error, Debug)]
pub enum ResolveError {
    #[error("resolver did not return any relay")]
    EmptyResponse,

    #[error("dialer error: {0}")]
    DialerError(#[from] DialerError),

    #[error("failed to unpack: {0}")]
    UnpackError(#[from] UnpackError),

    #[error("relay error: {0}")]
    RelayError(#[from] RelayError),
}

/// Refreshes the relay rows from a resolver.
pub(crate) async fn resolve_relays(seeds: &[ResolverSeed]) -> Result<(), ResolveError> {
    use ConnectionState as CS;

    CS::Resolving.emit();

    let conn = dialer::connect_to_any_seed(seeds).await.inspect_err(|_| CS::Failed.emit())?;

    let req = ClientRequest::GetRelays().pack().unwrap();

    let (mut send, mut recv) = conn.open_bi().await.map_err(dialer::quinn_err)?;
    send.write_all(&req).await.map_err(dialer::quinn_err)?;
    send.flush().await.map_err(dialer::quinn_err)?;

    loop {
        let client_resp = ClientResponse::unpack(&mut recv).await?;

        #[allow(irrefutable_let_patterns)]
        if let ClientResponse::GetRelays { relays } = client_resp {
            if relays.is_empty() {
                break Err(ResolveError::EmptyResponse);
            }

            info!("resolver returned {} relay(s)", relays.len());
            Relay::refresh(&relays)?;
            conn.close(quinn::VarInt::from_u32(1), &[]);

            break Ok(());
        }
    }
}

pub(crate) async fn connect(
    mut relay: Relay, ipk: VerifyingKey,
) -> Result<JoinHandle<ConnectionError>, RelayConnError> {
    let ip = IpAddr::from_str(&relay.host).map_err(|e| RelayConnError::Error(e.into()))?;
    let addr = SocketAddr::new(ip, relay.port);

    debug!("connecting to relay {} ({})", node_short(&relay.id), addr_short(addr));
    ConnectionState::Connecting.emit();

    // Wait before dialing: the relay's authentication deadline starts when it accepts the
    // transport. Keep profile logins excluded until the primary session is published.
    let profile_update = core().profile_update.lock().await;
    let conn = match dialer::connect(addr, &relay.id).await {
        Ok(conn) => conn,
        Err(err) => {
            ConnectionState::Failed.emit();
            if err.is_security() {
                warn!(
                    "relay {} ({}) cert/auth failure ({err}) — terminal, will not retry",
                    node_short(&relay.id),
                    addr_short(addr)
                );
                _ = relay.record_terminal_failure();
            } else {
                warn!(
                    "relay {} ({}) connect failed: {err}",
                    node_short(&relay.id),
                    addr_short(addr)
                );
                _ = relay.record_failure();
            }
            return Err(RelayConnError::Continue);
        },
    };

    ConnectionState::Handshaking.emit();

    let result = match authenticate(&conn, ipk).await {
        Ok(result) => result,
        Err(error) => {
            _ = relay.record_failure();
            return Err(RelayConnError::Error(error));
        },
    };

    let (home_node_id, turn_port) = match result {
        SHSRP::Accept { timestamp, relay_node_id, assist, turn_port } => {
            let before = common::utils::clock_offset_ms();
            common::utils::learn_clock(timestamp);
            if common::utils::clock_offset_ms() != before {
                info!("CLOCK: device clock off by {} s; using the relay's", common::utils::clock_offset_ms() / 1000);
            }
            // Remembered on the row too, so a later session can pick an
            // assist-capable relay without being connected to it.
            relay.assist = assist;
            if let Err(e) = relay.record_assist(assist) {
                warn!("relay {} assist flag not recorded: {e}", node_short(&relay.id));
            }
            (relay_node_id.map(|b| b.0), turn_port)
        },
        SHSRP::Reject { reason } => {
            warn!("relay handshake failed : {reason}");
            _ = relay.record_failure();
            return Err(RelayConnError::Continue);
        },
        // A stale or forged list is ignored like any refusal.
        SHSRP::Removed { list } => {
            if !crate::devices::note_removal(&list) {
                warn!("relay {} refused us with a list that doesn't remove us", node_short(&relay.id));
                _ = relay.record_failure();
            }
            return Err(RelayConnError::Continue);
        },
    };

    info!("authenticated with relay {}", node_short(&relay.id));
    // Auth is up but the offline backlog is not drained yet. `handle` emits Connected once it
    // is, and failures below emit Disconnected, so this state never sticks.
    ConnectionState::Syncing.emit();
    crate::groups::draining();

    let core = core();
    let session = Arc::new(Session::new(core, relay, conn, ipk, home_node_id, turn_port));
    // Published before `handle` starts, so the work it spawns finds this connection.
    core.publish(session.clone());
    drop(profile_update);

    session.spawn({
        let session = session.clone();
        async move { session.sample_rtt().await }
    });

    let handle = session.spawn({
        let session = session.clone();
        async move {
            let since = std::time::Instant::now();
            let error = handle(&session, ipk).await;
            if !session.connected.load(Ordering::SeqCst) && !matches!(error, ConnectionError::LocallyClosed) {
                _ = session.relay.record_failure();
            }
            if core.retire(&session) {
                ConnectionState::Disconnected.emit();
            }
            info!("relay {} connection lost after {} s: {error}", node_short(&session.relay.id), since.elapsed().as_secs());
            error
        }
    });

    // Presence is a lease, so a crash reads Offline on its own. It is renewed below half-life,
    // and only while the user is in the app: a wake drain holds no claim to extend.
    session.spawn({
        let session = session.clone();
        async move {
            let mut tick = tokio::time::interval(PRESENCE_RENEW_INTERVAL);
            tick.tick().await;
            while session.conn.close_reason().is_none() {
                tokio::select! {
                    _ = tick.tick() => {},
                    _ = session.cancel.cancelled() => return,
                }
                if !crate::people::presence::presence_is_active() && !crate::people::presence::refresh_pending() {
                    continue;
                }
                let renewed = if crate::people::presence::refresh_pending() {
                    crate::people::presence::refresh_consents().await
                } else {
                    crate::people::presence::renew_presence(&session).await
                };
                if let Err(e) = renewed {
                    warn!("presence renewal failed: {e}");
                }
            }
        }
    });

    // The lease holder beats hourly; the others watch for it going quiet.
    session.spawn({
        let session = session.clone();
        async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(3600));
            tick.tick().await;
            loop {
                tokio::select! {
                    _ = tick.tick() => {
                        crate::groups::devices::reconcile().await;
                        crate::sync::announce().await;
                        crate::devices::channel::tick().await;
                    },
                    _ = session.cancel.cancelled() => return,
                }
            }
        }
    });

    // The relay treats a reconnect as Offline, so reassert presence first, ahead of push
    // registration, which can stall.
    session.spawn({
        let session = session.clone();
        async move {
            if let Err(e) = crate::people::presence::reassert_presence(&session).await {
                debug!("PRESENCE: reassert on connect failed: {e}");
            }
            crate::net::push::request_registration();
            if let Err(e) = crate::devices::publish_own_list(&session).await {
                debug!("DEVICES: publishing our list failed: {e}");
            }
            crate::devices::refresh_stale_peer_lists().await;
        }
    });

    Ok(handle)
}

/// The relay may answer with an `AckAuthRequest` for remote homes. The signed reply needs a
/// fresh stream: the relay's handler for this one is parked and cannot read it.
async fn ack_drain(session: &Session, ipk: VerifyingKey, drained: &HashSet<[u8; 16]>) -> Result<()> {
    let conn = &session.conn;
    let (mut tx, mut rx) = conn.open_bi().await?;
    CRelayPacket::AckDrain { ids: drained.iter().copied().collect() }.send(&mut tx).await?;
    tx.finish()?;
    let reply = tokio::time::timeout(Duration::from_secs(10), read_relay_packet(&mut rx)).await??;
    let Some(reply) = reply else { return Ok(()) };
    let SRelayPacket::AckAuthRequest { requester_relay_id, delivered_ids, suggested_timestamp } =
        reply
    else {
        bail!("unexpected drain acknowledgement");
    };
    let (mut ack_tx, _ack_rx) = conn.open_bi().await?;
    handle_ack_auth_request(
        &mut ack_tx, ipk, requester_relay_id, delivered_ids, suggested_timestamp, drained,
    ).await?;
    ack_tx.finish()?;
    // The original stream ends after the remote-home ack round. Wait
    // before another drain replaces that round's pending state.
    if tokio::time::timeout(Duration::from_secs(10), read_relay_packet(&mut rx)).await??.is_some() {
        bail!("unexpected packet after drain acknowledgement");
    }
    Ok(())
}

/// One drain shortly after live deliveries went unacked, however many did.
fn redrain(session: &Arc<Session>, ipk: VerifyingKey) {
    if session.redraining.swap(true, Ordering::AcqRel) {
        return;
    }
    let spawner = session;
    let session = session.clone();
    spawner.spawn(async move {
        tokio::time::sleep(Duration::from_secs(1)).await;
        session.redraining.store(false, Ordering::Release);
        if let Err(e) = sync_incoming(&session, ipk).await {
            warn!("relay {} redrain failed: {e:#}", node_short(&session.relay.id));
        }
    });
}

/// Used on connect, by a platform background job and by redrain. Draining and
/// acknowledging must stay serialized because the relay tracks one batch.
pub(crate) async fn sync_incoming(session: &Session, ipk: VerifyingKey) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(45), sync_incoming_inner(session, ipk)).await?
}

async fn sync_incoming_inner(session: &Session, ipk: VerifyingKey) -> Result<()> {
    let _guard = core().inbox_sync.lock().await;
    let conn = &session.conn;
    let mut sync = InboxSync { connection: conn.clone(), completed: false };
    // Poll Welcomes before the drain: a message for a group we have not joined yet would be
    // dropped. Bounded so a dead DHT cannot stall the drain.
    match tokio::time::timeout(Duration::from_secs(15), poll_welcomes_once(session.dht.clone()))
        .await
    {
        Ok(Ok(())) => {},
        Ok(Err(e)) => warn!("MLS: poll_welcomes failed: {e}"),
        Err(_) => warn!("MLS: poll_welcomes timed out; draining anyway"),
    }
    // Queued messages arrive as `Deliver` frames on this stream. Unlike live delivery, the
    // drain is acked as one batch via `AckDrain`, naming what was stored.
    let mut previous = HashSet::new();
    for _ in 0..16 {
        let (mut tx, mut rx) = conn.open_bi().await?;
        // Sent ahead of DrainQueue: lets this relay pull our offline queue from the K closest homes.
        // The transcript names no home, so one signature serves all K within the ±60 s skew window.
        let timestamp = now_ms();
        let relay_node_id = NodeId::from_str(&session.relay.id)
            .map_err(|e| anyhow!("relay id {:?} not parseable as NodeId: {e:?}", session.relay.id))?;
        let self_ipk = ipk.to_bytes();
        let transcript = dht_p2p::queue_fetch_signing_input(&self_ipk, &relay_node_id, timestamp);
        let sig = net::this_for(&self_ipk)?.sign(&transcript);
        CRelayPacket::DrainAuth { timestamp, sig: Bytes::from(sig.to_bytes()) }.send(&mut tx).await?;
        CRelayPacket::DrainQueue.send(&mut tx).await?;
        tx.finish()?;

        // The relay later asks us to sign deletion of the ids it claims it delivered; this set
        // is what that claim is checked against.
        let mut drained: HashSet<[u8; 16]> = HashSet::new();
        let mut batch = Vec::new();
        let ended = loop {
            match read_relay_packet(&mut rx).await {
                Ok(Some(SRelayPacket::Deliver(msg))) => batch.push(msg),
                Ok(Some(other)) => debug!("unexpected packet in drain response: {other:?}"),
                Ok(None) => break Ok(()),
                Err(e) => break Err(e),
            }
        };
        // The relay streams several queues one after another; stored in the order they were sent.
        batch.sort_by_key(|msg| msg.accepted_at_ms);
        for msg in batch {
            let id = msg.id.0;
            match process_deliver(ipk, msg, session.dht.as_ref()).await {
                Ok(()) => {
                    drained.insert(id);
                },
                Err(e) => {
                    warn!("relay {} drain: retaining message for retry: {e}", node_short(&session.relay.id));
                },
            }
        }
        ended?;

        if drained.is_empty() {
            sync.completed = true;
            return Ok(());
        }
        if drained == previous { bail!("relay did not acknowledge the previous drain"); }
        info!("relay {}: drained {} queued message(s)", node_short(&session.relay.id), drained.len());
        ack_drain(session, ipk, &drained).await?;
        previous = drained;
    }
    bail!("more queued messages remain")
}

/// Runs until the connection is lost.
async fn handle(session: &Arc<Session>, ipk: VerifyingKey) -> ConnectionError {
    let conn = &session.conn;
    let semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_STREAMS));
    let _cancel_on_return = session.cancel.drop_guard_ref();

    // Spawned so it never blocks the drain or the accept loop.
    session.spawn({
        let session = session.clone();
        async move { crate::messaging::delivery::reconcile(&session).await }
    });

    if let Err(e) = sync_incoming(session, ipk).await {
        warn!("relay {} inbox sync failed: {e:#}", node_short(&session.relay.id));
        // Not the relay's fault when we hung up, to switch to another.
        if !e.chain().any(|e| matches!(e.downcast_ref(), Some(ConnectionError::LocallyClosed))) {
            _ = session.relay.record_failure();
        }
        conn.close(0u32.into(), b"inbox-sync-failed");
        return ConnectionError::LocallyClosed;
    }

    // After the Welcome poll, so a Welcome that just paired us applies before the retry.
    // Not awaited, so it does not stretch the Syncing window.
    // Then again whenever a send left pending gets its group, while this connection lasts.
    let client = session.dht.clone();
    let conn_ = conn.clone();
    session.spawn(async move {
        loop {
            if tokio::time::timeout(Duration::from_secs(15), retry_pending_sends_once(client.clone()))
                .await
                .is_err()
            {
                warn!("MLS: retry_pending_sends timed out");
            }
            tokio::select! {
                _ = crate::messaging::send::SEATED.notified() => {},
                _ = conn_.closed() => return,
            }
        }
    });
    session.spawn(recover_early_once(session.dht.clone()));

    // After the drain, so a commit waiting in the queue is applied
    // before we ask a committer again or take its place.
    crate::groups::on_reconnect();
    let private=core().db.sessions.read().keys().copied().collect::<Vec<_>>();
    for conv in private { session.spawn(async move {
        if let Err(error)=crate::locked::transport::drain(conv).await {log::warn!("PRIVATE: buffered inbox remains pending: {error:#}");}
    }); }


    session.spawn(crate::transfer::resume_incomplete_downloads());
    crate::chats::receipts::schedule();

    session.spawn(run_scheduler_loop(session.dht.clone(), session.cancel.child_token()));

    // After the drain, so stored profile updates apply first. It never gates inbox readiness.
    session.spawn(crate::people::profile_sync::run(session.cancel.child_token()));

    session.connected.store(true, Ordering::SeqCst);
    if let Err(e) = session.relay.record_success() {
        warn!("relay {} success not recorded: {e}", node_short(&session.relay.id));
    }
    ConnectionState::Connected.emit();

    loop {
        let (mut send, mut recv) = tokio::select! {
            accepted = conn.accept_bi() => match accepted {
                Ok(streams) => streams,
                Err(e) => return e,
            },
            _ = session.cancel.cancelled() => {
                conn.close(0u32.into(), b"shutdown");
                return ConnectionError::LocallyClosed;
            },
        };

        // Waits rather than dropping: a dropped delivery goes unacked and stays queued at the
        // relay until a drain.
        let permit = tokio::select! {
            permit = semaphore.clone().acquire_owned() => match permit {
                Ok(p) => p,
                Err(_) => return ConnectionError::LocallyClosed,
            },
            _ = session.cancel.cancelled() => {
                conn.close(0u32.into(), b"shutdown");
                return ConnectionError::LocallyClosed;
            },
        };

        let spawner = session;
        let session = session.clone();
        spawner.spawn(async move {
            let _permit = permit;
            while let Ok(packet) = SRelayPacket::unpack(&mut recv).await {
                if let Err(err) = match packet {
                    SRelayPacket::Deliver(msg) => {
                        match process_deliver(ipk, msg, session.dht.as_ref()).await {
                            // The relay treats the message as delivered only once this ack
                            // arrives. One that stopped waiting, as with a frozen app, kept
                            // its copy queued, and only a drain brings it.
                            Ok(()) => {
                                let acked = CRelayPacket::DeliverAck.send(&mut send).await;
                                if acked.is_err() {
                                    redrain(&session, ipk);
                                }
                                acked.map_err(Into::into)
                            },
                            Err(e) => {
                                redrain(&session, ipk);
                                Err(e)
                            },
                        }
                    },
                    SRelayPacket::Activity(eph) => {
                        handle_activity(ipk, eph);
                        Ok(())
                    },
                    SRelayPacket::Presence(list) => {
                        handle_presence(list);
                        Ok(())
                    },
                    SRelayPacket::ProfileChanged { owner } => {
                        if crate::people::contact::Contact::is_paired(&owner.0)
                            || crate::account::identity::Identity::local_ipk() == Some(owner.0)
                        {
                            crate::people::profile_sync::store::invalidate(owner.0);
                        }
                        Ok(())
                    },
                    // An ack authorization only ever answers our own
                    // AckDrain, on the stream we opened for it.
                    SRelayPacket::AckAuthRequest { .. } => {
                        debug!("ignoring unsolicited AckAuthRequest");
                        Ok(())
                    },
                    other => {
                        debug!("unexpected packet from relay: {other:?}");
                        Ok(())
                    },
                } {
                    warn!("relay {} handle err: {err}", node_short(&session.relay.id));
                }
            }
        });
    }
}

/// The signature authorises permanent deletion at every home, so it is only given for ids this
/// connection streamed. An unsolicited request has an empty `drained` and is refused.
async fn handle_ack_auth_request(
    tx: &mut SendStream, ipk: VerifyingKey, requester_relay_id: NodeId,
    delivered_ids: Vec<[u8; 16]>, suggested_timestamp: u64, drained: &HashSet<[u8; 16]>,
) -> Result<()> {
    if delivered_ids.len() > dht_p2p::MAX_FETCH_QUEUE_ACK_IDS {
        warn!(
            "ACK_AUTH: delivered_ids overflow ({} > {}); dropping",
            delivered_ids.len(),
            dht_p2p::MAX_FETCH_QUEUE_ACK_IDS
        );
        return Ok(());
    }
    if let Some(stray) = delivered_ids.iter().find(|id| !drained.contains(*id)) {
        warn!("ACK_AUTH: refusing to sign undelivered id {}", hex::encode(&stray[..4]));
        return Ok(());
    }
    let self_ipk = ipk.to_bytes();
    let transcript = dht_p2p::queue_fetch_ack_signing_input(
        &self_ipk,
        &requester_relay_id,
        &delivered_ids,
        suggested_timestamp,
    );
    let sig = net::this_for(&self_ipk)?.sign(&transcript);
    CRelayPacket::AckAuth {
        sig:       Bytes::from(sig.to_bytes()),
        timestamp: suggested_timestamp,
    }
    .send(tx)
    .await?;
    Ok(())
}

/// Binds `$ctx` to an MLS context over this relay client.
macro_rules! with_relay_mls {
    ($client:ident, $ctx:ident, $body:block) => {{
        let provider = mls::PromtuzMlsProvider::shared();
        let stash_db = core().db.mls();
        let stash = mls::KeyPackageStash::new(stash_db.clone());
        let buffer = mls::EpochCatchupBuffer::new(stash_db);
        let $ctx = crate::messaging::session::MlsContext {
            provider: &provider,
            stash:    &stash,
            buffer:   &buffer,
            dht:      $client.as_ref(),
        };
        $body
    }};
}

async fn poll_welcomes_once(client: Arc<RelayDhtClient>) -> Result<()> {
    let count = with_relay_mls!(client, ctx, { crate::messaging::welcome::poll_welcomes(&ctx).await? });
    if count > 0 {
        info!("MLS: poll_welcomes processed {count} welcome(s)");
    }
    Ok(())
}

/// Re-drives pending first-sends deferred because the peer had no published KeyPackage.
pub(crate) async fn retry_pending_sends_once(client: Arc<RelayDhtClient>) {
    with_relay_mls!(client, ctx, { crate::messaging::send::retry_pending_sends(&ctx).await });
}

/// Finishes replays of early messages that a restart cut short.
pub(crate) async fn recover_early_once(client: Arc<RelayDhtClient>) {
    with_relay_mls!(client, ctx, { crate::messaging::early::recover(&ctx).await });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::ScopedCore;
    use crate::test_support::data;
    use crate::test_support::net;
    use common::proto::device::DeviceAuth;

    /// A profile pass may outlast the relay's authentication deadline. Waiting for it must
    /// happen before any transport is opened, while still excluding temporary profile logins.
    #[tokio::test(start_paused = true)]
    async fn primary_waits_for_profile_before_opening_transport() {
        let _clock = net::step_paused_clock();
        let scope = ScopedCore::new();
        let me = data::identity(&scope.core.db.identity().lock(), 94);
        let (endpoint, relay) = net::relay_host(scope.core);
        let profile = scope.core.profile_update.lock().await;
        let connect = connect(relay, me.verifying_key());
        tokio::pin!(connect);
        tokio::select! {
            biased;
            _ = &mut connect => panic!("connection completed while a profile pass held the lock"),
            _ = endpoint.accept() => panic!("transport opened before the profile pass finished"),
            _ = tokio::time::sleep(Duration::from_secs(16)) => {},
        }
        assert!(scope.core.session().is_none());
        drop(profile);

        let server = async {
            let conn = endpoint.accept().await.unwrap().await.unwrap();
            let hello = |device: &DeviceAuth| {
                assert_eq!(device.ipk.0, me.verifying_key().to_bytes());
                // Still exclude profile connections until the primary session is published.
                assert!(scope.core.profile_update.try_lock().is_err());
            };
            tokio::time::timeout(Duration::from_secs(15), net::accept_handshake(&conn, hello))
                .await
                .expect("authentication exceeded the relay's deadline");
            conn
        };
        let (connected, peer) = tokio::time::timeout(Duration::from_secs(20), async {
            tokio::join!(&mut connect, server)
        })
        .await
        .unwrap();
        let Ok(handle) = connected else { panic!("primary connection failed after profile pass") };
        let session = scope.core.session().expect("authenticated session must be published");
        assert!(scope.core.profile_update.try_lock().is_ok());
        assert!(session.conn.close_reason().is_none());
        scope.core.cancel.cancel();
        peer.close(0u32.into(), b"test complete");
        session.conn.close(0u32.into(), b"test complete");
        handle.abort();
        let _ = handle.await;
    }
}
