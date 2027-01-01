//! Sticker references, signed manifests and gateway uploads. A pack's permanent token is shared
//! with its recipients; the gateway verifies signatures without it.

use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;

use crate::proto::pack::bounded_vec;
use crate::types::bytes::Bytes;

pub const STICKER_MAX_BYTES: usize = 256 * 1024;
/// A stored blob is nonce + ciphertext + tag around the sticker bytes.
pub const BLOB_MAX_BYTES: usize = STICKER_MAX_BYTES + 64;
pub const PACK_MAX_STICKERS: usize = 100;
pub const MAX_PACKS_PER_CREATOR: usize = 20;
/// Longest edge of a sticker, in pixels; the other edge fits inside it.
pub const STICKER_EDGE: u32 = 512;
pub const PACK_NAME_MAX: usize = 64;
pub const MANIFEST_MAX_BYTES: usize = 16 * 1024;

const MANIFEST_SIG_DOMAIN: &[u8] = b"promtuz-sticker-manifest-v1";
const MANIFEST_KEYS_SIG_DOMAIN: &[u8] = b"promtuz-sticker-manifest-keys-v1";
const BLOB_PUT_SIG_DOMAIN: &[u8] = b"promtuz-sticker-blob-v1";
pub const LABEL_NAME_MAX: usize = 40;

const DETAILS_SIG_DOMAIN: &[u8] = b"promtuz-sticker-details-v1";
const BLOB_KEY_DOMAIN: &[u8] = b"promtuz-sticker-key-v1";

/// The serialized layout is stored and fixed: pack 0..16, id 16..48, token 48..80.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StickerRef {
    pub pack: [u8; 16],
    /// `BLAKE3(plaintext)`: the fetch key's input and the integrity check.
    pub id: [u8; 32],
    pub token: [u8; 32],
    pub store: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestSticker {
    pub id: [u8; 32],
    pub width: u16,
    pub height: u16,
}

/// Encrypted under the pack token. `version` grows on every append, and a reader never goes back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub pack_id: [u8; 16],
    pub store_id: u16,
    pub creator: [u8; 32],
    pub version: u32,
    pub name: String,
    #[serde(deserialize_with = "bounded_vec::<_, _, PACK_MAX_STICKERS>")]
    pub stickers: Vec<ManifestSticker>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StickerLabel {
    pub id: [u8; 32],
    pub name: String,
    /// One after another, without spaces.
    pub emoji: String,
}

/// What a [`Manifest`] can't hold, sealed at `packs/<pack>/details`. Apps before 0.7.4 don't look
/// for it, and a pack they add to keeps the one of an earlier version.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackDetails {
    /// Of the manifest it was written for.
    pub version: u32,
    #[serde(deserialize_with = "bounded_vec::<_, _, PACK_MAX_STICKERS>")]
    pub labels: Vec<StickerLabel>,
}

/// At `packs/<pack>/manifest`. The gateway checks ownership and version without decrypting;
/// clients pin `creator` on install.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestEnvelope {
    pub pack_id: [u8; 16],
    pub store: u16,
    pub creator: Bytes<32>,
    pub device: crate::proto::device::DeviceAuth,
    pub version: u32,
    #[serde(deserialize_with = "bounded_vec::<_, _, MANIFEST_MAX_BYTES>")]
    pub manifest_blob: Vec<u8>,
    /// By a device of `creator` over [`manifest_signing_input`].
    pub sig: Bytes<64>,
}

