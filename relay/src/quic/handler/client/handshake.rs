use anyhow::Result;
use anyhow::bail;
use common::crypto::get_nonce;
use common::proto::device::DeviceAuth;
use common::proto::Sender;
use common::proto::client_rel::CHandshakePacket;
use common::proto::client_rel::SHandshakePacket;
use common::proto::client_rel::client_auth_message;
use common::quic::client_auth_binding;
use common::proto::client_rel::ServerHandshakeResultP;
use common::proto::pack::Unpacker;
use common::quic::CloseReason;
use quinn::Connection;

use crate::relay::RelayRef;

/// A signed-in device, or a link stream for [`super::link::serve`].
pub(super) enum Handshake {
    Session(DeviceAuth),
    Link { rendezvous: [u8; 32], join: bool, tx: quinn::SendStream, rx: quinn::RecvStream },
}

pub(super) async fn handle_handshake(
    relay: RelayRef, conn: &Connection,
) -> Result<Handshake, anyhow::Error> {
    use CHandshakePacket::*;
    use SHandshakePacket::*;

    let order_mismatch =
        HandshakeResult(ServerHandshakeResultP::Reject { reason: "Packet Order Mismatch".into() });

    let (mut tx, mut rx) = conn.accept_bi().await?;

    let device = match CHandshakePacket::unpack(&mut rx).await? {
        Hello { device } => device,
        Link { rendezvous, join } => {
            return Ok(Handshake::Link { rendezvous: rendezvous.0, join, tx, rx });
        },
        Proof { .. } => {
            order_mismatch.send(&mut tx).await.err();
            bail!("Packet Mismatch");
        },
    };

    let nonce = get_nonce::<32>().into();

    SHandshakePacket::Challenge { nonce }.send(&mut tx).await?;

    let Proof { sig } = CHandshakePacket::unpack(&mut rx).await? else {
        order_mismatch.send(&mut tx).await.err();
        bail!("Packet Mismatch");
    };

    let ipk_bytes = device.ipk.0;
    let proof = client_auth_message(&nonce, &client_auth_binding(conn)?);
    let verified = device.verify(&proof, &sig);
    // Checked only after the proof, so a stranger cannot make this relay fan out.
    // ponytail: a non-holder asks the homes on every handshake; a removed device's open session
    // here lasts until it reconnects, and its siblings still get every message through the homes.
    let listed = !verified
        || match relay.dht.as_ref() {
            Some(dht) => crate::dht::device_list::listed(dht, &device).await,
            None => crate::storage::listed_here(&relay.store, &device),
        };
    if !verified || !listed {
        let reason = if listed { "Invalid Signature" } else { "Device Removed" };
        HandshakeResult(ServerHandshakeResultP::Reject { reason: reason.into() })
            .send(&mut tx)
            .await
            .err();
        bail!(
            "client({}) failed auth for ipk({}) device {}",
            conn.remote_address(),
            hex::encode(&ipk_bytes[..4]),
            device.device_id
        );
    }

    // The client binds its welcome fetch/ack signatures to this NodeId.
    let relay_node_id = Some(common::types::bytes::Bytes(*relay.node_id.as_bytes()));
    HandshakeResult(ServerHandshakeResultP::Accept {
        timestamp: common::utils::now_secs(),
        relay_node_id,
        assist: relay.assist_enabled,
        turn_port: relay.turn.as_ref().map(|t| t.port),
    })
    .send(&mut tx)
    .await?;
    _ = tx.finish();

    // Last connection wins: a dead app sends no FIN, so rejecting would lock the user out until
    // the stale entry idles out. The loser's `stable_id`-guarded cleanup spares the new entry.
    {
        let mut clients = relay.clients.write();
        if let Some(existing) = clients.insert(ipk_bytes, device.device_id, conn.clone()) {
            if existing.close_reason().is_none() {
                CloseReason::Reconnecting.close(&existing);
            }
            // A replacement connection starts idle, including a background push wake.
            // ponytail: activity is per identity, so this also idles a sibling that was active
            // until its next assertion; key it by device if that shows.
            relay.active_clients.write().remove(&ipk_bytes);
        }
    }
    // A list that removed this device may have landed between the check and the insert.
    if !crate::storage::listed_here(&relay.store, &device) {
        relay.clients.write().remove_if_same(&ipk_bytes, device.device_id, &conn);
        CloseReason::Reconnecting.close(&conn);
        bail!("device {} was removed during its handshake", device.device_id);
    }

    Ok(Handshake::Session(device))
}
