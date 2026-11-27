//! `chat_state`: per-chat pin and mute now; read and cleared marks join with `accepted_at_ms`
//! (spec 7.4). Each flag is its own key, so changes made apart on two devices both survive.

use anyhow::Result;
use common::proto::sync::{Collection, Entry};
use rusqlite::Connection;

use crate::state::core;

const FLAGS: [(&[u8], &str); 2] = [(b"pin:", "pinned"), (b"mute:", "muted")];

pub(super) fn apply(conn: &Connection, e: &Entry) -> Result<()> {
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
