//! The device list record on an identity's homes, at `BLAKE3("devices:" || ipk)`.

use std::sync::Arc;

use common::proto::device::DeviceList;
use common::proto::dht_p2p::DhtRequest;
use common::proto::dht_p2p::DhtResponse;
use common::quic::CloseReason;
use common::quic::id::NodeId;

use super::Dht;
use super::config::FORWARD_TIMEOUT_MS;
use super::rpc::fan_out;
use crate::relay::Sessions;
use crate::storage::db::Store;

/// The identity's own homes, which also hold its queues, so the list that decides fan-out is there.
fn target(ipk: &[u8; 32]) -> NodeId {
    NodeId::from_bytes(*ipk)
}

pub(crate) fn is_home(dht: &Dht, ipk: &[u8; 32]) -> bool {
    super::routing::homes(dht, &target(ipk)).1
}

/// Queue, KeyPackage and Welcome homes all check devices against the list, so each holds a copy.
fn holders(ipk: &[u8; 32]) -> [NodeId; 3] {
    [
        target(ipk),
        NodeId::from_bytes(common::proto::mls_wire::key_package_stash_prefix(ipk)),
        NodeId::from_bytes(super::mls::welcome::stash_prefix(ipk)),
    ]
}

fn holds_for(dht: &Dht, ipk: &[u8; 32]) -> bool {
    holders(ipk).iter().any(|t| super::routing::homes(dht, t).1)
}

/// Stores `list` here, and drops the queues and sessions of devices it no longer names. True when
/// this relay now holds it or a newer one.
pub(crate) fn keep(store: &Store, sessions: Option<&parking_lot::RwLock<Sessions>>, list: &DeviceList) -> bool {
    let previous = store.device_list(&list.ipk.0);
    if store.put_device_list(list).unwrap_or(false) {
        let removed = previous.iter().flat_map(|p| &p.devices).filter(|e| list.entry(e.device_id).is_none());
        for entry in removed {
            let _ = store.messages.remove_device(&list.ipk.0, entry.device_id);
            let _ = store.queue.remove_device(&list.ipk.0, entry.device_id);
        }
        if let Some(sessions) = sessions {
            let gone = sessions.write().drop_unlisted(&list.ipk.0, |id| list.entry(id).is_some());
            for conn in gone {
                CloseReason::Reconnecting.close(&conn);
            }
        }
    }
    store.device_list(&list.ipk.0).is_some_and(|held| !list.newer_than(&held))
}

/// `keep`, then the relays where removed devices hold leases are told, since their sessions there
/// would otherwise outlive the removal. Leases live on the identity's homes, which are holders.
/// Only a list that replaces the held one tells anyone, so a replayed old list costs nothing.
fn keep_and_tell(dht: &Arc<Dht>, list: &DeviceList) -> bool {
    let advances = list.verify() && dht.store.device_list(&list.ipk.0).is_none_or(|held| list.newer_than(&held));
    if !advances {
        return keep(&dht.store, dht.clients.as_deref(), list);
    }
    let mut attached: Vec<NodeId> = dht
        .store
        .presence_leases(&list.ipk.0, common::utils::now_ms())
        .into_iter()
        .filter(|lease| !list.lists(&lease.device) && lease.relay_id != dht.node_id)
        .map(|lease| lease.relay_id)
        .collect();
    attached.sort();
    attached.dedup();
    let held = keep(&dht.store, dht.clients.as_deref(), list);
    if held && !attached.is_empty() {
        tokio::spawn(tell(dht.clone(), attached, list.clone()));
    }
    held
}

/// Boxed: the dial spawns the peer serve loop, which reaches back here.
fn tell(
    dht: Arc<Dht>, relays: Vec<NodeId>, list: DeviceList,
) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>> {
    Box::pin(async move {
        let peers: Vec<_> = {
            let routing = dht.routing.read();
            relays.iter().filter_map(|id| routing.get(id).map(|entry| entry.descriptor())).collect()
        };
        fan_out(&dht, &peers, &DhtRequest::DeviceListPublish(list), FORWARD_TIMEOUT_MS).await;
    })
}