/// One upload per bidirectional `client/N` stream.
/// Upload blobs before publishing the manifest that references them.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum StoreRequest {
    PutBlob {
        pack: [u8; 16],
        store: u16,
        /// [`blob_key`] of the sticker: the object name, opaque to the gateway.
        key: [u8; 32],
        creator: Bytes<32>,
        device: crate::proto::device::DeviceAuth,
        #[serde(deserialize_with = "bounded_vec::<_, _, BLOB_MAX_BYTES>")]
        bytes: Vec<u8>,
        /// By `device` over [`blob_put_signing_input`].
        sig: Bytes<64>,
    },
    /// Publish a roster. What it leaves out stays for messages that show it, and unreferenced
    /// uploads are eligible for cleanup.
    PutManifest {
        env: ManifestEnvelope,
        #[serde(deserialize_with = "bounded_vec::<_, _, PACK_MAX_STICKERS>")]
        keys: Vec<Bytes<32>>,
        /// By `env.device` over [`manifest_keys_signing_input`].
        #[serde(deserialize_with = "zero_if_absent")]
        sig: Bytes<64>,
    },
    /// After the manifest of that version. A gateway from before 0.7.4 can't read this.
    PutDetails {
        pack: [u8; 16],
        store: u16,
        version: u32,
        creator: Bytes<32>,
        device: crate::proto::device::DeviceAuth,
        #[serde(deserialize_with = "bounded_vec::<_, _, BLOB_MAX_BYTES>")]
        bytes: Vec<u8>,
        /// By `device` over [`details_signing_input`].
        sig: Bytes<64>,
    },
}

/// A saved upload may end before `sig`. It then reads as zeros, which never verify, and the app
/// signs it again before sending.
fn zero_if_absent<'de, D: Deserializer<'de>>(d: D) -> Result<Bytes<64>, D::Error> {
    Ok(Bytes::deserialize(d).unwrap_or(Bytes([0; 64])))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StoreReject {
    BadSignature,
    NotOwner,
    /// An older version, or different contents at the stored version.
    StaleVersion,
    TooLarge,
    QuotaExceeded,
    WrongStore,
    /// The backend refused or was unreachable; retry later.
    Unavailable,
    /// The pack exceeds its blob limit.
    PackFull,
    MissingBlob,
}

impl std::fmt::Display for StoreReject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StoreResponse {
    Ok,
    Rejected(StoreReject),
}

pub fn blob_key(token: &[u8; 32], id: &[u8; 32]) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(BLOB_KEY_DOMAIN);
    h.update(token);
    h.update(id);
    *h.finalize().as_bytes()
}

pub fn details_path(pack: &[u8; 16]) -> String {
    format!("packs/{}/details", hex::encode(pack))
}

pub fn manifest_path(pack: &[u8; 16]) -> String {
    format!("packs/{}/manifest", hex::encode(pack))
}

pub fn blob_path(pack: &[u8; 16], key: &[u8; 32]) -> String {
    format!("packs/{}/b/{}", hex::encode(pack), hex::encode(key))
}

/// Binds pack, store, version and the exact ciphertext, so a stored envelope can be neither
/// re-versioned nor given another blob.
pub fn manifest_signing_input(
    pack_id: &[u8; 16], store: u16, version: u32, manifest_blob: &[u8],
) -> Vec<u8> {
    [
        MANIFEST_SIG_DOMAIN,
        pack_id,
        &store.to_be_bytes(),
        &version.to_be_bytes(),
        blake3::hash(manifest_blob).as_bytes(),
    ]
    .concat()
}

/// Binds the blob keys to the envelope that publishes them, so a replayed envelope cannot name
/// other objects.
pub fn manifest_keys_signing_input(env: &ManifestEnvelope, keys: &[Bytes<32>]) -> Vec<u8> {
    let mut input = [
        MANIFEST_KEYS_SIG_DOMAIN,
        &env.pack_id,
        &env.store.to_be_bytes(),
        &env.version.to_be_bytes(),
        blake3::hash(&env.manifest_blob).as_bytes(),
    ]
    .concat();
    input.extend(keys.iter().flat_map(|k| k.0));
    input
}

/// Binds the blob's pack, store, object key and contents. Exact replays are safe.
pub fn blob_put_signing_input(
    pack_id: &[u8; 16], store: u16, key: &[u8; 32], bytes: &[u8],
) -> Vec<u8> {
    [BLOB_PUT_SIG_DOMAIN, pack_id, &store.to_be_bytes(), key, blake3::hash(bytes).as_bytes()]
        .concat()
}

pub fn details_signing_input(pack_id: &[u8; 16], store: u16, version: u32, bytes: &[u8]) -> Vec<u8> {
    [DETAILS_SIG_DOMAIN, pack_id, &store.to_be_bytes(), &version.to_be_bytes(), blake3::hash(bytes).as_bytes()].concat()
}

