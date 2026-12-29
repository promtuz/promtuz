//! Each field is sealed with its own symmetric key. The owner hands the key to readers inside their
//! post-quantum pair chat and replaces it when someone leaves the audience.
use anyhow::{Result, anyhow, ensure};
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use common::{crypto::get_nonce, proto::device::DeviceAuth, proto::profile::*};
use ed25519_dalek::{Signer, SigningKey};

/// What the store compares, so it can gate reads without learning the key.
pub(crate) fn access(key: &[u8; 32]) -> [u8; 32] {
    blake3::derive_key("promtuz 2026-12 profile access", key)
}

pub(super) fn seal(
    device: &DeviceAuth, signing: &SigningKey, field: Field, object: [u8; 32], version: u64, plain: &[u8],
    key: &[u8; 32],
) -> Result<Value> {
    let mut value = Value {
        owner: device.ipk,
        object: object.into(),
        field,
        version,
        access: access(key).into(),
        ciphertext: vec![].into(),
        device: *device,
        signature: [0; 64].into(),
    };
    let nonce = get_nonce::<24>();
    let ct = XChaCha20Poly1305::new(key.into())
        .encrypt(&XNonce::from(nonce), Payload { msg: plain, aad: &value.context() })
        .map_err(|_| anyhow!("profile encryption failed"))?;
    value.ciphertext = [nonce.as_slice(), &ct].concat().into();
    value.signature = signing.sign(&value.input()).to_bytes().into();
    Ok(value)
}

pub(super) fn verify(value: &Value, owner: &[u8; 32], field: Field) -> Result<()> {
    ensure!(
        value.owner.0 == *owner
            && value.field == field
            && value.version > 0
            && value.version <= i64::MAX as u64
            && value.ciphertext.len() <= MAX_CIPHERTEXT,
        "invalid profile value"
    );
    ensure!(value.signed(), "profile signature invalid");
    Ok(())
}

pub(super) fn open(value: &Value, key: &[u8; 32]) -> Result<Vec<u8>> {
    ensure!(value.access.0 == access(key), "sealed under another key");
    ensure!(value.ciphertext.len() >= 40, "invalid profile ciphertext");
    let (nonce, ct) = value.ciphertext.split_at(24);
    XChaCha20Poly1305::new(key.into())
        .decrypt(&XNonce::try_from(nonce).expect("24-byte nonce"), Payload { msg: ct, aad: &value.context() })
        .map_err(|_| anyhow!("profile decryption failed"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keys_bind_field_owner_and_contents() {
        let owner = SigningKey::from_bytes(&[1; 32]);
        let pk = owner.verifying_key().to_bytes();
        let device = DeviceAuth::certify(&owner, 1, pk, pk);
        let (old, new) = ([7; 32], [8; 32]);
        let first = seal(&device, &owner, Field::Name, [4; 32], 1, b"old", &old).unwrap();
        verify(&first, &pk, Field::Name).unwrap();
        assert_eq!(open(&first, &old).unwrap(), b"old");
        let second = seal(&device, &owner, Field::Name, [4; 32], 2, b"new", &new).unwrap();
        assert!(open(&second, &old).is_err(), "a replaced key can't read the new value");
        assert_eq!(open(&second, &new).unwrap(), b"new");
        let mut moved = second.clone();
        moved.field = Field::Bio;
        assert!(verify(&moved, &pk, Field::Bio).is_err() && open(&moved, &new).is_err());
        let mut tampered = second.clone();
        tampered.ciphertext[25] ^= 1;
        assert!(verify(&tampered, &pk, Field::Name).is_err() && open(&tampered, &new).is_err());
        assert!(verify(&second, &[9; 32], Field::Name).is_err(), "someone else's profile");
    }
}
