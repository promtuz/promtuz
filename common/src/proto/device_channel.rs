//! Our own devices' channel: main grants one key per epoch, and each device writes on its own chain.

use serde::{Deserialize, Serialize};

use super::device::{DeviceAuth, DeviceId};
use crate::types::bytes::{ByteVec, Bytes};

/// A device's X-Wing public key, signed by its device key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceKem {
    pub auth: DeviceAuth,
    pub pk:   ByteVec,
    pub sig:  Bytes<64>,
}

impl DeviceKem {
    pub fn input(auth: &DeviceAuth, pk: &[u8]) -> Vec<u8> {
        [b"promtuz-device-kem-v1".as_slice(), &auth.ipk.0, &auth.device_id.to_le_bytes(), pk].concat()
    }

    pub fn valid(&self) -> bool {
        self.auth.cert_valid() && self.auth.verify(&Self::input(&self.auth, &self.pk.0), &self.sig.0)
    }
}

/// The epoch key sealed to one device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    pub to:  DeviceId,
    pub enc: ByteVec,
    pub ct:  ByteVec,
}

/// One epoch's key for every listed device, signed by main.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grants {
    pub epoch:        u64,
    pub list_version: u64,
    pub from:         DeviceAuth,
    pub grants:       Vec<Grant>,
    pub sig:          Bytes<64>,
}

impl Grants {
    /// What a grant to `to` is bound to, inside the HPKE seal.
    pub fn context(ipk: &[u8; 32], epoch: u64, list_version: u64, to: DeviceId) -> Vec<u8> {
        [
            b"promtuz-device-grant-v1".as_slice(),
            ipk,
            &epoch.to_le_bytes(),
            &list_version.to_le_bytes(),
            &to.to_le_bytes(),
        ]
        .concat()
    }

    pub fn input(&self) -> Vec<u8> {
        let grants = postcard::to_allocvec(&self.grants).unwrap_or_default();
        [
            b"promtuz-device-grants-v1".as_slice(),
            &self.from.ipk.0,
            &self.epoch.to_le_bytes(),
            &self.list_version.to_le_bytes(),
            &self.from.device_id.to_le_bytes(),
            &grants,
        ]
        .concat()
    }
}

/// One message on `from`'s chain in `epoch`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceEnvelope {
    pub epoch:      u64,
    pub from:       DeviceId,
    pub counter:    u32,
    pub nonce:      Bytes<12>,
    pub ciphertext: ByteVec,
    pub sig:        Bytes<64>,
}

impl DeviceEnvelope {
    pub fn header(&self, ipk: &[u8; 32]) -> Vec<u8> {
        [
            b"promtuz-device-envelope-v1".as_slice(),
            ipk,
            &self.epoch.to_le_bytes(),
            &self.from.to_le_bytes(),
            &self.counter.to_le_bytes(),
            &self.nonce.0,
        ]
        .concat()
    }
}
