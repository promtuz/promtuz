//! `chat_state`: per-chat pin, mute and read mark (spec 7.4). Each is its own key, so changes
//! made apart on two devices both survive.

use anyhow::Result;
use common::proto::sync::{Collection, Entry};
use rusqlite::Connection;

use crate::state::core;

const FLAGS: [(&[u8], &str); 2] = [(b"pin:", "pinned"), (b"mute:", "muted")];

const READ: &[u8] = b"read:";

pub(super) fn apply(conn: &Connection, e: &Entry) -> Result<()> {
    if let Some(chat) = e.key.strip_prefix(READ).and_then(|k| <[u8; 32]>::try_from(k).ok()) {
        return apply_read(conn, &chat, e);
    }
    for (prefix, column) in FLAGS {
        let Some(chat) = e.key.strip_prefix(prefix).and_then(|k| <[u8; 32]>::try_from(k).ok()) else {
            continue;
        };
        let Some(conversation) = super::chat_of(conn, &chat) else { return Ok(()) };
        if crate::privacy::is_private_tx(conn, &conversation)? {
            return Ok(());
        }
        let on = !e.deleted && e.value.first() == Some(&1);
        conn.execute(
            &format!("UPDATE conversations SET {column} = ?2 WHERE id = ?1"),
            (conversation.as_slice(), on),
        )?;
    }
    Ok(())
}

/// A chat's pin or mute (`column`) changed here. Locked chats keep theirs to this device.
pub(crate) fn changed(conversation: &[u8; 16], column: &str) -> Result<()> {
    let me = crate::data::identity::Identity::local_ipk();
    let found = {
        let conn = core().db.messages().lock();
        if crate::privacy::is_private_tx(&conn, conversation)? {
            return Ok(());
        }
        super::chat_key(&conn, conversation, me).zip(crate::data::conversation::Conversation::get_tx(&conn, conversation))
    };
    let Some((chat, row)) = found else { return Ok(()) };
    let Some((prefix, on)) =
        FLAGS.iter().zip([row.pinned, row.muted]).find(|((_, c), _)| *c == column).map(|((p, _), on)| (*p, on))
    else {
        return Ok(());
    };
    super::write(Collection::ChatState, [prefix, &chat].concat(), Some(vec![u8::from(on)]))
}

/// Pins and mutes this device already holds, for the first seeding.
pub(super) fn held(conn: &Connection, me: Option<[u8; 32]>) -> Result<Vec<(Collection, Vec<u8>, Vec<u8>)>> {
    let mut stmt = conn.prepare("SELECT id, pinned, muted FROM conversations WHERE pinned = 1 OR muted = 1")?;
    let rows: Vec<([u8; 16], bool, bool)> =
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
    let mut out = Vec::new();
    for (conversation, pinned, muted) in rows {
        if crate::privacy::is_private_tx(conn, &conversation)? {
            continue;
        }
        let Some(chat) = super::chat_key(conn, &conversation, me) else { continue };
        for ((prefix, _), on) in FLAGS.iter().zip([pinned, muted]) {
            if on {
                out.push((Collection::ChatState, [*prefix, &chat].concat(), vec![1]));
            }
        }
    }
    Ok(out)
}

/// Messages read through `upto` here. The mark orders by the highest relay stamp read, the same
/// on every device, and names `upto` so each device reads through it in its own arrival order.
pub(crate) fn read(conversation: &[u8; 16], upto: &[u8; 16]) -> Result<()> {
    let me = crate::data::identity::Identity::local_ipk();
    let found = {
        let conn = core().db.messages().lock();
        if crate::privacy::is_private_tx(&conn, conversation)? {
            return Ok(());
        }
        let stamp: Option<u64> = conn.query_row(
            "SELECT MAX(COALESCE(accepted_at_ms, timestamp * 1000)) FROM messages
             WHERE conversation_id = ?1 AND outgoing = 0 AND system = 0
             AND rowid <= (SELECT rowid FROM messages WHERE conversation_id = ?1 AND dispatch_id = ?2 AND outgoing = 0)",
            (conversation.as_slice(), upto.as_slice()),
            |r| r.get(0),
        )?;
        super::chat_key(&conn, conversation, me).zip(stamp)
    };
    let Some((chat, stamp)) = found else { return Ok(()) };
    super::write(Collection::ChatState, [READ, &chat].concat(), Some([&stamp.to_be_bytes()[..], upto].concat()))
}

/// Reads what another device read, without read receipts from here (spec 7.5). Waits for the
/// mark's message if it hasn't arrived; then everything that arrived before it is read.
fn apply_read(conn: &Connection, chat: &[u8; 32], e: &Entry) -> Result<()> {
    if e.deleted || e.value.len() != 24 {
        return Ok(());
    }
    let upto = &e.value[8..];
    let Some(conversation) = super::chat_of(conn, chat) else { return Ok(()) };
    if crate::privacy::is_private_tx(conn, &conversation)? {
        return Ok(());
    }
    let through = "conversation_id = ?1 AND outgoing = 0
        AND rowid <= (SELECT rowid FROM messages WHERE conversation_id = ?1 AND dispatch_id = ?2 AND outgoing = 0)";
    let args = (conversation.as_slice(), upto);
    conn.execute(
        &format!(
            "UPDATE incoming_receipts SET is_read = 1 WHERE is_read = 0 AND message_id IN
             (SELECT id FROM messages WHERE deleted = 0 AND system = 0 AND {through})"
        ),
        args,
    )?;
    conn.execute(&format!("UPDATE messages SET notification_seen = 1 WHERE notification_seen = 0 AND {through}"), args)?;
    Ok(())
}

pub(super) fn is_read_key(key: &[u8]) -> bool {
    key.starts_with(READ)
}

/// An incoming message was stored: keep its relay stamp, and if another device's read mark was
/// waiting for it, apply the mark now.
pub(crate) fn arrived(
    conn: &Connection, conversation: &[u8; 16], author: &[u8; 32], dispatch: &[u8; 16], accepted_at_ms: u64,
) -> Result<()> {
    if conn.execute(
        "UPDATE messages SET accepted_at_ms = ?3
         WHERE conversation_id = ?1 AND dispatch_id = ?2 AND outgoing = 0 AND accepted_at_ms IS NULL",
        (conversation.as_slice(), dispatch.as_slice(), accepted_at_ms),
    )? == 0
    {
        return Ok(());
    }
    let Some(row) = crate::data::conversation::Conversation::get_tx(conn, conversation) else { return Ok(()) };
    let chat: [u8; 32] = match row.kind {
        crate::data::conversation::KIND_DIRECT => *author,
        crate::data::conversation::KIND_GROUP => match row.mls_group_id.and_then(|g| g.try_into().ok()) {
            Some(g) => g,
            None => return Ok(()),
        },
        _ => return Ok(()),
    };
    match super::load(conn, Collection::ChatState, &[READ, &chat].concat())? {
        Some(mark) if mark.value.get(8..) == Some(dispatch.as_slice()) => apply_read(conn, &chat, &mark),
        _ => Ok(()),
    }
}
