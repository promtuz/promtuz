//! Devices of one identity. Only main holds the identity key, and it signs exactly two things: a
//! certificate for each device and the device list. Everything else is signed by a device key.

use serde::Deserialize;
use serde::Serialize;

use crate::types::bytes::Bytes;

pub type DeviceId = u32;

/// Main included.
pub const MAX_DEVICES: usize = 10;
pub const MAX_DEVICE_NAME_CHARS: usize = 32;

const CERT_DOMAIN: &[u8] = b"promtuz-device-v1";
const LIST_DOMAIN: &[u8] = b"promtuz-device-list-v1";

pub fn cert_input(ipk: &[u8; 32], id: DeviceId, device_pk: &[u8; 32], tls_pk: &[u8; 32]) -> Vec<u8> {
    [CERT_DOMAIN, ipk, &id.to_be_bytes(), device_pk, tls_pk].concat()
}

/// Who signed a message: a device and the identity's certificate for it. Self-contained, so a
/// verifier holding no list can still check it is cert-valid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceAuth {
    pub ipk:       Bytes<32>,
    pub device_id: DeviceId,
    pub device_pk: Bytes<32>,
    pub tls_pk:    Bytes<32>,
    pub cert:      Bytes<64>,
}

impl DeviceAuth {
    pub const LEN: usize = 32 + 4 + 32 + 32 + 64;

    pub fn to_bytes(&self) -> [u8; Self::LEN] {
        let mut out = [0u8; Self::LEN];
        out[..32].copy_from_slice(&self.ipk.0);
        out[32..36].copy_from_slice(&self.device_id.to_be_bytes());
        out[36..68].copy_from_slice(&self.device_pk.0);
        out[68..100].copy_from_slice(&self.tls_pk.0);
        out[100..].copy_from_slice(&self.cert.0);
        out
    }

    pub fn from_bytes(b: &[u8]) -> Option<Self> {
        if b.len() != Self::LEN {
            return None;
        }
        Some(Self {
            ipk:       Bytes(b[..32].try_into().ok()?),
            device_id: DeviceId::from_be_bytes(b[32..36].try_into().ok()?),
            device_pk: Bytes(b[36..68].try_into().ok()?),
            tls_pk:    Bytes(b[68..100].try_into().ok()?),
            cert:      Bytes(b[100..].try_into().ok()?),
        })
    }
}

#[cfg(feature = "crypto")]
impl DeviceAuth {
    /// A certificate under `isk` for device `id`.
    pub fn certify(
        isk: &ed25519_dalek::SigningKey, id: DeviceId, device_pk: [u8; 32], tls_pk: [u8; 32],
    ) -> Self {
        use ed25519_dalek::Signer as _;
        let ipk = isk.verifying_key().to_bytes();
        let cert = isk.sign(&cert_input(&ipk, id, &device_pk, &tls_pk)).to_bytes();
        Self {
            ipk: Bytes(ipk),
            device_id: id,
            device_pk: Bytes(device_pk),
            tls_pk: Bytes(tls_pk),
            cert: Bytes(cert),
        }
    }

    /// The device belonged to the identity once. Enough for history; new acts also need
    /// [`DeviceList::lists`].
    pub fn cert_valid(&self) -> bool {
        let input = cert_input(&self.ipk.0, self.device_id, &self.device_pk.0, &self.tls_pk.0);
        crate::crypto::verify_ed25519(&self.ipk.0, &input, &self.cert.0).is_ok()
    }

    /// `sig` is this device's over `msg`, and the device is cert-valid.
    pub fn verify(&self, msg: &[u8], sig: &[u8; 64]) -> bool {
        self.cert_valid() && crate::crypto::verify_ed25519(&self.device_pk.0, msg, sig).is_ok()
    }

