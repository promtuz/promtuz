//! `contacts` rows (`contact:<hex>`): who we added, their name and whether the pair is confirmed.
//! Written only on what the user does here: add, accept, forget. Pairing itself runs in the pair
//! group every device of ours is in, and a stranger's request reaches each device on its own.

use anyhow::Result;
use common::proto::sync::{Collection, Entry};
use log::warn;

use crate::people::contact::Contact;
use crate::people::contact::PAIR_STATUS_PAIRED;
use crate::people::contact::PAIR_STATUS_PENDING;
use crate::people::contact::PAIR_STATUS_REQUEST;
use crate::db::peers::ContactRow;
use crate::chats::conversation::Conversation;
use crate::state::core;

pub(super) const PREFIX: &str = "contact:";

fn key(ipk: &[u8; 32]) -> String {
    format!("{PREFIX}{}", hex::encode(ipk))
}

/// Whether `ipk` belongs to a locked chat. Ask before forgetting them, while the chat still exists.
pub(crate) fn private(ipk: &[u8; 32]) -> bool {
    super::prefs::private_key(key(ipk).as_bytes())
}

/// What we hold for `ipk` changed here: added, accepted or forgotten. A declined or requesting
/// row isn't ours to share, and only a row that is gone becomes a deletion.
pub(crate) fn changed(ipk: &[u8; 32]) -> Result<()> {
    if private(ipk) {
        return Ok(());
    }
    let value = match Contact::get(ipk).map(|c| c.inner) {
        Some(c) if matches!(c.status, PAIR_STATUS_PENDING | PAIR_STATUS_PAIRED) => {
            Some([&[c.status], c.name.as_bytes()].concat())
        },
        Some(_) => return Ok(()),
        None => None,
    };
    super::write(Collection::Contacts, key(ipk).into_bytes(), value)
}

/// The contacts this device holds, for the first seeding.
pub(super) fn held() -> Vec<(Collection, Vec<u8>, Vec<u8>)> {
    Contact::list()
        .into_iter()
        .filter(|c| matches!(c.status, PAIR_STATUS_PENDING | PAIR_STATUS_PAIRED))
        .map(|c| (Collection::Contacts, key(&c.ipk).into_bytes(), [&[c.status], c.name.as_bytes()].concat()))
        .collect()
}

fn peer(e: &Entry) -> Option<[u8; 32]> {
    let hex = e.key.strip_prefix(PREFIX.as_bytes())?;
    hex::decode(hex).ok()?.try_into().ok()
}

pub(super) fn is_contact_key(key: &[u8]) -> bool {
    key.starts_with(PREFIX.as_bytes())
}

/// After the commit, and again on every announce so a row missed by a crash or a chat that
/// arrived later catches up. Contacts live in their own database.
pub(super) fn ensure(e: &Entry) {
    let Some(ipk) = peer(e) else { return };
    // A locked chat keeps its person here, and a hidden one has no visible row to compare.
    if private(&ipk) {
        return;
    }
    if e.deleted {
        // Their requests since the forget are new; only the contact we shared goes.
        if Contact::get(&ipk).is_some_and(|c| matches!(c.inner.status, PAIR_STATUS_PENDING | PAIR_STATUS_PAIRED)) {
            core().spawn(async move {
                if let Err(err) = crate::api::messaging::forget(ipk, false).await {
                    warn!("SYNC: forgotten contact not removed: {err:?}");
                }
            });
        }
        return;
    }
    let Some((&status, name)) = e.value.split_first() else { return };
    let (true, Ok(name)) = (matches!(status, PAIR_STATUS_PENDING | PAIR_STATUS_PAIRED), std::str::from_utf8(name))
    else {
        return;
    };
    let gid = || {
        let conn = core().db.messages().lock();
        Conversation::find_direct(&conn, &ipk).ok().flatten().and_then(|c| {
            Conversation::get_tx(&conn, &c).and_then(|r| r.mls_group_id).and_then(|g| <[u8; 32]>::try_from(g).ok())
        })
    };
    let held = Contact::get(&ipk).map(|c| c.inner);
    // Added before its pair group reached this device.
    if let Some(c) = &held
        && c.status == PAIR_STATUS_PAIRED
        && status == PAIR_STATUS_PAIRED
        && c.mls_group_id.is_none()
        && let Some(g) = gid()
    {
        let _ = core().db.contacts().lock().execute(
            "UPDATE contacts SET mls_group_id = ?2 WHERE ipk = ?1 AND mls_group_id IS NULL",
            rusqlite::params![ipk.as_slice(), g.as_slice()],
        );
    }
    match held {
        None => {
            let gid = gid();
            let row = ContactRow {
                ipk,
                name: name.to_string(),
                added_at: common::utils::now_secs(),
                mls_group_id: gid,
                status,
                reject_reason: None,
            };
            if let Err(err) = Contact::import_rows_tx(&core().db.contacts().lock(), &[row], false) {
                return warn!("SYNC: contact not added: {err}");
            }
            if let Err(err) = Conversation::for_peer(&ipk) {
                warn!("SYNC: no chat for a synced contact: {err}");
            }
            crate::people::profile::notify_changed();
        },
        // Accepted on another device.
        Some(c) if c.status == PAIR_STATUS_REQUEST && status == PAIR_STATUS_PAIRED => {
            let _ = Contact::accept_request(&ipk);
            crate::people::profile::notify_changed();
        },
        Some(c) if c.name != name => {
            let _ = core().db.contacts().lock().execute(
                "UPDATE contacts SET name = ?2 WHERE ipk = ?1",
                rusqlite::params![ipk.as_slice(), name],
            );
            crate::people::profile::notify_changed();
        },
        Some(_) => {},
    }
}
