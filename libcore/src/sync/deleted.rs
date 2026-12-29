//! `deleted`: delete-for-me, keyed by chat and dispatch id. The value names the sender, so a copy
//! that arrives later is refused even where the message never landed.

use anyhow::Result;
use common::proto::sync::{Collection, Entry};

use crate::chats::message::Message;
use crate::events::{Emittable, messaging::MessageEv};
use crate::state::core;

/// We deleted `target` for ourselves here.
pub(crate) fn changed(conversation: &[u8; 16], target: &[u8; 16], sender: [u8; 32]) -> Result<()> {
    let me = crate::account::identity::Identity::local_ipk();
    let chat = {
        let conn = core().db.messages().lock();
        block(&conn, conversation, target, &sender)?;
        if crate::locked::is_private_tx(&conn, conversation)? {
            return Ok(());
        }
        super::chat_key(&conn, conversation, me)
    };
    let Some(chat) = chat else { return Ok(()) };
    super::write(Collection::Deleted, [chat.as_slice(), target].concat(), Some(sender.to_vec()))
}

fn block(conn: &rusqlite::Connection, conversation: &[u8; 16], target: &[u8; 16], sender: &[u8; 32]) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO message_deletions (conversation_id, sender_ipk, dispatch_id) VALUES (?1, ?2, ?3)",
        (conversation.as_slice(), sender.as_slice(), target.as_slice()),
    )?;
    Ok(())
}

fn parse(e: &Entry) -> Option<([u8; 32], [u8; 16], [u8; 32])> {
    if e.deleted || e.key.len() != 48 {
        return None;
    }
    let (chat, target) = e.key.split_at(32);
    Some((chat.try_into().ok()?, target.try_into().ok()?, e.value.as_slice().try_into().ok()?))
}

/// Inside the sync transaction: the marker that refuses a late copy.
pub(super) fn apply(conn: &rusqlite::Connection, e: &Entry) -> Result<()> {
    let Some((chat, target, sender)) = parse(e) else { return Ok(()) };
    match super::chat_of(conn, &chat) {
        Some(conversation) if !crate::locked::is_private_tx(conn, &conversation)? => {
            block(conn, &conversation, &target, &sender)
        },
        _ => Ok(()),
    }
}

/// After the commit, since removing a message also releases its media.
pub(super) fn remove(e: &Entry) {
    let Some((chat, target, _)) = parse(e) else { return };
    let conversation = {
        let conn = core().db.messages().lock();
        match super::chat_of(&conn, &chat) {
            Some(c) if !crate::locked::is_private_tx(&conn, &c).unwrap_or(true) => c,
            _ => return,
        }
    };
    if let Some(row) = Message::hard_delete(&conversation, &target) {
        MessageEv::Deleted { id: row.id, conversation }.emit();
    }
}

/// A message deleted for us on another device, even before its chat existed here.
pub(crate) fn refused(conn: &rusqlite::Connection, conversation: &[u8; 16], dispatch_id: &[u8; 16]) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sync_state WHERE collection = ?1 AND deleted = 0 AND key IN (
            SELECT CAST(member_ipk || ?3 AS BLOB) FROM conversation_members WHERE conversation_id = ?2
            UNION SELECT CAST(mls_group_id || ?3 AS BLOB) FROM conversations
                WHERE id = ?2 AND kind = ?4 AND mls_group_id IS NOT NULL))",
        (Collection::Deleted as u8, conversation.as_slice(), dispatch_id.as_slice(), crate::chats::conversation::KIND_GROUP),
        |r| r.get(0),
    )?)
}
