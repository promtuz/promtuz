use std::future::Future;
use std::time::Duration;

use anyhow::Result;
use common::debug;
use common::proto::Sender;
use common::proto::client_rel::ActivityP;
use common::proto::client_rel::CRelayPacket;
use common::proto::client_rel::DeliverP;
use common::proto::client_rel::DispatchAckP;
use common::proto::client_rel::DispatchP;
use common::proto::client_rel::SRelayPacket;
use common::proto::pack::Unpacker;
use common::trace;
use common::warn;
use common::utils::now_ms;
use parking_lot::RwLock;
use quinn::Connection;
use quinn::ConnectionError;
use quinn::SendStream;

use crate::dht::forward::ForwardSummary;
use crate::dht::forward::activity_is_authentic;
use crate::dht::forward::forward_to_homes;
use crate::dht::forward::verify_dispatch_user_sig;
use crate::quic::handler::client::ClientCtxHandle;
use crate::quic::handler::client::events::STREAM_OPEN_TIMEOUT;
use crate::quic::handler::client::events::spawn_tied;
use crate::relay::Sessions;
use crate::storage::db::Store;
use crate::storage::queue::QueueAdmission;
use crate::storage::queued_dispatch;

const ROUTE_TIMEOUT: Duration = Duration::from_secs(30);

const LIVE_DELIVER_ACK_TIMEOUT: Duration = Duration::from_secs(15);

pub(super) async fn handle_forward(
    fwd: DispatchP, ctx: ClientCtxHandle, tx: &mut SendStream,
) -> Result<()> {
    // Sender binding stays first: the signature check below would still pass for a forged
    // `from`, so nothing may run before `from` matches the authenticated session.
    if fwd.from.as_slice() != ctx.ipk.as_bytes().as_slice() || fwd.from_device != ctx.device {
        SRelayPacket::DispatchAck(DispatchAckP::InvalidSig).send(tx).await?;
        return Ok(());
    }
    // Over budget gets the full-queue answer: the client backs off and retries from its outbox.
    if ctx.limits.dispatch.check().is_err() {
        SRelayPacket::DispatchAck(DispatchAckP::QueueFull).send(tx).await?;
        return Ok(());
    }

    if !verify_dispatch_user_sig(&fwd) {
        SRelayPacket::DispatchAck(DispatchAckP::InvalidSig).send(tx).await?;
        return Ok(());
    }

    // Never accept a client-provided clock. This ingress relay owns the
    // display timestamp and carries it unchanged through every later hop.
    let accepted_at_ms = now_ms();
    let fwd = DispatchP { accepted_at_ms, ..fwd };

    // Routing outlives the reply in its own task, so the stream and its slot are freed once the
    // sender has its ack.
    let (ack_tx, ack_rx) = tokio::sync::oneshot::channel();
    let routing = ctx.clone();
    spawn_tied(&ctx.cancel, async move {
        let ctx = routing;
        if let Err(err) = accept_dispatch(
            store_in_rocks(&ctx.relay.store, &fwd),
            async {
                // The wait for a slot doesn't eat into the route's own time.
                let _slot = ctx.routing.clone().acquire_owned().await.ok()?;
                tokio::time::timeout(ROUTE_TIMEOUT, route_dispatch(fwd.clone(), &ctx)).await.ok().flatten()
            },
            |ack| async move { ack_tx.send(ack).map_err(|_| anyhow::anyhow!("stream closed")) },
            || retire_local_copy(&ctx.relay.store, &fwd),
        )
        .await
        {
            warn!("FORWARD: dispatch not accepted: {err:#}");
        }
    });
    let ack = ack_rx.await.map_err(|_| anyhow::anyhow!("dispatch not accepted"))?;
    SRelayPacket::DispatchAck(ack).send(tx).await.map_err(Into::into)
}

