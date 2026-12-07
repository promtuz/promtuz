//! Latest-profile store v2. Each field is sealed with its own key, which the owner hands to each
//! reader inside their pair chat; the store only checks that a reader holds the current key.
use crate::types::bytes::{ByteVec, Bytes};
use serde::{Deserialize, Serialize};

pub const MAX_CIPHERTEXT: usize = 65_600;
/// Keys a reader may present at once, so a fetch still matches across a rotation race.
pub const MAX_ACCESS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Field {
    Name,
    Bio,
    Avatar,
}
impl Field {
    pub const ALL: [Self; 3] = [Self::Name, Self::Bio, Self::Avatar];
    pub fn id(self) -> u8 {
        self as u8
    }
    pub fn from_id(id: u8) -> Option<Self> {
        Self::ALL.get(id as usize).copied()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Value {
    pub owner: Bytes<32>,
    pub object: Bytes<32>,
    pub field: Field,
    pub version: u64,
    /// A hash of the field key; the store serves the value only to a reader presenting it.
    pub access: Bytes<32>,
    pub ciphertext: ByteVec,
    pub device: crate::proto::device::DeviceAuth,
    pub signature: Bytes<64>,
}
impl Value {
    pub fn context(&self) -> Vec<u8> {
        [
            b"promtuz-profile-value-v2".as_slice(),
            &self.owner.0,
            &self.object.0,
            &[self.field.id()],
            &self.version.to_be_bytes(),
            &self.access.0,
        ]
        .concat()
    }
    pub fn input(&self) -> Vec<u8> {
        [self.context(), self.device.to_bytes().to_vec(), self.ciphertext.0.clone()].concat()
    }
}
#[cfg(feature = "crypto")]
impl Value {
    /// Any cert-valid device of the owner may edit.
    pub fn signed(&self) -> bool {
        self.device.verify_for(&self.owner.0, &self.input(), &self.signature.0).is_ok()
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Request {
    Publish(Value),
    /// Owner-only recovery of the current object/version.
    Head {
        field: Field,
    },
    Fetch {
        owner: Bytes<32>,
        field: Field,
        known_version: Option<u64>,
        #[serde(deserialize_with = "crate::proto::pack::bounded_vec::<_, _, MAX_ACCESS>")]
        access: Vec<Bytes<32>>,
    },
}
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Response {
    Accepted,
    Rejected,
    Value(Value),
    Unchanged,
    /// No record is not a withdrawal: a temporarily different relay may have no copy.
    Missing,
    Head(Option<(Bytes<32>, u64)>),
    /// The record exists, sealed under a key the reader didn't present.
    Rotated,
}
