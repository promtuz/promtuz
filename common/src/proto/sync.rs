//! App-state sync between one identity's devices (spec 7), carried in its own group.

use serde::{Deserialize, Serialize};

use super::device::DeviceId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Collection {
    ChatState,
    Deleted,
    Contacts,
    Pairs,
    Requests,
    Stickers,
    Settings,
    Grants,
    Calls,
    Invites,
    Private,
    Drafts,
}

/// The full value of one key and the stamp that orders it. Never a diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub collection: Collection,
    pub key: Vec<u8>,
    pub value: Vec<u8>,
    pub deleted: bool,
    pub hlc: u64,
    pub origin: DeviceId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncMsg {
    Mutations(Vec<Entry>),
    /// Each collection's top digest, sent to every device.
    Digests { from: DeviceId, tops: Vec<(Collection, [u8; 32])> },
    /// The 256 bucket digests of a collection whose top digest differed.
    Buckets { from: DeviceId, to: DeviceId, collection: Collection, digests: Vec<[u8; 32]> },
    /// Every entry in the buckets that differ, over one or more messages; `last` ends the set.
    /// `reply` asks for the other side's in return.
    Entries {
        from: DeviceId,
        to: DeviceId,
        collection: Collection,
        buckets: Vec<u8>,
        entries: Vec<Entry>,
        reply: bool,
        last: bool,
    },
}
