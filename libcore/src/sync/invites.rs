//! `invites`: spent invite ids, so another of our devices doesn't accept one twice. The value is
//! when the invite stops working; past that the entry is dropped on every device.

use common::proto::sync::{Collection, Entry};
use log::warn;

use crate::state::core;

pub(crate) fn spent(id: &[u8; 16], unusable_at_ms: u64) {
    if let Err(e) = super::write(Collection::Invites, id.to_vec(), Some(unusable_at_ms.to_be_bytes().to_vec())) {
        warn!("SYNC: spent invite not recorded: {e}");
    }
}

pub(super) fn until(e: &Entry) -> Option<u64> {
    Some(u64::from_be_bytes(e.value.as_slice().try_into().ok()?))
}

/// After the commit: the identity database is never locked under the messages one.
pub(super) fn ensure(e: &Entry) {
    let (false, Some(until)) = (e.deleted, until(e)) else { return };
    let _ = core().db.identity().lock().execute(
        "INSERT OR IGNORE INTO spent_invite (id, unusable_at_ms) VALUES (?1, ?2)",
        rusqlite::params![e.key, until],
    );
}
