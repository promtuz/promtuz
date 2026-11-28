//! Contact cards grant discovery, never pairing. Any of the owner's devices can make one.
use crate::data::identity::Identity;
use anyhow::{Result, anyhow, ensure};
use common::proto::device::DeviceAuth;
use common::types::bytes::Bytes;
use common::types::bytes::fixed;
use ed25519_dalek::{Signer, SigningKey};

use crate::data::device::ThisDevice;
use hpke_rs::{Hpke, HpkeKeyPair, Mode};
use hpke_rs_crypto::types::{AeadAlgorithm, KdfAlgorithm, KemAlgorithm};
use hpke_rs_rust_crypto::HpkeRustCrypto;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

const CARD_DOMAIN: &[u8] = b"promtuz-contact-card-v2";

#[derive(Serialize, Deserialize, Clone)]
pub(crate) struct Card {
    pub ipk: [u8; 32],
    pub name: String,
    pub device: DeviceAuth,
    pub signature: Bytes<64>,
}
pub(crate) fn hpke() -> Hpke<HpkeRustCrypto> {
    Hpke::new(
        Mode::Base,
        KemAlgorithm::DhKem25519,
        KdfAlgorithm::HkdfSha256,
        AeadAlgorithm::ChaCha20Poly1305,
    )
}
pub(crate) fn derive_keys(signing: &SigningKey, domain: &[u8]) -> Result<HpkeKeyPair> {
    let seed = Zeroizing::new(signing.to_bytes());
    let mut ikm = Zeroizing::new([0u8; 32]);
    hkdf::Hkdf::<sha2::Sha256>::new(None, seed.as_ref())
        .expand(domain, ikm.as_mut())
        .map_err(|_| anyhow!("key derivation"))?;
    hpke().derive_key_pair(ikm.as_ref()).map_err(|e| anyhow!("request key: {e:?}"))
}
fn card_input(ipk: &[u8; 32], name: &str) -> Result<Vec<u8>> {
    let mut bytes = CARD_DOMAIN.to_vec();
    bytes.extend(postcard::to_allocvec(&(ipk, name))?);
    Ok(bytes)
}
pub(crate) fn make_card(device: &ThisDevice, name: String) -> Result<Vec<u8>> {
    let ipk = device.ipk();
    let signature = Bytes(device.sign(&card_input(&ipk, &name)?).to_bytes());
    Ok(postcard::to_allocvec(&Card { ipk, name, device: device.auth, signature })?)
}
pub(crate) fn own_card() -> Result<Vec<u8>> {
    let me = Identity::get().ok_or_else(|| anyhow!("no identity"))?;
    make_card(&ThisDevice::for_ipk(&me.ipk())?, me.name())
}
pub(crate) fn verify_card(bytes: &[u8]) -> Result<Card> {
    ensure!(bytes.len() <= 512, "card too large");
    let card: Card = postcard::from_bytes(bytes)?;
    ensure!(!card.name.trim().is_empty() && card.name.chars().count() <= 32, "invalid name");
    let input = card_input(&card.ipk, &card.name)?;
    card.device.verify_for(&card.ipk, &input, &card.signature.0)?;
    Ok(card)
}
#[derive(uniffi::Record)]
pub struct ContactCardPreview {
    pub ipk: Vec<u8>,
    pub name: String,
    pub already_contact: bool,
}
#[uniffi::export]
pub fn contact_card(ipk: Vec<u8>) -> Result<Vec<u8>, crate::platform::CoreError> {
    let who = fixed::<32>(&ipk, "ipk")?;
    if Identity::get().is_some_and(|i| i.ipk() == who) {
        return own_card().map_err(Into::into);
    }
    crate::data::peer_profile::get(&who)
        .map(|p| p.card)
        .filter(|b| !b.is_empty())
        .ok_or_else(|| anyhow!("This contact hasn't shared a contact card yet").into())
}
#[uniffi::export]
pub fn preview_contact_card(
    bytes: Vec<u8>,
) -> Result<ContactCardPreview, crate::platform::CoreError> {
    let c = verify_card(&bytes)?;
    Ok(ContactCardPreview {
        ipk: c.ipk.to_vec(),
        name: c.name,
        already_contact: crate::data::contact::Contact::is_paired(&c.ipk),
    })
}

/// The direct chat with a card's owner, named from the card until their profile arrives.
/// Opening it sends nothing; our first message to them is the request.
#[uniffi::export]
pub fn chat_from_card(bytes: Vec<u8>) -> Result<Vec<u8>, crate::platform::CoreError> {
    let result = (|| -> Result<_> {
        let card = verify_card(&bytes)?;
        ensure!(Identity::get().is_none_or(|me| me.ipk() != card.ipk), "This is your own contact card");
        crate::data::peer_name::put(&card.ipk, &card.name)?;
        Ok(crate::data::conversation::Conversation::for_peer(&card.ipk)?.to_vec())
    })();
    result.map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_is_its_owners_and_names_whom_they_chose() {
        let (isk, key) = (SigningKey::from_bytes(&[4; 32]), SigningKey::from_bytes(&[5; 32]));
        let pk = key.verifying_key().to_bytes();
        let device = ThisDevice::from_parts(DeviceAuth::certify(&isk, 2, pk, pk), key);
        let original = make_card(&device, "Owner".into()).unwrap();
        let mut card = verify_card(&original).unwrap();
        card.name = "Impersonator".into();
        assert!(verify_card(&postcard::to_allocvec(&card).unwrap()).is_err());
        let mut card = verify_card(&original).unwrap();
        card.ipk = [6; 32];
        assert!(verify_card(&postcard::to_allocvec(&card).unwrap()).is_err());
    }
}
