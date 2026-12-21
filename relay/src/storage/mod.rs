pub mod db;
pub mod key_packages;
pub mod queue;
pub mod profiles;
pub mod trees;

use common::proto::client_rel::DispatchP;
use common::proto::device::DeviceId;
use common::proto::pack::Unpacker;
use zerocopy::FromBytes;
use zerocopy::Immutable;
use zerocopy::IntoBytes;
use zerocopy::KnownLayout;

/// Metadata keyspaces hold small rows; Fjall's 64 MiB default is excessive for them.
pub(super) const METADATA_MEMTABLE_BYTES: u64 = 4 * 1024 * 1024;

/// Past this a recipient's new dispatches get `QueueFull`, bounding disk and drain time per user.
pub const MAX_QUEUED_PER_RECIPIENT: usize = 16_384;

/// One device's queue is the prefix `recipient ‖ device`, in time order; the client's message id
/// makes the key unique. Device [`ANY_DEVICE`] holds rows for whichever device drains first.
#[derive(Debug, Clone, Copy, KnownLayout, FromBytes, IntoBytes, Immutable)]
#[repr(C, packed)]
pub struct MessageKey {
    pub recipient: [u8; 32],
    pub device:    [u8; 4],
    pub ts_be:     [u8; 8],
    pub id:        [u8; 16],
}

/// For a recipient whose list this relay does not hold.
pub const ANY_DEVICE: DeviceId = 0;

impl MessageKey {
    pub const SIZE: usize = 60;

    pub fn new(recipient: &[u8; 32], device: DeviceId, ts_ms: u64, id: &[u8; 16]) -> Self {
        Self { recipient: *recipient, device: device.to_be_bytes(), ts_be: ts_ms.to_be_bytes(), id: *id }
    }

    pub fn as_bytes(&self) -> &[u8] {
        IntoBytes::as_bytes(self)
    }

    pub fn parse(bytes: &[u8]) -> Option<Self> {
        Self::read_from_bytes(bytes).ok()
    }
}

/// The queue prefix of one device.
pub fn device_prefix(recipient: &[u8; 32], device: DeviceId) -> [u8; 36] {
    let mut prefix = [0; 36];
    prefix[..32].copy_from_slice(recipient);
    prefix[32..].copy_from_slice(&device.to_be_bytes());
    prefix
}

/// The devices of `to` a message is queued for: every listed one but `skip`, or [`ANY_DEVICE`]
/// when this relay holds no list.
pub fn queue_targets(store: &db::Store, to: &[u8; 32], skip: Option<DeviceId>) -> Vec<DeviceId> {
    match store.device_list(to) {
        Some(list) => list.devices.iter().map(|e| e.device_id).filter(|d| Some(*d) != skip).collect(),
        None => vec![ANY_DEVICE],
    }
}

/// One copy per [`queue_targets`] device; the first refusal stops it.
pub fn admit_for_devices(
    store: &db::Store, queue: &queue::Queue, dispatch: &DispatchP, stored_at: u64,
) -> anyhow::Result<queue::QueueAdmission> {
    use queue::QueueAdmission::*;
    let mut outcome = AlreadyQueued;
    for device in queue_targets(store, &dispatch.to.0, sending_device(dispatch)) {
        match queue.admit(dispatch, device, stored_at)? {
            Insert => outcome = Insert,
            AlreadyQueued => {},
            refused => return Ok(refused),
        }
    }
    Ok(outcome)
}

/// Before `acker`'s ack deletes an [`ANY_DEVICE`] copy, which was queued while no list was held,
/// gives every other listed device its own. False when one could not be admitted, so the caller
/// keeps the unaddressed copy.
pub fn claim_unaddressed(store: &db::Store, queue: &queue::Queue, key: &[u8], acker: DeviceId) -> bool {
    if key.len() != MessageKey::SIZE || key[32..36] != ANY_DEVICE.to_be_bytes() {
        return true;
    }
    let recipient: [u8; 32] = key[..32].try_into().expect("32-byte recipient");
    let Some(list) = store.device_list(&recipient) else { return true };
    let Ok(Some(value)) = queue.get(key) else { return true };
    let Some(dispatch) = queued_dispatch(&recipient, &value) else { return true };
    let stored_at = u64::from_be_bytes(key[36..44].try_into().expect("8-byte timestamp"));
    let skip = sending_device(&dispatch);
    list.devices.iter().filter(|e| e.device_id != acker && Some(e.device_id) != skip).all(|e| {
        matches!(
            queue.admit(&dispatch, e.device_id, stored_at),
            Ok(queue::QueueAdmission::Insert | queue::QueueAdmission::AlreadyQueued)
        )
    })
}

/// `device` may act for `auth.ipk`: it is in the list held here, or none is held yet.
pub fn listed_here(store: &db::Store, auth: &common::proto::device::DeviceAuth) -> bool {
    store.device_list(&auth.ipk.0).is_none_or(|list| list.lists(auth))
}

/// Every device `list` names but `skip` is in `reached`.
pub fn reached_all(
    list: Option<&common::proto::device::DeviceList>, skip: Option<DeviceId>, reached: &[DeviceId],
) -> bool {
    list.is_some_and(|l| l.devices.iter().all(|e| Some(e.device_id) == skip || reached.contains(&e.device_id)))
}

/// The device a dispatch must not come back to.
pub fn sending_device(dispatch: &DispatchP) -> Option<DeviceId> {
    (dispatch.to == dispatch.from).then_some(dispatch.from_device.device_id)
}

pub fn queued_dispatch(_recipient: &[u8; 32], value: &[u8]) -> Option<DispatchP> {
    DispatchP::deser(value).ok()
}

#[cfg(test)]
pub(crate) fn device() -> common::proto::device::DeviceAuth {
    common::proto::device::DeviceAuth::from_bytes(&[0; common::proto::device::DeviceAuth::LEN]).unwrap()
}