    /// [`Self::verify`] for a message claimed by `ipk`.
    pub fn verify_for(
        &self, ipk: &[u8; 32], msg: &[u8], sig: &[u8; 64],
    ) -> Result<(), ed25519_dalek::SignatureError> {
        if self.ipk.0 == *ipk && self.verify(msg, sig) {
            Ok(())
        } else {
            Err(ed25519_dalek::SignatureError::new())
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum DeviceKind {
    Phone,
    Tablet,
    Desktop,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceEntry {
    pub device_id: DeviceId,
    pub device_pk: Bytes<32>,
    pub tls_pk:    Bytes<32>,
    pub kind:      DeviceKind,
    pub name:      String,
    pub added_at:  u64,
}

/// Which devices may act now. Higher `version` wins; equal versions with different bytes are
/// settled by the higher hash. `max_id` keeps ids unique across a restore.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceList {
    pub ipk:       Bytes<32>,
    pub version:   u64,
    pub devices:   Vec<DeviceEntry>,
    pub max_id:    DeviceId,
    pub issued_at: u64,
    pub sig:       Bytes<64>,
}

impl DeviceList {
    pub fn signing_input(&self) -> Vec<u8> {
        let body = (&self.ipk, self.version, &self.devices, self.max_id, self.issued_at);
        let mut input = LIST_DOMAIN.to_vec();
        input.extend(postcard::to_allocvec(&body).expect("a device list always encodes"));
        input
    }

    pub fn entry(&self, id: DeviceId) -> Option<&DeviceEntry> {
        self.devices.iter().find(|d| d.device_id == id)
    }

    /// `auth` names a device this list holds, with the same keys.
    pub fn lists(&self, auth: &DeviceAuth) -> bool {
        auth.ipk == self.ipk
            && self.entry(auth.device_id).is_some_and(|e| {
                e.device_pk == auth.device_pk && e.tls_pk == auth.tls_pk
            })
    }

    fn hash(&self) -> [u8; 32] {
        *blake3::hash(&postcard::to_allocvec(self).expect("a device list always encodes")).as_bytes()
    }

    /// Whether this list replaces `other` under the ordering rule.
    pub fn newer_than(&self, other: &Self) -> bool {
        self.version > other.version || (self.version == other.version && self.hash() > other.hash())
    }

    /// Well formed: at most [`MAX_DEVICES`], ids unique and within `max_id`, names short.
    pub fn well_formed(&self) -> bool {
        let mut ids: Vec<_> = self.devices.iter().map(|d| d.device_id).collect();
        ids.sort_unstable();
        ids.dedup();
        !self.devices.is_empty()
            && self.devices.len() <= MAX_DEVICES
            && ids.len() == self.devices.len()
            && ids.iter().all(|id| *id <= self.max_id)
            && self.devices.iter().all(|d| d.name.chars().count() <= MAX_DEVICE_NAME_CHARS)
    }
}

/// Where an identity's list lives in the DHT.
pub fn list_record_key(ipk: &[u8; 32]) -> [u8; 32] {
    *blake3::hash(&[b"devices:".as_slice(), ipk].concat()).as_bytes()
}

#[cfg(feature = "crypto")]
impl DeviceList {
    pub fn verify(&self) -> bool {
        self.well_formed()
            && crate::crypto::verify_ed25519(&self.ipk.0, &self.signing_input(), &self.sig.0).is_ok()
    }
}

#[cfg(all(test, feature = "crypto"))]
mod tests {
    use ed25519_dalek::Signer as _;
    use ed25519_dalek::SigningKey;

    use super::*;

    fn auth(isk: &SigningKey, id: DeviceId, dev: &SigningKey) -> DeviceAuth {
        let pk = dev.verifying_key().to_bytes();
        DeviceAuth::certify(isk, id, pk, pk)
    }

    /// A cert binds the device to its identity; a list decides whether it may act now, and an
    /// older or altered list loses.
    #[test]
    fn certs_bind_devices_and_lists_decide_who_acts() {
        let isk = SigningKey::from_bytes(&[1; 32]);
        let (d1, d2) = (SigningKey::from_bytes(&[2; 32]), SigningKey::from_bytes(&[3; 32]));
        let (a1, a2) = (auth(&isk, 1, &d1), auth(&isk, 2, &d2));
        assert!(a1.cert_valid() && a1.verify(b"m", &d1.sign(b"m").to_bytes()));
        assert!(!a1.verify(b"m", &d2.sign(b"m").to_bytes()), "another device's signature");
        let mut forged = a2;
        forged.device_id = 3;
        assert!(!forged.cert_valid(), "the cert names the id");
        assert_eq!(DeviceAuth::from_bytes(&a1.to_bytes()), Some(a1));

        let entry = |a: &DeviceAuth| DeviceEntry {
            device_id: a.device_id,
            device_pk: a.device_pk,
            tls_pk:    a.tls_pk,
            kind:      DeviceKind::Phone,
            name:      "Pixel 8".into(),
            added_at:  0,
        };
        let sign = |mut l: DeviceList| {
            l.sig = Bytes(isk.sign(&l.signing_input()).to_bytes());
            l
        };
        let v1 = sign(DeviceList {
            ipk:       a1.ipk,
            version:   1,
            devices:   vec![entry(&a1), entry(&a2)],
            max_id:    2,
            issued_at: 0,
            sig:       Bytes([0; 64]),
        });
        let v2 = sign(DeviceList { version: 2, devices: vec![entry(&a1)], ..v1.clone() });
        assert!(v1.verify() && v2.verify());
        assert!(v1.lists(&a2) && !v2.lists(&a2));
        assert!(v2.newer_than(&v1) && !v1.newer_than(&v2));
        let mut altered = v2.clone();
        altered.max_id = 9;
        assert!(!altered.verify());
        let over = sign(DeviceList { max_id: 1, ..v1 });
        assert!(!over.verify(), "an id above max_id");
    }
}
