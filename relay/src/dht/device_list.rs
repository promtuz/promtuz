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

fn target(ipk: &[u8; 32]) -> NodeId {
    NodeId::from_bytes(common::proto::device::list_record_key(ipk))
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

pub(crate) fn handle_publish(dht: &Dht, list: DeviceList) -> bool {
    super::routing::homes(dht, &target(&list.ipk.0)).1 && keep(&dht.store, dht.clients.as_deref(), &list)
}

pub(crate) fn handle_fetch(dht: &Dht, ipk: &[u8; 32]) -> Option<DeviceList> {
    dht.store.device_list(ipk)
}

/// True once a home holds it.
pub(crate) async fn publish(dht: Arc<Dht>, list: DeviceList) -> bool {
    let (homes, self_is_home) = super::routing::homes(&dht, &target(&list.ipk.0));
    let held = self_is_home && keep(&dht.store, dht.clients.as_deref(), &list);
    let replies = fan_out(&dht, &homes, &DhtRequest::DeviceListPublish(list), FORWARD_TIMEOUT_MS).await;
    held || replies.iter().any(|(_, r)| matches!(r, DhtResponse::DeviceListPublish { accepted: true }))
}

/// The newest list the homes or this relay hold, kept here too.
pub(crate) async fn fetch(dht: Arc<Dht>, ipk: [u8; 32]) -> Option<DeviceList> {
    let (homes, _) = super::routing::homes(&dht, &target(&ipk));
    let req = DhtRequest::DeviceListFetch { ipk: ipk.into() };
    for (_, reply) in fan_out(&dht, &homes, &req, FORWARD_TIMEOUT_MS).await {
        if let DhtResponse::DeviceListFetch { list: Some(list) } = reply
            && list.ipk.0 == ipk
        {
            keep(&dht.store, dht.clients.as_deref(), &list);
        }
    }
    dht.store.device_list(&ipk)
}