/// Group publications use the same queue, signatures, drain and recipient ACKs as direct sends.
pub(super) async fn handle_group(
    publication: common::proto::group_queue::Publication, ctx: ClientCtxHandle, tx: &mut SendStream,
) -> Result<()> {
    if publication.from.as_slice() != ctx.ipk.as_bytes().as_slice()
        || publication.from_device != ctx.device
    {
        SRelayPacket::DispatchAck(DispatchAckP::InvalidSig).send(tx).await?;
        return Ok(());
    }
    if ctx.limits.dispatch.check().is_err() {
        SRelayPacket::DispatchAck(DispatchAckP::QueueFull).send(tx).await?;
        return Ok(());
    }
    let at = now_ms();
    let mut audience = std::collections::HashSet::new();
    if publication.recipients.is_empty()
        || publication.recipients.iter().any(|reader| {
            !audience.insert(reader.to.0)
                || !publication.dispatch(reader, at).is_ok_and(|d| verify_dispatch_user_sig(&d))
        })
    {
        SRelayPacket::DispatchAck(DispatchAckP::InvalidSig).send(tx).await?;
        return Ok(());
    }
    let store = &ctx.relay.store;
    let skip = publication.from_device.device_id;
    let admission = store.messages.admit_group(&publication, at, |to| {
        crate::storage::queue_targets(store, to, (*to == publication.from.0).then_some(skip))
    })?;
    let ack = match admission {
        QueueAdmission::Insert | QueueAdmission::AlreadyQueued => {
            ctx.relay.store.persist_barrier().wait().await?;
            DispatchAckP::Queued {
                accepted_at_ms: ctx
                    .relay
                    .store
                    .messages
                    .group_accepted_at(&publication)?
                    .unwrap_or(at),
            }
        },
        QueueAdmission::IdTakenByOther => {
            DispatchAckP::Error { reason: "dispatch id already queued".into() }
        },
        QueueAdmission::Full(_) => DispatchAckP::QueueFull,
    };
    let accepted = matches!(ack, DispatchAckP::Queued { .. });
    let reply = SRelayPacket::DispatchAck(ack).send(tx).await;
    if accepted {
        // A retry routes only still-pending readers. A slow reader cannot serialize the fan-out,
        // and the fan-out runs past the stream so it holds no slot.
        let tasks: Vec<_> = publication.recipients.into_iter().map(|reader| {
            let ctx = ctx.clone();
            async move {
                let Ok(Ok(_slot)) = tokio::time::timeout(ROUTE_TIMEOUT, ctx.routing.clone().acquire_owned()).await else {
                    return;
                };
                let store = &ctx.relay.store;
                let Ok(keys) = store.messages.keys_for(&reader.to.0, None, &publication.id.0) else {
                    return;
                };
                for key in keys {
                    let Ok(Some(value)) = store.messages.get(key.as_bytes()) else { continue };
                    let Some(dispatch) = queued_dispatch(&reader.to.0, &value) else { continue };
                    if dispatch.from != publication.from {
                        continue;
                    }
                    if let Ok(Some(
                        DispatchAckP::Delivered { .. } | DispatchAckP::Forwarded { .. },
                    )) =
                        tokio::time::timeout(ROUTE_TIMEOUT, route_dispatch(dispatch.clone(), &ctx))
                            .await
                    {
                        let _ = retire_local_copy(store, &dispatch);
                    }
                    // Every device's copy is this dispatch, and routing serves them all.
                    break;
                }
            }
        }).collect();
        spawn_tied(&ctx.cancel, super::bounded_fanout(tasks, 8));
    }
    reply.map_err(Into::into)
}

/// A durable local copy releases the sender. Routing continues after the reply, so a slow
/// recipient never gates acceptance and a lost sender ack never cancels delivery.
async fn accept_dispatch<Q, R, S, SF, C>(queue: Q, route: R, respond: S, retire: C) -> Result<()>
where
    Q: Future<Output = Result<DispatchAckP>>,
    R: Future<Output = Option<DispatchAckP>>,
    S: FnOnce(DispatchAckP) -> SF,
    SF: Future<Output = Result<()>>,
    C: FnOnce() -> Result<()>,
{
    let queued = queue.await?;
    match queued {
        DispatchAckP::Queued { .. } => {
            let reply = respond(queued).await;
            // `route` bounds itself, after any wait for a routing slot.
            if let Some(DispatchAckP::Delivered { .. } | DispatchAckP::Forwarded { .. }) = route.await {
                // A recipient ack or durable home quorum now owns the copy.
                // Failed cleanup merely leaves a deduplicated retry for drain.
                if let Err(err) = retire() {
                    trace!("FORWARD: retained local copy after successful routing: {err}");
                }
            }
            reply
        },
        DispatchAckP::QueueFull => {
            // A full local queue need not prevent live delivery or home storage.
            let ack =
                tokio::time::timeout(ROUTE_TIMEOUT, route).await.ok().flatten().unwrap_or(queued);
            respond(ack).await
        },
        // A collision or failed admission must not be routed around.
        _ => respond(queued).await,
    }
}

