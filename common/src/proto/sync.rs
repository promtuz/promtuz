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

/// Signed by `from`'s device key, so a sibling can't knock another device out of a chat.
pub fn reseat_input(ipk: &[u8; 32], from: DeviceId, group: &[u8; 32]) -> Vec<u8> {
    [b"promtuz-device-reseat-v1".as_slice(), ipk, &from.to_le_bytes(), group].concat()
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
    /// Blob `seq` of `total` of main's history for device `to` (spec 8.1). A rebuilt snapshot has
    /// a new `generation`.
    Snapshot { from: DeviceId, to: DeviceId, generation: u64, seq: u32, total: u32, blob: Vec<u8> },
    /// `from` merged blob `seq`, or failed to when `merged` is false.
    SnapshotAck { from: DeviceId, to: DeviceId, generation: u64, seq: u32, merged: bool },
    /// A device back after its relay queue lapsed asks main for the history again (spec 8.3).
    SnapshotAsk { from: DeviceId },
    /// Messages of a chat from before `to` was seated in it, after the snapshot's cut (spec 8.2).
    LateHistory { from: DeviceId, to: DeviceId, blob: Vec<u8> },
    /// Main's backup key after a removal, for the devices left, signed by main's device key.
    /// Never logged.
    BackupKey { generation: u32, key: crate::types::bytes::Bytes<32>, sig: crate::types::bytes::Bytes<64> },
    /// `from` has a chat bound to `group` but no seat in it, so its Welcome was likely lost. The lease
    /// holder seats it again.
    Reseat { from: DeviceId, group: crate::types::bytes::Bytes<32>, sig: crate::types::bytes::Bytes<64> },
    /// `from` is wiping itself and asks main to take it off the list. `sig` is its device key's
    /// over [`leaving_input`], so no other device can speak for it.
    Leaving { from: DeviceId, sig: crate::types::bytes::Bytes<64> },
    /// What `from` runs and whether its app is open, for the others' Devices screen.
    DeviceInfo { from: DeviceId, platform: String, app: String, system: String, open: bool },
}

pub fn leaving_input(ipk: &[u8; 32], from: DeviceId) -> Vec<u8> {
    let mut input = b"promtuz-device-leaving-v1".to_vec();
    input.extend_from_slice(ipk);
    input.extend_from_slice(&from.to_le_bytes());
    input
}
