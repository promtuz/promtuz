//! What this device tells others about the user's activity.

use crate::data::app_prefs;
use crate::platform::CoreError;

const PRESENCE: &str = "privacy_presence";
const TYPING: &str = "privacy_typing";
const RECEIPTS: &str = "privacy_receipts";

fn get(key: &str) -> bool {
    app_prefs::get(key).is_none_or(|value| value != "false")
}

fn set(key: &str, on: bool) -> Result<(), CoreError> {
    Ok(app_prefs::set(key, if on { "true" } else { "false" })?)
}

pub(crate) fn presence_visible() -> bool {
    get(PRESENCE)
}

pub(crate) fn typing_visible() -> bool {
    get(TYPING)
}

pub(crate) fn read_receipts() -> bool {
    get(RECEIPTS)
}

/// For who already holds the messages lock.
pub(crate) fn read_receipts_tx(conn: &rusqlite::Connection) -> bool {
    app_prefs::get_tx(conn, RECEIPTS).is_none_or(|value| value != "false")
}

pub(crate) fn set_presence_visible(visible: bool) -> Result<(), CoreError> {
    set(PRESENCE, visible)
}

pub(crate) fn set_typing_visible(visible: bool) -> Result<(), CoreError> {
    set(TYPING, visible)
}

pub(crate) fn set_read_receipts(on: bool) -> Result<(), CoreError> {
    set(RECEIPTS, on)
}
