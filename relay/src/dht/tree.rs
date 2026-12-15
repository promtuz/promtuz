//! Tree chunks at their homes, the K nodes closest to `BLAKE3("tree:" || hash)`.

use std::sync::Arc;

use common::proto::dht_p2p::{DhtRequest, DhtResponse};
use common::quic::id::NodeId;
use common::utils::now_ms;

use super::Dht;
use super::config::{FORWARD_TIMEOUT_MS, write_quorum};
use super::rpc::ask_homes;
use crate::storage::trees::{MAX_PEER_BYTES_PER_DAY, chunk_hash};

pub(crate) fn target(hash: &[u8; 32]) -> NodeId {
    NodeId::new([b"tree:".as_slice(), hash].concat())
}

/// This relay's own dispatch is exempt from the per-peer quota; its clients were charged already.
pub(crate) async fn handle_put(dht: &Arc<Dht>, chunk: Vec<u8>, first_put_ms: u64, peer: NodeId) -> bool {
    let now = now_ms();
    if !super::routing::homes(dht, &target(&chunk_hash(&chunk))).1 {
        return false;
    }
    let len = chunk.len() as u64;
    let charged = peer != dht.node_id;
    if charged && !dht.store.trees.spend(*peer.as_bytes(), len, MAX_PEER_BYTES_PER_DAY, now) {
        return false;
    }
    let store = dht.store.clone();
    let stored = tokio::task::spawn_blocking(move || store.trees.put(&chunk, first_put_ms, now))
        .await
        .map_err(anyhow::Error::from)
        .and_then(|r| r)
        .unwrap_or_else(|e| {
            common::warn!("TREE: put failed: {e}");
            false
        })
        && dht.store.persist_barrier().wait().await.is_ok();
    if charged && !stored {
        dht.store.trees.refund(*peer.as_bytes(), len);
    }
    stored
}

pub(crate) async fn handle_get(dht: &Arc<Dht>, hash: [u8; 32]) -> Option<Vec<u8>> {
    let store = dht.store.clone();
    tokio::task::spawn_blocking(move || store.trees.get(&hash, now_ms()).ok().flatten()).await.ok().flatten()
}

/// Whether the homes met the write quorum.
pub(crate) async fn put(dht: &Arc<Dht>, chunk: Vec<u8>, first_put_ms: u64) -> bool {
    let target = target(&chunk_hash(&chunk));
    let req = DhtRequest::TreePut { chunk: chunk.into(), first_put_ms };
    let (asked, replies) = ask_homes(dht, &target, req).await;
    let stored = replies.iter().filter(|(_, r)| matches!(r, DhtResponse::TreePut { stored: true })).count();
    stored >= write_quorum(asked.len())
}

/// The first copy whose bytes hash to `hash`, asking one home at a time so a fetch moves the chunk
/// once rather than once per home.
pub(crate) async fn get(dht: &Arc<Dht>, hash: [u8; 32]) -> Option<Vec<u8>> {
    let (peers, is_home) = super::routing::homes(dht, &target(&hash));
    if is_home && let Some(chunk) = handle_get(dht, hash).await {
        return Some(chunk);
    }
    let req = DhtRequest::TreeGet { hash: hash.into() };
    for peer in peers {
        if let Some(DhtResponse::TreeGet { chunk: Some(chunk) }) = super::rpc::rpc(dht, &peer, &req, FORWARD_TIMEOUT_MS).await
            && chunk_hash(&chunk.0) == hash
        {
            return Some(chunk.0);
        }
    }
    None
}

/// Drops expired chunks, then hands those this relay is no longer a home for to their homes.
pub(crate) async fn migrate(dht: &Arc<Dht>, max: usize) {
    let now = now_ms();
    let store = dht.store.clone();
    let swept = tokio::task::spawn_blocking(move || store.trees.sweep(now)).await;
    if let Ok(Err(e)) = swept {
        common::warn!("TREE: sweep failed: {e}");
    }
    let scan = dht.clone();
    let Ok(drifted) = tokio::task::spawn_blocking(move || {
        scan.store.trees.drifted(max, now, |hash| super::routing::homes(&scan, &target(hash)).1)
    })
    .await
    else {
        return;
    };
    for (hash, first, chunk) in drifted {
        if put(dht, chunk, first).await
            && let Err(e) = dht.store.trees.remove(&hash)
        {
            common::warn!("TREE: migrated chunk not removed: {e}");
        }
    }
}