/// A relay that isn't a holder only rechecks the sessions it has for the identity, against the
/// homes' list rather than the one sent, so a replayed old list can't cut off a device.
pub(crate) async fn handle_publish(dht: &Arc<Dht>, list: DeviceList) -> bool {
    if holds_for(dht, &list.ipk.0) {
        return keep_and_tell(dht, &list);
    }
    let attached = dht.clients.as_ref().is_some_and(|c| !c.read().of(&list.ipk.0).is_empty());
    if attached && list.verify() && let Some(current) = fetch(dht.clone(), list.ipk.0).await {
        drop_sessions(dht, &current);
    }
    false
}

fn drop_sessions(dht: &Dht, list: &DeviceList) {
    let Some(sessions) = dht.clients.as_deref() else { return };
    let gone = sessions.write().drop_unlisted(&list.ipk.0, |id| list.entry(id).is_some());
    for conn in gone {
        CloseReason::Reconnecting.close(&conn);
    }
}

pub(crate) fn handle_fetch(dht: &Dht, ipk: &[u8; 32]) -> Option<DeviceList> {
    dht.store.device_list(ipk)
}

/// True once a home holds it.
pub(crate) async fn publish(dht: Arc<Dht>, list: DeviceList) -> bool {
    let mut homes = Vec::new();
    for t in holders(&list.ipk.0) {
        for home in super::routing::homes(&dht, &t).0 {
            if !homes.iter().any(|h: &common::proto::dht_p2p::NodeDescriptor| h.id == home.id) {
                homes.push(home);
            }
        }
    }
    let held = holds_for(&dht, &list.ipk.0) && keep_and_tell(&dht, &list);
    let replies = fan_out(&dht, &homes, &DhtRequest::DeviceListPublish(list), FORWARD_TIMEOUT_MS).await;
    held || replies.iter().any(|(_, r)| matches!(r, DhtResponse::DeviceListPublish { accepted: true }))
}

/// The newest list the homes or this relay hold. Kept only on a holder, since only holders get
/// later publishes; anywhere else a kept copy would go stale. Boxed: the dial spawns the peer
/// serve loop, which reaches back here.
pub(crate) fn fetch(
    dht: Arc<Dht>, ipk: [u8; 32],
) -> std::pin::Pin<Box<dyn Future<Output = Option<DeviceList>> + Send>> {
    Box::pin(fetch_inner(dht, ipk))
}

async fn fetch_inner(dht: Arc<Dht>, ipk: [u8; 32]) -> Option<DeviceList> {
    let (homes, _) = super::routing::homes(&dht, &target(&ipk));
    let req = DhtRequest::DeviceListFetch { ipk: ipk.into() };
    let mut best = dht.store.device_list(&ipk);
    for (_, reply) in fan_out(&dht, &homes, &req, FORWARD_TIMEOUT_MS).await {
        if let DhtResponse::DeviceListFetch { list: Some(list) } = reply
            && list.ipk.0 == ipk
            && list.verify()
            && best.as_ref().is_none_or(|b| list.newer_than(b))
        {
            best = Some(list);
        }
    }
    if let Some(list) = &best
        && holds_for(&dht, &ipk)
    {
        keep_and_tell(&dht, list);
    }
    best
}

/// A holder missing the list asks the others, so a lost publish cannot leave it open to removed
/// devices. Call only after the request's signature checks out.
pub(crate) async fn ensure_held(dht: &Arc<Dht>, ipk: &[u8; 32]) {
    if dht.store.device_list(ipk).is_none() {
        fetch(dht.clone(), *ipk).await;
    }
}

/// Whether `auth` is listed, judged by a holder's copy: this relay's when it holds one, the
/// homes' otherwise. No list anywhere means an identity that never published one.
pub(crate) async fn listed(dht: &Arc<Dht>, auth: &common::proto::device::DeviceAuth) -> bool {
    current(dht, &auth.ipk.0).await.is_none_or(|l| l.lists(auth))
}

pub(crate) async fn current(dht: &Arc<Dht>, ipk: &[u8; 32]) -> Option<DeviceList> {
    match dht.store.device_list(ipk) {
        Some(list) if holds_for(dht, ipk) => Some(list),
        _ => fetch(dht.clone(), *ipk).await,
    }
}
