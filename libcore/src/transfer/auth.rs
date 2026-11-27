//! First-frame mutual IPK pin on every transfer stream: the TLS key is a device's, and the device's
//! certificate shows the IPK vouches for it. Serving authorizes per file.

use anyhow::Result;
use anyhow::bail;

use crate::quic::peer_config::extract_peer_tls_pubkey;
use crate::transfer::wire;

pub fn local_auth() -> Result<wire::Auth> {
    let device = crate::data::device::ThisDevice::get()?.auth;
    Ok(wire::Auth { ipk: device.ipk.0, tls_pub: device.tls_pk.0, device })
}

/// Requiring this connection's own TLS key makes a captured Auth fail on any other connection.
/// Contact status is not identity: group members transfer without pairing.
pub fn verify_auth(a: &wire::Auth, expected: [u8; 32], conn_tls_pub: [u8; 32]) -> Result<()> {
    if a.ipk != expected {
        bail!("peer ipk mismatch");
    }
    if a.tls_pub != conn_tls_pub {
        bail!("tls_pub is not the connection's cert key");
    }
    if a.device.ipk.0 != a.ipk || a.device.tls_pk.0 != a.tls_pub || !a.device.cert_valid() {
        bail!("the device certificate does not vouch for this key");
    }
    Ok(())
}

#[derive(Debug, thiserror::Error)]
#[error("transfer authentication failed: {0}")]
pub(crate) struct AuthenticationFailed(pub(crate) String);

/// `link`'s device came from its offer, so its certificate must name the same device.
pub async fn exchange_on(
    link: &crate::p2p::PeerLink, s: &mut quinn::SendStream, r: &mut quinn::RecvStream, local: &wire::Auth,
) -> Result<common::proto::device::DeviceAuth> {
    let device = exchange(&link.conn, s, r, link.ipk, local).await?;
    if device.device_id != link.device {
        bail!(AuthenticationFailed("the link was offered by another device".into()));
    }
    Ok(device)
}

pub async fn exchange(
    conn: &quinn::Connection, s: &mut quinn::SendStream, r: &mut quinn::RecvStream,
    expected: [u8; 32], local: &wire::Auth,
) -> Result<common::proto::device::DeviceAuth> {
    wire::write_frame(s, local).await?;
    let peer: wire::Auth = wire::read_frame_limited(r, wire::AUTH_FRAME_LIMIT).await?;
    let conn_tls_pub = extract_peer_tls_pubkey(conn)
        .ok_or_else(|| AuthenticationFailed("no verifiable peer cert".into()))?;
    verify_auth(&peer, expected, conn_tls_pub)
        .map_err(|e| AuthenticationFailed(e.to_string()))?;
    Ok(peer.device)
}

#[cfg(test)]
mod tests {
    use ed25519_dalek::SigningKey;

    use super::*;
    use crate::test_support::transfer::identity;

    #[test]
    fn a_binding_authenticates_only_its_identity_on_the_connection_that_presented_its_key() {
        let auth = identity(31);
        let other_key = SigningKey::from_bytes(&[39; 32]).verifying_key().to_bytes();
        let swapped = wire::Auth { tls_pub: other_key, ..auth.clone() };
        let mut uncertified = auth.clone();
        uncertified.device.cert = [0; 64].into();
        let cases = [
            (&auth, auth.ipk, auth.tls_pub, true, "valid, and no contact row is needed"),
            (&auth, [9; 32], auth.tls_pub, false, "not the identity this link expects"),
            (&auth, auth.ipk, [0xee; 32], false, "captured, replayed on another connection"),
            (&swapped, auth.ipk, other_key, false, "certified for another key"),
            (&uncertified, auth.ipk, auth.tls_pub, false, "a certificate the identity never signed"),
        ];
        for (auth, expected, conn_key, ok, why) in cases {
            assert_eq!(verify_auth(auth, expected, conn_key).is_ok(), ok, "{why}");
        }
    }
}