/// `None` leaves the accepted local copy for a later drain.
async fn route_dispatch(fwd: DispatchP, ctx: &ClientCtxHandle) -> Option<DispatchAckP> {
    let accepted_at_ms = fwd.accepted_at_ms;
    let recipient = fwd.to;
    let wake = fwd.wake;
    // Only a home's copy of the list is kept current, so elsewhere the homes still get it.
    let reached = deliver_to_devices(&ctx.relay.clients, &fwd).await;
    let home = ctx.relay.dht.as_ref().is_none_or(|dht| crate::dht::device_list::is_home(dht, &recipient.0));
    if home
        && crate::storage::reached_all(
            ctx.relay.store.device_list(&recipient.0).as_ref(),
            crate::storage::sending_device(&fwd),
            &reached,
        )
    {
        debug!(
            "dispatch {}: delivered live to every device of {}",
            hex::encode(&fwd.id.0[..8]),
            hex::encode(&recipient.0[..8])
        );
        return Some(DispatchAckP::Delivered { accepted_at_ms });
    }

    if let Some(dht) = ctx.relay.dht.as_ref().cloned() {
        match forward_to_homes(dht, fwd, accepted_at_ms).await {
            Ok(summary) => {
                return Some(ack_for_summary(&summary, accepted_at_ms));
            },
            Err(err) => {
                trace!("FORWARD: K-closest fan-out fell back to local queue: {err}");
            },
        }
    }

    if wake.wakes() {
        ctx.relay.mls.trigger_wake(&recipient.0, wake);
    }

    None
}

/// Removes only copies of this exact signed dispatch: a retry can carry a different ingress
/// timestamp, and another sender's colliding id must never be deleted.
fn retire_local_copy(store: &Store, fwd: &DispatchP) -> Result<()> {
    let mut retired = Vec::new();
    for key in store.messages.keys_for(&fwd.to.0, None, &fwd.id.0)? {
        let Some(value) = store.messages.get(key.as_bytes())? else { continue };
        if let Some(queued) = queued_dispatch(&fwd.to.0, &value)
            && queued.from == fwd.from
            && queued.payload == fwd.payload
            && queued.sig == fwd.sig
        {
            retired.push(key.as_bytes().into());
        }
    }
    store.messages.remove_many(&retired)?;
    Ok(())
}

/// Ephemeral signals are never queued. The signature is checked here because a K-way fan-out is
/// too costly to spend on unauthenticated bytes.
pub(super) async fn handle_activity(eph: ActivityP, ctx: ClientCtxHandle) -> Result<()> {
    if ctx.limits.dispatch.check().is_err() {
        return Ok(());
    }
    if eph.from.as_slice() != ctx.ipk.as_bytes().as_slice() {
        return Ok(());
    }
    if !activity_is_authentic(&eph, now_ms()) {
        return Ok(());
    }
    if !send_activity(&ctx.relay.clients, eph.clone()).await
        && let Some(dht) = ctx.relay.dht.as_ref().cloned()
    {
        spawn_tied(&ctx.cancel, crate::dht::forward::forward_activity_to_homes(dht, eph));
    }
    Ok(())
}

/// To every connected device of `eph.to` but the sender. False when none is connected here.
pub(crate) async fn send_activity(clients: &RwLock<Sessions>, eph: ActivityP) -> bool {
    let skip = (eph.to == eph.from).then_some(eph.from_device.device_id);
    let conns: Vec<_> =
        clients.read().of(&eph.to.0).into_iter().filter(|(d, _)| Some(*d) != skip).collect();
    for (_, conn) in &conns {
        let _ = tokio::time::timeout(STREAM_OPEN_TIMEOUT, async {
            let (mut tx, _rx) = conn.open_bi().await.ok()?;
            SRelayPacket::Activity(eph.clone()).send(&mut tx).await.ok()?;
            tx.finish().ok()
        })
        .await;
    }
    !conns.is_empty()
}

