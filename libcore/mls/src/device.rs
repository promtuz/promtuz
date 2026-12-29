use common::crypto::sign::derive_p2p_tls_key;
use common::proto::device::DeviceAuth;
use common::proto::device::DeviceId;
use ed25519_dalek::Signature;
use ed25519_dalek::SigningKey;

/// Signs everything except device certificates and the device list.
pub struct ThisDevice {
    pub auth: DeviceAuth,
    key:      SigningKey,
}

impl ThisDevice {
    pub fn from_parts(auth: DeviceAuth, key: SigningKey) -> Self {
        Self { auth, key }
    }

    pub fn ipk(&self) -> [u8; 32] {
        self.auth.ipk.0
    }

    pub fn id(&self) -> DeviceId {
        self.auth.device_id
    }

    /// For sends that sign many times; drop it promptly.
    pub fn key(&self) -> &SigningKey {
        &self.key
    }

    /// TLS-only, so rustls never signs with the device key.
    pub fn tls_key(&self) -> SigningKey {
        derive_p2p_tls_key(self.key.as_bytes(), &self.auth.device_pk.0)
    }
}

impl ed25519_dalek::Signer<Signature> for ThisDevice {
    fn try_sign(&self, msg: &[u8]) -> std::result::Result<Signature, ed25519_dalek::SignatureError> {
        self.key.try_sign(msg)
    }
}