#[cfg(feature = "crypto")]
impl ManifestEnvelope {
    pub fn signed(
        device: &crate::proto::device::DeviceAuth, key: &ed25519_dalek::SigningKey,
        pack_id: [u8; 16], store: u16, version: u32, manifest_blob: Vec<u8>,
    ) -> Self {
        use ed25519_dalek::Signer;
        let sig = key.sign(&manifest_signing_input(&pack_id, store, version, &manifest_blob));
        Self {
            pack_id,
            store,
            creator: device.ipk,
            device: *device,
            version,
            manifest_blob,
            sig: Bytes(sig.to_bytes()),
        }
    }

    /// Reads what a store serves, and only when its signature holds. Packs from before device keys
    /// are signed by the account itself and name no device, so theirs comes back as zeros.
    pub fn stored(raw: &[u8]) -> Option<Self> {
        use crate::proto::pack::Unpacker;
        #[derive(Deserialize)]
        struct Undeviced(
            [u8; 16], u16, Bytes<32>, u32,
            #[serde(deserialize_with = "bounded_vec::<_, _, MANIFEST_MAX_BYTES>")] Vec<u8>,
            Bytes<64>,
        );
        if let Some(env) = Self::deser(raw).ok().filter(Self::verify) {
            return Some(env);
        }
        let Undeviced(pack_id, store, creator, version, manifest_blob, sig) = Undeviced::deser(raw).ok()?;
        let input = manifest_signing_input(&pack_id, store, version, &manifest_blob);
        crate::crypto::verify_ed25519(&creator.0, &input, &sig.0).ok()?;
        let device = crate::proto::device::DeviceAuth::from_bytes(&[0; 164])?;
        Some(Self { pack_id, store, creator, device, version, manifest_blob, sig })
    }

    pub fn verify(&self) -> bool {
        self.manifest_blob.len() <= MANIFEST_MAX_BYTES
            && (self.device)
                .verify_for(
                &self.creator.0,
                &manifest_signing_input(
                    &self.pack_id,
                    self.store,
                    self.version,
                    &self.manifest_blob,
                ),
                &self.sig.0,
            )
            .is_ok()
    }
}

#[cfg(feature = "crypto")]
impl StoreRequest {
    pub fn signed_blob(
        device: &crate::proto::device::DeviceAuth, key: &ed25519_dalek::SigningKey, pack: [u8; 16],
        store: u16, blob_key: [u8; 32], bytes: Vec<u8>,
    ) -> Self {
        use ed25519_dalek::Signer;
        let sig = key.sign(&blob_put_signing_input(&pack, store, &blob_key, &bytes));
        Self::PutBlob {
            pack,
            store,
            key: blob_key,
            creator: device.ipk,
            device: *device,
            bytes,
            sig: Bytes(sig.to_bytes()),
        }
    }

    pub fn signed_manifest(
        key: &ed25519_dalek::SigningKey, env: ManifestEnvelope, keys: Vec<Bytes<32>>,
    ) -> Self {
        use ed25519_dalek::Signer;
        let sig = Bytes(key.sign(&manifest_keys_signing_input(&env, &keys)).to_bytes());
        Self::PutManifest { env, keys, sig }
    }

    pub fn signed_details(
        device: &crate::proto::device::DeviceAuth, key: &ed25519_dalek::SigningKey, pack: [u8; 16],
        store: u16, version: u32, bytes: Vec<u8>,
    ) -> Self {
        use ed25519_dalek::Signer;
        let sig = key.sign(&details_signing_input(&pack, store, version, &bytes));
        Self::PutDetails { pack, store, version, creator: device.ipk, device: *device, bytes, sig: Bytes(sig.to_bytes()) }
    }

    /// Checks signatures only; size caps are the caller's.
    pub fn verify(&self) -> bool {
        match self {
            Self::PutBlob { pack, store, key, creator, device, bytes, sig } => {
                let msg = blob_put_signing_input(pack, *store, key, bytes);
                device.verify_for(&creator.0, &msg, &sig.0).is_ok()
            },
            Self::PutManifest { env, keys, sig } => {
                let msg = manifest_keys_signing_input(env, keys);
                env.verify() && env.device.verify_for(&env.creator.0, &msg, &sig.0).is_ok()
            },
            Self::PutDetails { pack, store, version, creator, device, bytes, sig } => {
                let msg = details_signing_input(pack, *store, *version, bytes);
                device.verify_for(&creator.0, &msg, &sig.0).is_ok()
            },
        }
    }

