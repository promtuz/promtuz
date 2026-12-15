use anyhow::Result;
use common::debug;
use common::proto::Sender;
use common::proto::client_rel::QueryP;
use common::proto::device::DeviceList;
use common::proto::client_rel::QueryResultP;
use common::proto::client_rel::SRelayPacket;
use common::proto::dht_p2p::PushPseudonymPublish;
use quinn::SendStream;

use crate::quic::handler::client::ClientCtxHandle;
use crate::quic::handler::client::events::spawn_tied;

pub(super) async fn handle_misc(
    packet: QueryP, ctx: ClientCtxHandle, tx: &mut SendStream,
) -> Result<()> {
    use QueryP::*;
    use SRelayPacket::*;

    match packet {
        PubAddress => {
            let addr = ctx.conn.remote_address();

            use QueryResultP::*;

            QueryResult(PubAddress { addr }).send(tx).await.map_err(|e| e.into())
        },
    }
}

pub(super) async fn handle_turn_credentials(ctx: ClientCtxHandle, tx: &mut SendStream) -> Result<()> {
    let creds = ctx
        .relay
        .turn
        .as_ref()
        .map(|t| t.credentials(&ctx.ipk.to_bytes(), common::utils::now_ms()));
    SRelayPacket::TurnCredentials(creds).send(tx).await.map_err(|e| e.into())
}

/// The pseudonym survives disconnect: an offline device is exactly the one to wake.
pub(super) async fn handle_register_push(
    pseudonym: [u8; 32], timestamp: u64, sig: [u8; 64], ctx: ClientCtxHandle,
) -> Result<()> {
    if ctx.limits.register_push.check().is_err() {
        return Ok(());
    }
    let ipk = ctx.ipk.to_bytes();
    let publish = PushPseudonymPublish {
        user_ipk: ipk.into(),
        device: ctx.device,
        pseudonym: pseudonym.into(),
        timestamp,
        user_sig: sig.into(),
    };
    if !crate::dht::push_replication::valid_publish(&publish, common::utils::now_ms()) {
        return Ok(());
    }
    let store = ctx.relay.store.clone();
    let device = ctx.device.device_id;
    tokio::task::spawn_blocking(move || store.put_push_pseudonym(&ipk, device, &pseudonym)).await??;
    if let Some(dht) = ctx.relay.dht.clone() {
        spawn_tied(&ctx.cancel, crate::dht::push_replication::replicate_to_homes(dht, publish));
    }
    debug!("client({}) registered push-pseudonym", ctx.conn.remote_address());
    Ok(())
}

/// Only the session's own list: anyone can forward a signed list, but a relay should not be a
/// free write path for strangers' records.
pub(super) async fn handle_publish_device_list(
    list: DeviceList, ctx: ClientCtxHandle, tx: &mut SendStream,
) -> Result<()> {
    let accepted = if list.ipk.0 != ctx.ipk.to_bytes() || ctx.limits.profile_write.check().is_err() {
        false
    } else {
        match ctx.relay.dht.clone() {
            Some(dht) => crate::dht::device_list::publish(dht, list).await,
            None => {
                let store = ctx.relay.store.clone();
                let clients = ctx.relay.clients.clone();
                tokio::task::spawn_blocking(move || {
                    crate::dht::device_list::keep(&store, Some(&clients), &list)
                })
                .await?
            },
        }
    };
    SRelayPacket::DeviceListAck { accepted }.send(tx).await.map_err(Into::into)
}

pub(super) async fn handle_fetch_device_list(
    ipk: [u8; 32], ctx: ClientCtxHandle, tx: &mut SendStream,
) -> Result<()> {
    let list = if ctx.limits.profile_read.check().is_err() {
        None
    } else {
        match ctx.relay.dht.clone() {
            Some(dht) => crate::dht::device_list::fetch(dht, ipk).await,
            None => ctx.relay.store.device_list(&ipk),
        }
    };
    SRelayPacket::DeviceList(list).send(tx).await.map_err(Into::into)
}

/// Charged to the account here, where it is authenticated; homes only cap each peer relay.
pub(super) async fn handle_put_tree_chunk(chunk: Vec<u8>, ctx: ClientCtxHandle, tx: &mut SendStream) -> Result<()> {
    let now = common::utils::now_ms();
    let (who, len) = (ctx.ipk.to_bytes(), chunk.len() as u64);
    let store = ctx.relay.store.clone();
    let charged = chunk.len() <= common::proto::mls_wire::MAX_TREE_CHUNK
        && store.trees.spend(who, len, crate::storage::trees::MAX_ACCOUNT_BYTES_PER_DAY, now);
    let stored = charged
        && match ctx.relay.dht.clone() {
            Some(dht) => crate::dht::tree::put(&dht, chunk, now).await,
            None => {
                let local = store.clone();
                tokio::task::spawn_blocking(move || local.trees.put(&chunk, now, now)).await?.unwrap_or(false)
                    && store.persist_barrier().wait().await.is_ok()
            },
        };
    if charged && !stored {
        store.trees.refund(who, len);
    }
    SRelayPacket::TreeChunkStored { stored }.send(tx).await.map_err(Into::into)
}

pub(super) async fn handle_get_tree_chunk(hash: [u8; 32], ctx: ClientCtxHandle, tx: &mut SendStream) -> Result<()> {
    let chunk = if ctx.limits.tree_get.check().is_err() {
        None
    } else {
        match ctx.relay.dht.clone() {
            Some(dht) => crate::dht::tree::get(&dht, hash).await,
            None => {
                let store = ctx.relay.store.clone();
                tokio::task::spawn_blocking(move || store.trees.get(&hash, common::utils::now_ms()).ok().flatten())
                    .await
                    .ok()
                    .flatten()
            },
        }
    };
    SRelayPacket::TreeChunk(chunk.map(Into::into)).send(tx).await.map_err(Into::into)
}
