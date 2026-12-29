//! Identity exports: enrollment + QR invite pairing.

use common::proto::mls_wire::Invite;
use common::proto::mls_wire::PairingP;
use common::proto::pack::Packer;
use common::proto::pack::Unpacker;
use common::utils::now_ms;
use serde::Deserialize;
use serde::Serialize;

use crate::account::identity::Identity;
use crate::messaging;
use crate::people::contact::Contact;
use crate::platform::CoreError;
use crate::state::core;

/// Identity QR payload, postcard-encoded. The bearer [`Invite`] authorizes the scanner to pair.
#[derive(Serialize, Deserialize, Debug)]
pub struct IdentityQr {
    pub ipk: [u8; 32],
    pub name: String,
    pub invite: Invite,
}

#[uniffi::export]
pub fn enroll(name: String) -> Result<(), CoreError> {
    Identity::create(&name)?;
    Ok(())
}

/// True once our KeyPackage is on a quorum of homes, so a QR shared now can be paired with.
#[uniffi::export]
pub fn kp_publish_ready() -> bool {
    crate::devices::key_packages::kp_publish_ready()
}

/// Whoever scans it may add us until the invite expires after 10 minutes. Several scanners can use
/// one QR, and minting needs no relay.
#[uniffi::export]
pub fn make_invite_qr() -> Result<Vec<u8>, CoreError> {
    let identity =
        Identity::get().ok_or_else(|| CoreError::Internal { msg: "no identity".into() })?;
    let invite = Identity::mint_invite()?;
    let qr = IdentityQr { ipk: identity.ipk(), name: identity.name(), invite };
    qr.ser().map_err(|e| CoreError::Internal { msg: format!("qr encode: {e}") })
}

/// Pairs in the background; the `Result` only reports a malformed QR or a missing identity.
#[uniffi::export]
pub fn pair_from_qr(qr_bytes: Vec<u8>) -> Result<(), CoreError> {
    let qr = IdentityQr::deser(&qr_bytes)
        .map_err(|e| CoreError::Internal { msg: format!("bad qr: {e}") })?;
    let me = Identity::get().ok_or_else(|| CoreError::Internal { msg: "no identity".into() })?;
    if qr.ipk == me.ipk() {
        return Err(CoreError::Internal { msg: "cannot pair with yourself".into() });
    }
    // Adding someone hidden sends and saves nothing, so it fails like any unreachable add.
    if crate::locked::hidden::chat_with(&qr.ipk).is_some() {
        return Ok(());
    }
    let pairing = PairingP { invite: qr.invite, sender_name: me.name() };

    // `pair` saves the contact only once the Welcome is out, so an unreachable peer leaves no row.
    let (to, peer_name) = (qr.ipk, qr.name);
    // Held by an earlier try that is still going. A second one would make a second group.
    let Some(held) = messaging::session::pairing_guard(&to) else { return Ok(()) };
    core().spawn(async move {
        if let Err(e) = messaging::welcome::pair(to, peer_name, pairing, Some(held)).await {
            log::error!("PAIR: {e}");
        }
    });
    Ok(())
}

#[derive(uniffi::Record)]
pub struct InvitePreview {
    pub ipk: Vec<u8>,
    pub name: String,
    pub already_contact: bool,
    pub expired: bool,
    /// Unix ms, for a live countdown.
    pub expiry_ms: u64,
}

/// Decodes an invite for the confirmation sheet without pairing.
#[uniffi::export]
pub fn preview_invite(qr_bytes: Vec<u8>) -> Result<InvitePreview, CoreError> {
    let qr = IdentityQr::deser(&qr_bytes)
        .map_err(|e| CoreError::Internal { msg: format!("bad invite: {e}") })?;
    let now_ms = now_ms();
    Ok(InvitePreview {
        ipk: qr.ipk.to_vec(),
        name: qr.name.chars().take(32).collect(),
        already_contact: Contact::exists(&qr.ipk),
        expired: qr.invite.expiry_ms < now_ms,
        expiry_ms: qr.invite.expiry_ms,
    })
}