    pub fn creator(&self) -> [u8; 32] {
        match self {
            Self::PutBlob { creator, .. } | Self::PutDetails { creator, .. } => creator.0,
            Self::PutManifest { env, .. } => env.creator.0,
        }
    }

    pub fn pack(&self) -> [u8; 16] {
        match self {
            Self::PutBlob { pack, .. } | Self::PutDetails { pack, .. } => *pack,
            Self::PutManifest { env, .. } => env.pack_id,
        }
    }

    pub fn store(&self) -> u16 {
        match self {
            Self::PutBlob { store, .. } | Self::PutDetails { store, .. } => *store,
            Self::PutManifest { env, .. } => env.store,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transcripts() {
        let env = ManifestEnvelope {
            pack_id: [1; 16],
            store: 0x0102,
            creator: Bytes([0; 32]),
            device: crate::proto::device::DeviceAuth::from_bytes(&[0; 164]).unwrap(),
            version: 0x03040506,
            manifest_blob: b"manifest".to_vec(),
            sig: Bytes([0; 64]),
        };
        crate::proto::golden(
            &[
                manifest_signing_input(&[1; 16], 0x0102, 0x03040506, b"manifest"),
                blob_put_signing_input(&[1; 16], 0x0102, &[2; 32], b"blob"),
                manifest_keys_signing_input(&env, &[Bytes([2; 32]), Bytes([3; 32])]),
            ],
            "b177b1e283cb1ec80cfacc9ae8e1383de16e2e8490cf282b806a4df84852066b
             23e34835d078a6c294cf0afbd0232e647d2298253b7f4cf03592ca81eb8934fe
             3b8cebc46b4072a12b7dc9117d3408e191e5023cbac1a0be7303425618a0f8cc",
        );
    }

    #[test]
    fn a_pack_from_before_device_keys_is_read_when_its_account_signed_it() {
        use ed25519_dalek::Signer;

        use crate::proto::pack::Packer;
        let key = crate::crypto::SigningKey::from_bytes(&[1; 32]);
        let pk = Bytes(key.verifying_key().to_bytes());
        let blob = vec![4u8; 520];
        let sig = Bytes(key.sign(&manifest_signing_input(&[1; 16], 1, 8, &blob)).to_bytes());
        let old = |version: u32| ([1u8; 16], 1u16, pk, version, blob.clone(), sig).ser().unwrap();
        let env = ManifestEnvelope::stored(&old(8)).unwrap();
        assert_eq!((env.creator, env.version, env.manifest_blob.len()), (pk, 8, 520));
        assert!(ManifestEnvelope::stored(&old(9)).is_none());

        let device = crate::proto::device::DeviceAuth::certify(&key, 1, pk.0, pk.0);
        let mut new = ManifestEnvelope::signed(&device, &key, [1; 16], 1, 9, blob.clone());
        assert_eq!(ManifestEnvelope::stored(&new.ser().unwrap()), Some(new.clone()));
        new.version = 10;
        assert!(ManifestEnvelope::stored(&new.ser().unwrap()).is_none());
    }

    #[test]
    fn a_manifest_request_saved_before_keys_were_signed_still_decodes() {
        use crate::proto::pack::Packer;
        use crate::proto::pack::Unpacker;
        let key = crate::crypto::SigningKey::from_bytes(&[1; 32]);
        let pk = key.verifying_key().to_bytes();
        let device = crate::proto::device::DeviceAuth::certify(&key, 1, pk, pk);
        let env = ManifestEnvelope::signed(&device, &key, [1; 16], 2, 3, vec![4; 8]);
        let bytes = StoreRequest::signed_manifest(&key, env, vec![Bytes([5; 32])]).ser().unwrap();
        // The signature's length byte and its 64 bytes end the encoding.
        let saved = StoreRequest::deser(&bytes[..bytes.len() - 65]).unwrap();
        assert!(matches!(saved, StoreRequest::PutManifest { sig, .. } if sig.0 == [0; 64]));
        assert!(!saved.verify());
        assert!(StoreRequest::deser(&bytes[..bytes.len() - 1]).is_err(), "a cut signature");
    }
}
