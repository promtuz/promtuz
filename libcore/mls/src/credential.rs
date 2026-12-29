//! What ties an MLS leaf to a device of a promtuz identity. The credential is
//! `DeviceAuth ‖ Sig_device(DOMAIN ‖ leaf signature key)`: the identity certified the device, and
//! the device chose this leaf key. Self-contained, so a joiner validates a whole tree without
//! fetching anyone's device list. Whether the device is still listed is checked separately.

use common::proto::device::DeviceAuth;
use common::proto::device::DeviceId;
use ed25519_dalek::Signer as _;
use ed25519_dalek::SigningKey;
use openmls::prelude::BasicCredential;
use openmls::prelude::Credential;
use openmls::prelude::LeafNode;
use openmls::prelude::Member;

const DOMAIN: &[u8] = b"promtuz-mls-leaf-v2";
const LEN: usize = DeviceAuth::LEN + 64;

fn binding_input(leaf_signature_key: &[u8]) -> Vec<u8> {
    [DOMAIN, leaf_signature_key].concat()
}

pub fn bound_credential(
    auth: &DeviceAuth, device_key: &SigningKey, leaf_signature_key: &[u8],
) -> BasicCredential {
    let sig = device_key.sign(&binding_input(leaf_signature_key));
    let mut bytes = Vec::with_capacity(LEN);
    bytes.extend_from_slice(&auth.to_bytes());
    bytes.extend_from_slice(&sig.to_bytes());
    BasicCredential::new(bytes)
}

/// `None` unless the device is cert-valid and signed for this leaf key.
pub(crate) fn leaf_device(credential: &Credential, leaf_signature_key: &[u8]) -> Option<DeviceAuth> {
    let bytes = credential.serialized_content();
    if bytes.len() != LEN {
        return None;
    }
    let auth = DeviceAuth::from_bytes(&bytes[..DeviceAuth::LEN])?;
    let sig = bytes[DeviceAuth::LEN..].try_into().ok()?;
    auth.verify(&binding_input(leaf_signature_key), sig).then_some(auth)
}

pub(crate) fn member_device(m: &Member) -> Option<DeviceAuth> {
    leaf_device(&m.credential, &m.signature_key)
}

pub fn member_ipk(m: &Member) -> Option<[u8; 32]> {
    member_device(m).map(|a| a.ipk.0)
}

pub fn leaf_node_device(leaf: &LeafNode) -> Option<DeviceAuth> {
    leaf_device(leaf.credential(), leaf.signature_key().as_slice())
}

pub(crate) fn leaf_node_ipk(leaf: &LeafNode) -> Option<[u8; 32]> {
    leaf_node_device(leaf).map(|a| a.ipk.0)
}

/// Which device of which identity a leaf belongs to.
pub fn member_who(m: &Member) -> Option<([u8; 32], DeviceId)> {
    member_device(m).map(|a| (a.ipk.0, a.device_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(isk: &SigningKey, id: DeviceId, key: &SigningKey) -> DeviceAuth {
        let pk = key.verifying_key().to_bytes();
        DeviceAuth::certify(isk, id, pk, pk)
    }

    /// A leaf is someone's only through a device their identity certified, signing that leaf key.
    #[test]
    fn a_leaf_is_a_certified_device_of_its_identity() {
        let (alice, mallory) = (SigningKey::from_bytes(&[1; 32]), SigningKey::from_bytes(&[2; 32]));
        let laptop = SigningKey::from_bytes(&[3; 32]);
        let leaf = [7; 32];
        let auth = device(&alice, 2, &laptop);
        let bound: Credential = bound_credential(&auth, &laptop, &leaf).into();
        assert_eq!(leaf_device(&bound, &leaf), Some(auth));
        assert_eq!(leaf_device(&bound, &[8; 32]), None, "another leaf key");

        let mut claimed = device(&mallory, 2, &laptop);
        claimed.ipk = auth.ipk;
        let forged: Credential = bound_credential(&claimed, &laptop, &leaf).into();
        assert_eq!(leaf_device(&forged, &leaf), None, "a cert Alice never signed");
        let stolen: Credential = bound_credential(&auth, &mallory, &leaf).into();
        assert_eq!(leaf_device(&stolen, &leaf), None, "Alice's cert without her device key");
    }
}
