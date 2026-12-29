//! Our own devices and paired contacts may connect directly. Active group co-members may transfer
//! through a relay without gaining access to our public or LAN addresses.

use crate::db::app_prefs;
use crate::people::contact::Contact;
use crate::db::Stores;
use crate::platform::CoreError;
use crate::state::core;

pub(crate) const RELAY_ONLY: &str = "relay_only";

/// Whether contacts never learn our addresses, on any of our devices. Our own devices still connect directly.
#[uniffi::export]
pub fn relay_only() -> bool {
    app_prefs::get(RELAY_ONLY).is_some()
}

#[uniffi::export]
pub fn set_relay_only(on: bool) -> Result<(), CoreError> {
    if on { app_prefs::set(RELAY_ONLY, "on")? } else { app_prefs::remove(RELAY_ONLY)? }
    super::drop_refused();
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Decision {
    Direct,
    RelayedOnly,
    No,
}

pub fn may_connect(ipk: &[u8; 32]) -> Decision {
    may_connect_in(&core().db, ipk)
}

/// The group branch still reads the process's identity and messages.
pub(crate) fn may_connect_in(db: &Stores, ipk: &[u8; 32]) -> Decision {
    // Our own devices; transfer auth still checks the device is listed.
    if crate::account::identity::Identity::local_ipk_tx(&db.identity().lock()).as_ref() == Some(ipk) {
        Decision::Direct
    } else if Contact::is_paired_tx(&db.contacts().lock(), ipk) {
        if app_prefs::get_tx(&db.messages().lock(), RELAY_ONLY).is_some() { Decision::RelayedOnly } else { Decision::Direct }
    } else if crate::chats::conversation::Conversation::for_peer_transport(ipk, false).is_some() {
        Decision::RelayedOnly
    } else {
        Decision::No
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_only_keeps_contacts_from_our_addresses() {
        let db = Stores::in_memory(String::new());
        let friend = [7; 32];
        Contact::save_pending_tx(&db.contacts().lock(), friend, "friend", 0).unwrap();
        Contact::mark_paired_tx(&db.contacts().lock(), &friend).unwrap();
        assert_eq!(may_connect_in(&db, &friend), Decision::Direct);
        app_prefs::set_tx(&db.messages().lock(), RELAY_ONLY, "on").unwrap();
        assert_eq!(may_connect_in(&db, &friend), Decision::RelayedOnly);
    }
}