/// Live delivery to every connected device of the recipient but the sending one. Returns the
/// devices it reached; only a home's list can say whether that was all of them.
pub(crate) async fn deliver_to_devices(
    clients: &RwLock<Sessions>, dispatch: &DispatchP,
) -> Vec<common::proto::device::DeviceId> {
    let to = dispatch.to.0;
    let skip = crate::storage::sending_device(dispatch);
    let conns: Vec<_> =
        clients.read().of(&to).into_iter().filter(|(d, _)| Some(*d) != skip).collect();
    if conns.is_empty() {
        return Vec::new();
    }
    let delivery = dispatch_to_deliver(dispatch.clone());
    let mut set = tokio::task::JoinSet::new();
    for (device, conn) in conns {
        let delivery = delivery.clone();
        set.spawn(async move { (device, try_deliver(&conn, &delivery).await.is_ok(), conn) });
    }
    let mut reached = Vec::new();
    while let Some(Ok((device, ok, conn))) = set.join_next().await {
        if ok {
            reached.push(device);
        } else if conn.close_reason().is_some() {
            // Only a connection that is gone: evicting a live one on a bare timeout would let any
            // stranger knock a device offline with one junk dispatch.
            clients.write().remove_if_same(&to, device, &conn);
        }
    }
    reached
}

fn ack_for_summary(summary: &ForwardSummary, accepted_at_ms: u64) -> DispatchAckP {
    if summary.any_delivered() {
        DispatchAckP::Delivered { accepted_at_ms }
    } else {
        DispatchAckP::Forwarded { accepted_at_ms }
    }
}

pub(crate) async fn try_deliver(
    conn: &Connection, delivery: &DeliverP,
) -> Result<(), ConnectionError> {
    let (mut deliver_tx, mut deliver_rx) =
        match tokio::time::timeout(STREAM_OPEN_TIMEOUT, conn.open_bi()).await {
            Ok(opened) => opened?,
            Err(_) => return Err(ConnectionError::TimedOut),
        };

    match tokio::time::timeout(
        LIVE_DELIVER_ACK_TIMEOUT,
        SRelayPacket::Deliver(delivery.clone()).send(&mut deliver_tx),
    )
    .await
    {
        Ok(Ok(())) => {},
        _ => return Err(ConnectionError::TimedOut),
    }

    match tokio::time::timeout(LIVE_DELIVER_ACK_TIMEOUT, CRelayPacket::unpack(&mut deliver_rx))
        .await
    {
        Ok(Ok(CRelayPacket::DeliverAck)) => Ok(()),
        _ => Err(ConnectionError::TimedOut),
    }
}

pub(crate) fn dispatch_to_deliver(d: DispatchP) -> DeliverP {
    DeliverP {
        id: d.id,
        from: d.from,
        from_device: d.from_device,
        payload: d.payload,
        sig: d.sig,
        accepted_at_ms: d.accepted_at_ms,
        ttl_ms: d.ttl_ms,
    }
}

