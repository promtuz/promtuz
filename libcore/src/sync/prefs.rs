//! Prefs that belong to the account: nicknames, compared keys and blocks (`contacts`), and account settings.

use anyhow::Result;
use common::proto::sync::{Collection, Entry};
use rusqlite::Connection;

use crate::sync::app_prefs;

pub(super) const SETTINGS: [&str; 5] = [
    "message_requests", crate::people::consent::RELAY_ONLY,
    "privacy_presence", "privacy_typing", "privacy_receipts",
];

pub(crate) fn collection(key: &str) -> Option<Collection> {
    if key.starts_with("nickname:") || key.starts_with("blocked:") || key.starts_with("checked:")
        || key.starts_with("profile-peer:")
        || key.starts_with("profile-sent:") {
        Some(Collection::Contacts)
    } else if SETTINGS.contains(&key) || key.starts_with("profile-key:")
        || key.starts_with("profile-sharing:")
        || key.starts_with("profile-host:") {
        Some(Collection::Settings)
    } else {
        None
    }
}

/// A pref changed here; `None` removed it. A locked or hidden chat's person stays on this device.
pub(crate) fn changed(key: &str, value: Option<&str>) -> Result<()> {
    match collection(key) {
        Some(c) if !private_key(key.as_bytes()) => {
            super::write(c, key.as_bytes().to_vec(), value.map(|v| v.as_bytes().to_vec()))
        },
        _ => Ok(()),
    }
}

fn peer(key: &[u8]) -> Option<[u8; 32]> {
    if let Some(rest) = key.strip_prefix(b"profile-peer:").or_else(|| key.strip_prefix(b"profile-sent:")) {
        return hex::decode(rest.split(|b| *b == b':').next()?).ok()?.try_into().ok();
    }
    let hex = key
        .strip_prefix(b"nickname:")
        .or_else(|| key.strip_prefix(b"blocked:"))
        .or_else(|| key.strip_prefix(b"checked:"))
        .or_else(|| key.strip_prefix(super::contacts::PREFIX.as_bytes()))?;
    hex::decode(hex).ok()?.try_into().ok()
}

/// Whether a key names the person of a locked or hidden chat. Takes the messages lock.
pub(crate) fn private_key(key: &[u8]) -> bool {
    let Some(peer) = peer(key) else { return false };
    if crate::locked::hidden::chat_with(&peer).is_some() {
        return true;
    }
    let conn = crate::state::core().db.messages().lock();
    crate::chats::conversation::Conversation::find_direct(&conn, &peer)
        .ok()
        .flatten()
        .is_some_and(|c| store::vault::is_private_tx(&conn, &c).unwrap_or(true))
}

/// After the commit: screens refresh, and a block made elsewhere also drops their request here.
pub(super) fn applied(e: &Entry) {
    crate::people::profile::notify_changed();
    if [&b"profile-key:"[..], b"profile-sharing:", b"profile-sent:", b"profile-host:"].iter().any(|p| e.key.starts_with(p)) {
        crate::people::profile_sync::store::wake();
    }
    if e.key == crate::people::consent::RELAY_ONLY.as_bytes() {
        crate::net::p2p::drop_refused();
    }
    if e.key == b"privacy_presence" {
        crate::state::core().spawn(async {
            if let Err(error) = crate::people::presence::refresh_consents().await {
                log::warn!("PRESENCE: synced visibility deferred: {error}");
            }
        });
    }
    if let Some(who) = peer(&e.key).filter(|_| e.key.starts_with(b"profile-peer:")) {
        crate::people::profile_sync::store::invalidate(who);
    }
    if let Some(who) = peer(&e.key).filter(|_| e.key.starts_with(b"blocked:") && !e.deleted)
        && crate::people::requests::is_request(&who)
    {
        crate::state::core().spawn(async move {
            if let Err(err) = crate::api::messaging::forget_contact(who.to_vec()).await {
                log::warn!("SYNC: blocked request not removed: {err:?}");
            }
        });
    }
}

pub(super) fn apply(conn: &Connection, e: &Entry) -> Result<()> {
    let Ok(key) = std::str::from_utf8(&e.key) else { return Ok(()) };
    if collection(key) != Some(e.collection) {
        return Ok(());
    }
    match (e.deleted, std::str::from_utf8(&e.value)) {
        (false, Ok(value)) => app_prefs::set_tx(conn, key, value),
        _ => app_prefs::remove_tx(conn, key),
    }
}

/// For one that came while this app was too old to know it.
pub(super) fn ensure(e: &Entry) {
    if !private_key(&e.key)
        && let Err(err) = apply(&crate::state::core().db.messages().lock(), e)
    {
        log::warn!("SYNC: pref not applied: {err}");
    }
}

/// The synced prefs this device already holds, for the first seeding.
pub(super) fn held(conn: &Connection) -> Result<Vec<super::Held>> {
    Ok(app_prefs::dump_all_tx(conn)?
        .into_iter()
        .filter_map(|(k, v)| Some((collection(&k)?, k.into_bytes(), v.into_bytes())))
        .collect())
}
