//! The originating side of the KeyPackage RPCs. A fetch consumes a one-shot KeyPackage at every
//! home it reaches, so it tries the homes one at a time, until each listed device has one: a home
//! can miss a device whose publish reached the others.

use std::sync::Arc;

use common::proto::device::DeviceAuth;

use common::proto::dht_p2p::DhtRequest;
use common::proto::dht_p2p::DhtResponse;
use common::proto::mls_wire::KeyPackageFetchOutcome;
use common::proto::mls_wire::KeyPackageFetchReq;
use common::proto::mls_wire::KeyPackageFetchResp;
use common::proto::mls_wire::KeyPackagePublishOutcome;
use common::proto::mls_wire::KeyPackagePublishReq;
use common::proto::mls_wire::KeyPackagePublishResp;
use common::proto::mls_wire::KeyPackageRecord;
use common::proto::mls_wire::key_package_stash_prefix;
use common::quic::id::NodeId;

use crate::dht::Dht;
use crate::dht::config::FORWARD_TIMEOUT_MS;
use crate::dht::config::write_quorum;
use crate::dht::handler::handle_dht_request;
use crate::dht::rpc::ask_homes;
use crate::dht::rpc::rpc;

pub(crate) struct KpPublishQuorum {
    pub homes_succeeded: u8,
    pub quorum_met:      bool,
}

pub(crate) struct KpFetchResult {
    pub unavailable: bool,
    pub records: Vec<KeyPackageRecord>,
    pub remaining: u32,
}

pub(crate) async fn originate_publish(
    dht: &Arc<Dht>, device: DeviceAuth, records: Vec<KeyPackageRecord>, timestamp: u64,
    sig: [u8; 64],
) -> KpPublishQuorum {
    let ipk = device.ipk.0;
    let req = DhtRequest::KeyPackagePublish(KeyPackagePublishReq {
        ipk: ipk.into(),
        records,
        device,
        timestamp,
        sig: sig.into(),
    });
    let target = NodeId::from_bytes(key_package_stash_prefix(&ipk));
    let (asked, replies) = ask_homes(dht, &target, req).await;
    let succeeded = replies
        .iter()
        .filter(|(_, reply)| {
            matches!(
                reply,
                DhtResponse::KeyPackagePublish(KeyPackagePublishResp {
                    outcome: KeyPackagePublishOutcome::Stored,
                })
            )
        })
        .count();
    KpPublishQuorum {
        homes_succeeded: succeeded as u8,
        quorum_met:      succeeded >= write_quorum(asked.len()),
    }
}

pub(crate) async fn originate_fetch(
    dht: &Arc<Dht>, target_ipk: [u8; 32], now_ms: u64,
) -> KpFetchResult {
    let target = NodeId::from_bytes(key_package_stash_prefix(&target_ipk));
    let (peers, is_home) = crate::dht::routing::homes(dht, &target);
    let req = DhtRequest::KeyPackageFetch(KeyPackageFetchReq {
        target_ipk: target_ipk.into(),
        requester_relay_id: dht.node_id,
        timestamp: now_ms,
    });

    let listed = crate::dht::device_list::fetch(dht.clone(), target_ipk).await;
    let mut found = KpFetchResult { unavailable: false, records: Vec::new(), remaining: 0 };
    // `None` is this relay, asked first through its own dispatcher.
    for home in is_home.then_some(None).into_iter().chain(peers.iter().map(Some)) {
        let reply = match home {
            None => Some(handle_dht_request(dht, Box::new(req.clone()), dht.node_id).await),
            Some(peer) => rpc(dht, peer, &req, FORWARD_TIMEOUT_MS).await,
        };
        match reply {
            Some(DhtResponse::KeyPackageFetch(KeyPackageFetchResp {
                outcome: KeyPackageFetchOutcome::Found(f),
            })) => {
                found.remaining = f.remaining;
                let held = |records: &[KeyPackageRecord], id| records.iter().any(|r| r.device.device_id == id);
                for record in f.records {
                    if !held(&found.records, record.device.device_id)
                        && listed.as_ref().is_none_or(|l| l.lists(&record.device))
                    {
                        found.records.push(record);
                    }
                }
                if listed.as_ref().is_none_or(|l| l.devices.iter().all(|d| held(&found.records, d.device_id))) {
                    break;
                }
            },
            Some(DhtResponse::KeyPackageFetch(KeyPackageFetchResp {
                outcome: KeyPackageFetchOutcome::NoStash | KeyPackageFetchOutcome::NotOwner,
            })) => {},
            _ => found.unavailable = true,
        }
    }
    found.unavailable &= found.records.is_empty();
    found
}