async fn store_in_rocks(store: &Store, dispatch: &DispatchP) -> Result<DispatchAckP> {
    let recipient = dispatch.to;
    let admission =
        crate::storage::admit_for_devices(store, &store.messages, dispatch, dispatch.accepted_at_ms)?;
    match admission {
        // `Queued` is a durability promise, so the reply waits for the barrier, which resolves
        // once the group commit covering the write is on disk.
        QueueAdmission::Insert | QueueAdmission::AlreadyQueued => {
            store.persist_barrier().wait().await?;
            debug!(
                "dispatch {}: recipient {} — {}",
                hex::encode(&dispatch.id.0[..8]),
                hex::encode(&recipient.0[..8]),
                if admission == QueueAdmission::Insert {
                    "stored in local queue"
                } else {
                    "already queued; acknowledged retry"
                },
            );
            Ok(DispatchAckP::Queued { accepted_at_ms: dispatch.accepted_at_ms })
        },
        QueueAdmission::IdTakenByOther => {
            Ok(DispatchAckP::Error { reason: "dispatch id already queued".into() })
        },
        QueueAdmission::Full(_) => Ok(DispatchAckP::QueueFull),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::test_support::dispatch;
    use crate::test_support::key;

    const QUEUED: DispatchAckP = DispatchAckP::Queued { accepted_at_ms: 42 };

    #[tokio::test(start_paused = true)]
    async fn a_slow_recipient_neither_delays_acceptance_nor_loses_the_fallback() {
        let start = tokio::time::Instant::now();
        let (durable, replied) = (Cell::new(false), Cell::new(false));
        accept_dispatch(
            async {
                tokio::time::sleep(Duration::from_millis(10)).await;
                durable.set(true);
                Ok(QUEUED)
            },
            async {
                assert!(replied.get(), "the recipient is contacted only after the sender's ack");
                tokio::time::timeout(ROUTE_TIMEOUT, std::future::pending::<Option<DispatchAckP>>()).await.ok().flatten()
            },
            |ack| {
                assert_eq!(ack, QUEUED);
                async {
                    assert!(durable.get(), "never acknowledged before the persistence barrier");
                    assert_eq!(start.elapsed(), Duration::from_millis(10));
                    replied.set(true);
                    Ok(())
                }
            },
            || panic!("a timed-out route must keep the durable fallback"),
        )
        .await
        .unwrap();
        assert_eq!(start.elapsed(), Duration::from_millis(10) + ROUTE_TIMEOUT);
    }

    #[tokio::test]
    async fn successful_routing_retires_the_fallback_even_if_the_sender_left() {
        for routed in [
            DispatchAckP::Delivered { accepted_at_ms: 42 },
            DispatchAckP::Forwarded { accepted_at_ms: 42 },
        ] {
            let retired = Cell::new(false);
            let result = accept_dispatch(
                async { Ok(QUEUED) },
                async { Some(routed) },
                |_| async { anyhow::bail!("sender disconnected") },
                || {
                    retired.set(true);
                    Ok(())
                },
            )
            .await;
            assert!(result.is_err());
            assert!(retired.get());
        }
    }

    #[tokio::test]
    async fn a_failed_route_keeps_the_accepted_copy() {
        accept_dispatch(
            async { Ok(QUEUED) },
            async { None },
            |ack| async move {
                assert_eq!(ack, QUEUED);
                Ok(())
            },
            || panic!("a failed route must not retire the local copy"),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_full_local_queue_can_still_be_routed_but_never_reports_false_success() {
        let forwarded = || DispatchAckP::Forwarded { accepted_at_ms: 42 };
        for (routed, expected) in
            [(None, DispatchAckP::QueueFull), (Some(forwarded()), forwarded())]
        {
            accept_dispatch(
                async { Ok(DispatchAckP::QueueFull) },
                async { routed },
                |ack| async move {
                    assert_eq!(ack, expected);
                    Ok(())
                },
                || panic!("there is no accepted local copy to retire"),
            )
            .await
            .unwrap();
        }
    }

    #[tokio::test]
    async fn a_failed_write_or_id_collision_is_never_acknowledged_as_accepted() {
        let result = accept_dispatch(
            async { anyhow::bail!("disk write failed") },
            async { panic!("do not route a failed write") },
            |_| async { panic!("do not acknowledge a failed write") },
            || panic!("nothing to retire"),
        )
        .await;
        assert!(result.is_err());
        accept_dispatch(
            async { Ok(DispatchAckP::Error { reason: "id collision".into() }) },
            async { panic!("do not route around an id collision") },
            |ack| async move {
                assert!(matches!(ack, DispatchAckP::Error { .. }));
                Ok(())
            },
            || panic!("nothing to retire"),
        )
        .await
        .unwrap();
    }

    /// A retry is stored once, and retiring deletes only this author's copy, whatever ingress
    /// time the retry carried.
    #[tokio::test]
    async fn a_retried_dispatch_is_stored_once_and_retired_only_for_its_author() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_empty(dir.path());
        let queue = async |sent: &DispatchP| store_in_rocks(&store, sent).await.unwrap();
        let mut sent = dispatch(&key(1), [2; 32], [3; 16], b"once");
        assert!(matches!(queue(&sent).await, DispatchAckP::Queued { .. }));
        sent.accepted_at_ms = 43;
        assert!(matches!(queue(&sent).await, DispatchAckP::Queued { .. }));
        assert_eq!(store.messages.len().unwrap(), 1, "a retry adds no second copy");
        let other = dispatch(&key(1), [2; 32], [6; 16], b"other");
        queue(&other).await;

        let collision = dispatch(&key(7), [2; 32], [3; 16], b"once");
        retire_local_copy(&store, &collision).unwrap();
        assert_eq!(
            store.messages.len().unwrap(),
            2,
            "another author's colliding id deletes nothing"
        );
        retire_local_copy(&store, &sent).unwrap();
        assert_eq!(store.messages.len().unwrap(), 1, "the earlier ingress key is found");
        retire_local_copy(&store, &other).unwrap();
        assert_eq!(store.messages.len().unwrap(), 0);
    }
}
