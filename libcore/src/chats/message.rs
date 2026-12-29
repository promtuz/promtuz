use anyhow::Result;
use rusqlite::OptionalExtension;
use common::utils::now_secs;
use ulid::Ulid;

use crate::account::backup::MemberReadRow;
use crate::account::backup::ReadRow;
use crate::db::all;
use crate::db::messages::MessageRow;
use crate::db::one;
use crate::state::core;

/// Failed is a send outcome, not progress past sent; delivery and read evidence outrank it.
pub const STATUS_PENDING: u8 = 0;
pub const STATUS_SENT: u8 = 1;
pub const STATUS_FAILED: u8 = 2;
pub const STATUS_DELIVERED: u8 = 3;
pub const STATUS_READ: u8 = 4;
pub const STATUS_PREPARING: u8 = 5;

/// Strictly monotonic within the process, as `now_v7` guarantees, so a "delivered up to X"
/// watermark never covers a later same-ms send.
pub fn next_dispatch_id() -> [u8; 16] {
    uuid::Uuid::now_v7().into_bytes()
}

/// A sender's clock may differ from the relay's by this much before its time is clamped.
const SEND_SKEW_MS: u64 = 5 * 60 * 1000;

/// Rows sort by id, so a message takes its sender's send time and order from its UUIDv7 dispatch
/// id, the same on every device. `accepted` is the relay's stamp in seconds: the time is held
/// within `SEND_SKEW_MS` before it, so a skewed or lying clock moves a message only a little.
fn row_id(conversation_id: &[u8; 16], dispatch_id: &[u8; 16], accepted: Option<u64>) -> Ulid {
    let now = common::utils::now_ms();
    let latest = accepted.map_or(now, |s| (s * 1000 + 999).min(now));
    let v7 = dispatch_id[6] >> 4 == 7 && dispatch_id[8] >> 6 == 0b10;
    if !v7 {
        return Ulid::from_parts(latest, rand::random());
    }
    let mut ms = [0u8; 8];
    ms[2..].copy_from_slice(&dispatch_id[..6]);
    let sent = u64::from_be_bytes(ms);
    // Bytes 6..12 hold the v7 counter that orders one millisecond; the chat id goes into the
    // random rest, since one dispatch id can sit in two of our chats.
    let mut tail = [0u8; 16];
    tail[6..].copy_from_slice(&dispatch_id[6..]);
    for (byte, salt) in tail[12..].iter_mut().zip(conversation_id) {
        *byte ^= salt;
    }
    if sent <= latest && sent + SEND_SKEW_MS >= latest {
        Ulid::from_parts(sent, u128::from_be_bytes(tail))
    } else {
        Ulid::from_parts(sent.clamp(latest.saturating_sub(SEND_SKEW_MS), latest), rand::random())
    }
}

pub(crate) struct SystemLine<'a> {
    pub conversation_id: [u8; 16],
    pub actor:           [u8; 32],
    pub dispatch_id:     &'a [u8; 16],
    pub system:          u8,
    pub target:          &'a str,
    pub timestamp:       u64,
    pub outgoing:        bool,
}

#[derive(Debug, Clone)]
pub struct Message {
    pub inner: MessageRow,
}

impl MessageRow {
    /// Outgoing rows store no sender, so they resolve to `me`.
    pub fn sender(&self, me: &[u8; 32]) -> [u8; 32] {
        self.sender_ipk
            .as_ref()
            .and_then(|v| v.as_slice().try_into().ok())
            .unwrap_or(*me)
    }
}

impl Message {
    pub fn save_outgoing(
        conversation_id: [u8; 16], content: &str, reply_to: Option<[u8; 16]>,
    ) -> Result<Self> {
        let _access = crate::locked::require_access(&conversation_id)?;
        let me = crate::account::identity::Identity::local_ipk();
        let mut conn = core().db.messages().lock();
        let tx = conn.transaction()?;
        let row = Self::save_outgoing_tx(&tx, conversation_id, content, reply_to, me)?;
        tx.commit()?;
        Ok(row)
    }

    pub fn save_outgoing_tx(
        conn: &rusqlite::Connection, conversation_id: [u8; 16], content: &str,
        reply_to: Option<[u8; 16]>, me: Option<[u8; 32]>,
    ) -> Result<Self> {
        if crate::locked::is_private_tx(conn,&conversation_id)? { anyhow::ensure!(core().private_sessions.read().contains_key(&conversation_id),"Chat is locked"); }
        let dispatch_id = next_dispatch_id();
        let id = row_id(&conversation_id, &dispatch_id, None);
        let timestamp = now_secs();
        conn.execute(
            "INSERT INTO messages (id, conversation_id, content, outgoing, timestamp, status, dispatch_id, reply_to) VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6, ?7)",
            (&id.to_string(), conversation_id.as_slice(), crate::locked::seal_tx(conn, &conversation_id, content)?, timestamp, STATUS_PENDING, dispatch_id.as_slice(), reply_to.as_ref().map(|r| r.as_slice())),
        )?;

        // Snapshot failure must roll the message back, not freeze an empty
        // audience. Resolve identity before locking this DB at the call site.
        let recipients = crate::chats::conversation::Conversation::audience_tx(conn, &conversation_id, me)?;
        crate::chats::receipts::snapshot_tx(conn, &id.to_string(), &recipients, true)?;
        Ok(Self {
            inner: MessageRow {
                id: id.into(),
                conversation_id,
                sender_ipk: None,
                content: content.to_string(),
                outgoing: true,
                timestamp,
                status: STATUS_PENDING,
                dispatch_id: dispatch_id.to_vec(),
                edited: false,
                deleted: false,
                reply_to: reply_to.map(|r| r.to_vec()),
                system: crate::db::messages::SYSTEM_NONE,
            },
        })
    }

    /// Our own message, stored on arrival from another of our devices, becomes one we sent.
    pub(crate) fn adopt_own(conversation_id: &[u8; 16], dispatch_id: &[u8; 16]) -> Result<()> {
        let me = crate::account::identity::Identity::local_ipk();
        let mut conn = core().db.messages().lock();
        let tx = conn.transaction()?;
        // Only a row still stored as incoming, so a redelivery after a crash finishes the flip.
        let id: Option<String> = tx
            .query_row(
                "UPDATE messages SET outgoing = 1, sender_ipk = NULL, status = ?3, notification_seen = 1
                 WHERE conversation_id = ?1 AND dispatch_id = ?2 AND outgoing = 0 RETURNING id",
                (conversation_id.as_slice(), dispatch_id.as_slice(), STATUS_SENT),
                |r| r.get(0),
            )
            .optional()?;
        let Some(id) = id else { return Ok(()) };
        tx.execute("DELETE FROM incoming_receipts WHERE message_id = ?1", [&id])?;
        let recipients = crate::chats::conversation::Conversation::audience_tx(&tx, conversation_id, me)?;
        crate::chats::receipts::snapshot_tx(&tx, &id, &recipients, true)?;
        tx.execute("UPDATE message_recipients SET send_status = ?2 WHERE message_id = ?1", (&id, STATUS_SENT))?;
        tx.commit()?;
        Ok(())
    }

    /// `sender` is the MLS leaf credential that wrote it, not the outer envelope sender.
    /// `Ok(None)` means it is already stored or was deleted.
    pub fn save_incoming(
        conversation_id: [u8; 16], sender: [u8; 32], dispatch_id: &[u8; 16], content: &str,
        timestamp: u64, reply_to: Option<[u8; 16]>,
    ) -> Result<Option<Self>> {
        let mut conn = core().db.messages().lock();
        let tx = conn.transaction()?;
        let row = Self::save_incoming_tx(
            &tx,
            conversation_id,
            sender,
            dispatch_id,
            content,
            timestamp,
            reply_to,
        )?;
        tx.commit()?;
        Ok(row)
    }

    pub fn save_incoming_tx(
        conn: &rusqlite::Connection, conversation_id: [u8; 16], sender: [u8; 32],
        dispatch_id: &[u8; 16], content: &str, timestamp: u64, reply_to: Option<[u8; 16]>,
    ) -> Result<Option<Self>> {
        if crate::sync::deleted::refused(conn, &conversation_id, dispatch_id)? {
            return Ok(None);
        }
        let id = row_id(&conversation_id, dispatch_id, Some(timestamp));
        let changed = conn.execute(
            "INSERT INTO messages (id, conversation_id, sender_ipk, content, outgoing, timestamp, status, dispatch_id, reply_to, notification_seen)
             SELECT ?1, ?2, ?3, ?4, 0, ?5, ?6, ?7, ?8, 0
             WHERE NOT EXISTS (SELECT 1 FROM message_deletions
                 WHERE conversation_id = ?2 AND sender_ipk = ?3 AND dispatch_id = ?7)
             ON CONFLICT(conversation_id, dispatch_id) DO NOTHING",
            (&id.to_string(), conversation_id.as_slice(), sender.as_slice(), crate::locked::seal_tx(conn, &conversation_id, content)?, timestamp, STATUS_SENT, dispatch_id.as_slice(), reply_to.as_ref().map(|r| r.as_slice())),
        )?;

        if changed == 0 {
            return Ok(None);
        }

        crate::chats::receipts::arrived_tx(conn, &id.to_string(), now_secs())?;
        Ok(Some(Self {
            inner: MessageRow {
                id: id.into(),
                conversation_id,
                sender_ipk: Some(sender.to_vec()),
                content: content.to_string(),
                outgoing: false,
                timestamp,
                status: STATUS_SENT,
                dispatch_id: dispatch_id.to_vec(),
                edited: false,
                deleted: false,
                reply_to: reply_to.map(|r| r.to_vec()),
                system: crate::db::messages::SYSTEM_NONE,
            },
        }))
    }

    pub fn get_by_dispatch(conversation_id: &[u8; 16], dispatch_id: &[u8; 16]) -> Option<Self> {
        let conn = core().db.messages().lock();
        conn.query_row(
            "SELECT * FROM messages WHERE conversation_id = ?1 AND dispatch_id = ?2 AND outgoing = 1",
            (conversation_id.as_slice(), dispatch_id.as_slice()),
            MessageRow::from_row,
        )
        .ok()
        .map(|inner| Self { inner })
    }

    /// Any live, non-system message, either direction.
    pub fn get_live(conversation_id: &[u8; 16], dispatch_id: &[u8; 16]) -> Option<Self> {
        let conn = core().db.messages().lock();
        conn.query_row(
            "SELECT * FROM messages WHERE conversation_id = ?1 AND dispatch_id = ?2 AND deleted = 0 AND system = 0",
            (conversation_id.as_slice(), dispatch_id.as_slice()),
            MessageRow::from_row,
        )
        .ok()
        .map(|inner| Self { inner })
    }

    pub fn forwarded_from(conversation_id: &[u8; 16], dispatch_id: &[u8]) -> Result<Option<String>> {
        let conn = core().db.messages().lock();
        let from: Option<String> = conn.query_row(
            "SELECT forwarded_from FROM messages WHERE conversation_id = ?1 AND dispatch_id = ?2",
            (conversation_id.as_slice(), dispatch_id),
            |r| r.get(0),
        ).optional()?.flatten();
        from.map(|f| crate::locked::open_text_if_sealed(conversation_id, f)).transpose()
    }

    pub fn forward_origins(conversation_id: &[u8; 16]) -> Result<Vec<(Vec<u8>, String)>> {
        let rows: Vec<(Vec<u8>, String)> = all(
            &core().db.messages().lock(),
            "SELECT dispatch_id, forwarded_from FROM messages WHERE conversation_id = ?1 AND forwarded_from IS NOT NULL",
            [conversation_id.as_slice()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        rows.into_iter()
            .map(|(d, f)| Ok((d, crate::locked::open_text_if_sealed(conversation_id, f)?)))
            .collect()
    }

    pub fn set_forwarded_tx(
        conn: &rusqlite::Connection, conversation_id: &[u8; 16], dispatch_id: &[u8], from: &str,
    ) -> Result<()> {
        conn.execute(
            "UPDATE messages SET forwarded_from = ?3 WHERE conversation_id = ?1 AND dispatch_id = ?2",
            (conversation_id.as_slice(), dispatch_id, crate::locked::seal_tx(conn, conversation_id, from)?),
        )?;
        Ok(())
    }

    /// Fail unaccepted recipients without overwriting anyone's receipt.
    pub fn mark_failed(id: &Ulid) {
        if let Err(e) = crate::chats::receipts::fail_pending(&id.to_string()) {
            log::warn!("MESSAGE: could not persist failure: {e}");
        }
    }

    /// Delete for everyone, media included, under the same authorship guard as revisions.
    pub fn apply_delete(
        conversation_id: &[u8; 16], dispatch_id: &[u8], own: bool, author: Option<&[u8; 32]>,
    ) -> Option<MessageRow> {
        if !own && let Some(author) = author {
            return Self::receive_delete(conversation_id, &dispatch_id.try_into().ok()?, author)
                .ok()
                .flatten();
        }
        let mut conn = core().db.messages().lock();
        let tx = conn.transaction().ok()?;
        let n = tx
            .execute(
                "UPDATE messages SET content = '', deleted = 1, edited = 0 \
                 WHERE conversation_id = ?1 AND dispatch_id = ?2 AND outgoing = ?3 \
                   AND (?4 IS NULL OR sender_ipk = ?4)",
                (conversation_id.as_slice(), dispatch_id, own, author.map(|a| a.as_slice())),
            )
            .ok()?;
        if n == 0 {
            return None;
        }
        let orphan = crate::chats::media::drop_row_tx(&tx, conversation_id, dispatch_id).ok()?;
        tx.commit().ok()?;
        crate::chats::media::unlink_orphaned(core(), &conn, orphan.as_slice());
        conn.query_row(
            "SELECT * FROM messages WHERE conversation_id = ?1 AND dispatch_id = ?2",
            (conversation_id.as_slice(), dispatch_id),
            MessageRow::from_row,
        )
        .ok()
    }

    /// Records the author's deletion even before the post arrives, so it never appears. Files are
    /// unlinked only after commit.
    pub(crate) fn receive_delete(
        conversation_id: &[u8; 16], dispatch_id: &[u8; 16], author: &[u8; 32],
    ) -> Result<Option<MessageRow>> {
        let mut conn = core().db.messages().lock();
        let tx = conn.transaction()?;
        let (row, orphan) = Self::receive_delete_tx(&tx, conversation_id, dispatch_id, author)?;
        tx.commit()?;
        crate::chats::media::unlink_orphaned(core(), &conn, orphan.as_slice());
        Ok(row)
    }

    fn receive_delete_tx(
        tx: &rusqlite::Transaction<'_>, conversation_id: &[u8; 16], dispatch_id: &[u8; 16],
        author: &[u8; 32],
    ) -> Result<(Option<MessageRow>, crate::chats::media::MediaFileIds)> {
        tx.execute(
            "INSERT OR IGNORE INTO message_deletions (conversation_id, sender_ipk, dispatch_id)
             VALUES (?1, ?2, ?3)",
            (conversation_id.as_slice(), author.as_slice(), dispatch_id.as_slice()),
        )?;
        let n = tx.execute(
            "UPDATE messages SET content = '', deleted = 1, edited = 0
             WHERE conversation_id = ?1 AND dispatch_id = ?2 AND outgoing = 0
               AND sender_ipk = ?3 AND deleted = 0",
            (conversation_id.as_slice(), dispatch_id.as_slice(), author.as_slice()),
        )?;
        if n == 0 {
            return Ok((None, Default::default()));
        }
        let orphan = crate::chats::media::drop_row_tx(tx, conversation_id, dispatch_id)?;
        let row = tx.query_row(
            "SELECT * FROM messages WHERE conversation_id = ?1 AND dispatch_id = ?2",
            (conversation_id.as_slice(), dispatch_id.as_slice()),
            MessageRow::from_row,
        )?;
        Ok((Some(row), orphan))
    }

    /// Delete for me: local only, media included.
    pub fn hard_delete(conversation_id: &[u8; 16], dispatch_id: &[u8]) -> Option<MessageRow> {
        let mut conn = core().db.messages().lock();
        let tx = conn.transaction().ok()?;
        let row = tx
            .query_row(
                "SELECT * FROM messages WHERE conversation_id = ?1 AND dispatch_id = ?2",
                (conversation_id.as_slice(), dispatch_id),
                MessageRow::from_row,
            )
            .ok()?;
        tx.execute(
            "DELETE FROM messages WHERE conversation_id = ?1 AND dispatch_id = ?2",
            (conversation_id.as_slice(), dispatch_id),
        )
        .ok()?;
        let orphan = crate::chats::media::drop_row_tx(&tx, conversation_id, dispatch_id).ok()?;
        tx.commit().ok()?;
        crate::chats::media::unlink_orphaned(core(), &conn, orphan.as_slice());
        Some(row)
    }

    /// Record every notice for one signed transition atomically. The marker
    /// survives clearing history, so recovery cannot recreate cleared notices.
    pub(crate) fn record_group_change(
        conversation: [u8; 16], change: [u8; 32], actor: [u8; 32], rows: &[(u8, String)], ts: u64,
    ) -> Result<Option<Vec<Self>>> {
        use sha2::Digest;
        use sha2::Sha256;
        let mut conn = core().db.messages().lock();
        let tx = conn.transaction()?;
        if tx.execute(
            "INSERT OR IGNORE INTO group_events(conversation_id,change_id) VALUES(?1,?2)",
            rusqlite::params![conversation, change],
        )? == 0
        {
            return Ok(None);
        }
        let ours = crate::account::identity::Identity::get().is_some_and(|i| i.ipk() == actor);
        let mut saved = Vec::new();
        for (code, target) in rows {
            let hash =
                Sha256::digest(postcard::to_allocvec(&(conversation, change, code, target))?);
            let did: [u8; 16] = hash[..16].try_into()?;
            let line = SystemLine {
                conversation_id: conversation,
                actor,
                dispatch_id: &did,
                system: *code,
                target,
                timestamp: ts,
                outgoing: ours,
            };
            if let Some(row) = Self::save_system_tx(&tx, line, Some(&change))? {
                saved.push(row);
            }
        }
        tx.commit()?;
        Ok(Some(saved))
    }

    pub(crate) fn reconcile_group_events(
        conversation: &[u8; 16], accepted: &[[u8; 32]],
    ) -> Result<()> {
        let mut conn = core().db.messages().lock();
        let tx = conn.transaction()?;
        let stored: Vec<[u8; 32]> = all(
            &tx,
            "SELECT DISTINCT group_change FROM messages WHERE conversation_id=?1 AND group_change IS NOT NULL",
            [conversation],
            |r| r.get(0),
        )?;
        for change in stored {
            if !accepted.contains(&change) {
                tx.execute(
                    "DELETE FROM messages WHERE conversation_id=?1 AND group_change=?2",
                    rusqlite::params![conversation, change],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// `target`, stored as the content, is the affected member's hex IPK or the new title.
    pub fn save_system(
        conversation_id: [u8; 16], actor: [u8; 32], dispatch_id: &[u8; 16], system: u8,
        target: &str, timestamp: u64, outgoing: bool,
    ) -> Result<Option<Self>> {
        let conn = core().db.messages().lock();
        let line = SystemLine { conversation_id, actor, dispatch_id, system, target, timestamp, outgoing };
        Self::save_system_tx(&conn, line, None)
    }

    pub(crate) fn save_system_tx(
        conn: &rusqlite::Connection, line: SystemLine<'_>, group_change: Option<&[u8; 32]>,
    ) -> Result<Option<Self>> {
        let SystemLine { conversation_id, actor, dispatch_id, system, target, timestamp, outgoing } = line;
        let id = row_id(&conversation_id, dispatch_id, Some(timestamp));
        let changed = conn.execute(
            "INSERT INTO messages (id, conversation_id, sender_ipk, content, outgoing, timestamp, status, dispatch_id, system, group_change) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) \
             ON CONFLICT(conversation_id, dispatch_id) DO NOTHING",
            (
                &id.to_string(),
                conversation_id.as_slice(),
                actor.as_slice(),
                crate::locked::seal_tx(conn, &conversation_id, target)?,
                outgoing,
                timestamp,
                STATUS_SENT,
                dispatch_id.as_slice(),
                system,
                group_change.map(|c| c.as_slice()),
            ),
        )?;
        if changed == 0 {
            return Ok(None);
        }
        Ok(Some(Self {
            inner: MessageRow {
                id: id.into(),
                conversation_id,
                sender_ipk: Some(actor.to_vec()),
                content: target.to_string(),
                outgoing,
                timestamp,
                status: STATUS_SENT,
                dispatch_id: dispatch_id.to_vec(),
                edited: false,
                deleted: false,
                reply_to: None,
                system,
            },
        }))
    }

    /// The bytes of a postcard `Vec<MessageRow>`.
    pub(crate) fn pack_all_tx(conn: &rusqlite::Connection) -> Result<Vec<u8>> {
        const OPEN: &str = "FROM messages WHERE conversation_id NOT IN (SELECT conversation_id FROM private_conversations)";
        let count: usize = conn.query_row(&format!("SELECT COUNT(*) {OPEN}"), [], |r| r.get(0))?;
        let mut out = postcard::to_allocvec(&count)?;
        for row in conn.prepare(&format!("SELECT * {OPEN} ORDER BY id ASC"))?.query_map([], MessageRow::from_row)? {
            out = postcard::to_extend(&row?, out)?;
        }
        Ok(out)
    }

    pub fn import_rows_tx(conn: &rusqlite::Connection, rows: &[MessageRow]) -> Result<usize> {
        let mut n = 0usize;
        for r in rows {
            n += conn.execute(
                "INSERT OR IGNORE INTO messages \
                 (id, conversation_id, sender_ipk, content, outgoing, timestamp, status, dispatch_id, edited, deleted, reply_to, system) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                (
                    &r.id,
                    r.conversation_id.as_slice(),
                    &r.sender_ipk,
                    crate::locked::seal_tx(conn, &r.conversation_id, &r.content)?,
                    r.outgoing,
                    r.timestamp,
                    r.status,
                    &r.dispatch_id,
                    r.edited,
                    r.deleted,
                    &r.reply_to,
                    r.system,
                ),
            )?;
        }
        Ok(n)
    }

    /// After a declined pair: our sends went to a group the peer never joined.
    pub fn mark_all_failed_in(conversation_id: &[u8; 16]) {
        if let Err(e) = crate::chats::receipts::reject_conversation(conversation_id) {
            log::warn!("MESSAGE: could not persist declined-message outcomes: {e}");
        }
    }

    pub fn count_in(conversation_id: &[u8; 16]) -> u32 {
        let conn = core().db.messages().lock();
        conn.query_row(
            "SELECT COUNT(*) FROM messages WHERE conversation_id = ?1 AND deleted = 0",
            [conversation_id.as_slice()],
            |r| r.get::<_, i64>(0),
        )
        .map(|n| n as u32)
        .unwrap_or(0)
    }

    pub fn last_status_in(conversation_id: &[u8; 16]) -> Option<u8> {
        let conn = core().db.messages().lock();
        conn.query_row(
            "SELECT status FROM messages WHERE conversation_id = ?1 AND deleted = 0 ORDER BY id DESC LIMIT 1",
            [conversation_id.as_slice()],
            |r| r.get::<_, i64>(0),
        )
        .ok()
        .map(|s| s as u8)
    }

    pub fn get_messages(
        conversation_id: &[u8; 16], limit: u32, before_id: &str,
    ) -> Vec<MessageRow> {
        Self::get_messages_tx(&core().db.messages().lock(), conversation_id, limit, before_id)
            .unwrap_or_default()
    }

    pub(crate) fn get_messages_tx(
        conn: &rusqlite::Connection, conversation_id: &[u8; 16], limit: u32, before_id: &str,
    ) -> rusqlite::Result<Vec<MessageRow>> {
        let mut rows = if before_id.is_empty() {
            all(
                conn,
                "SELECT * FROM messages WHERE conversation_id = ?1 AND deleted = 0 ORDER BY id DESC LIMIT ?2",
                (conversation_id.as_slice(), limit),
                MessageRow::from_row,
            )
        } else {
            all(
                conn,
                "SELECT * FROM messages WHERE conversation_id = ?1 AND deleted = 0 AND id < ?2 ORDER BY id DESC LIMIT ?3",
                (conversation_id.as_slice(), before_id, limit),
                MessageRow::from_row,
            )
        }?;
        rows.reverse();
        Ok(rows)
    }

    /// Each hit carries how many messages are newer, so a window can widen to it. SQLite's LIKE
    /// folds case for ASCII only.
    pub fn search(conversation_id: &[u8; 16], query: &str, limit: u32) -> Vec<([u8; 16], u32)> {
        let needle = query.trim();
        if needle.is_empty() {
            return Vec::new();
        }
        if crate::locked::is_private(conversation_id) {
            let rows=Self::get_messages(conversation_id,u32::MAX, "");
            let needle=needle.to_ascii_lowercase();
            return rows.into_iter().rev().enumerate().filter_map(|(newer,row)| {
                if row.system!=0 || !row.content.to_ascii_lowercase().contains(&needle) { return None }
                Some((row.dispatch_id.as_slice().try_into().ok()?,newer as u32))
            }).take(limit as usize).collect();
        }
        let pattern =
            format!("%{}%", needle.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
        let hits = all(
            &core().db.messages().lock(),
            "SELECT m.dispatch_id, \
                    (SELECT COUNT(*) FROM messages n \
                      WHERE n.conversation_id = m.conversation_id AND n.deleted = 0 AND n.id > m.id) \
             FROM messages m \
             WHERE m.conversation_id = ?1 AND m.deleted = 0 AND m.system = 0 \
               AND m.content LIKE ?2 ESCAPE '\\' \
             ORDER BY m.id DESC LIMIT ?3",
            (conversation_id.as_slice(), pattern, limit),
            |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, u32>(1)?)),
        )
        .unwrap_or_default();
        // A restored blob can carry a dispatch id of any length; such a row has no hit to point at.
        hits.into_iter().filter_map(|(did, newer)| Some((did.try_into().ok()?, newer))).collect()
    }

    /// Every chat at once, newest first. Locked chats hold ciphertext, so they are left out.
    pub fn search_all(query: &str, limit: u32) -> Vec<MessageRow> {
        let needle = query.trim();
        if needle.is_empty() {
            return Vec::new();
        }
        let pattern =
            format!("%{}%", needle.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
        all(
            &core().db.messages().lock(),
            "SELECT * FROM messages WHERE deleted = 0 AND system = 0 \
               AND conversation_id NOT IN (SELECT conversation_id FROM private_conversations) \
               AND content LIKE ?1 ESCAPE '\\' ORDER BY id DESC LIMIT ?2",
            (pattern, limit),
            MessageRow::from_row,
        )
        .unwrap_or_default()
    }

    /// Looks for `query` in the text and file names of the next few thousand messages older than `before`, in one chat or all,
    /// and says where to go on. Searching everything at once would keep the database from everyone
    /// else for seconds. Locked chats hold ciphertext, so they are left out.
    pub fn search_some(
        conversation_id: Option<&[u8; 16]>, query: &str, before: &str,
    ) -> Result<Found> {
        search_some(&core().db.messages().lock(), conversation_id, query, before, 5000)
    }

    /// The id of every `step`th message newer than this one, the newest first.
    pub fn steps_to(conversation_id: &[u8; 16], id: &str, step: usize) -> Vec<String> {
        steps_to(&core().db.messages().lock(), conversation_id, id, step).unwrap_or_default()
    }

    /// Window depth of the first message at or after `timestamp`, else of the latest.
    /// Timestamp and id order differ after an offline drain, so pick by timestamp, count by id.
    pub fn position_at_time(
        conversation_id: &[u8; 16], timestamp: u64,
    ) -> Result<Option<(String, Vec<u8>, u32)>> {
        position_at_time(&core().db.messages().lock(), conversation_id, timestamp)
    }

    /// Oldest first, so a reconnect re-sends in send order.
    pub fn pending_outgoing() -> Vec<MessageRow> {
        let rows:Vec<MessageRow>=all(
            &core().db.messages().lock(),
            "SELECT * FROM messages WHERE outgoing = 1 AND status = 0 AND deleted = 0 ORDER BY id ASC", [], MessageRow::from_row,
        ).unwrap_or_default();
        rows.into_iter().filter(|r|crate::locked::require_access(&r.conversation_id).is_ok()).collect()
    }

    pub fn get_conversations() -> Vec<MessageRow> {
        all(
            &core().db.messages().lock(),
            "SELECT m.* FROM conversations c
             JOIN messages m ON m.id = (
                 SELECT id FROM messages WHERE conversation_id = c.id AND deleted = 0 ORDER BY id DESC LIMIT 1
             )
             WHERE c.id NOT IN (SELECT conversation_id FROM private_conversations) ORDER BY m.id DESC",
            [],
            MessageRow::from_row,
        )
        .unwrap_or_default()
    }

    pub fn newest_incoming_dispatch(conversation_id: &[u8; 16]) -> Option<[u8; 16]> {
        let conn = core().db.messages().lock();
        conn.query_row(
            "SELECT dispatch_id FROM messages
             WHERE conversation_id = ?1 AND outgoing = 0
             ORDER BY rowid DESC LIMIT 1",
            [conversation_id.as_slice()],
            |r| r.get(0),
        )
        .ok()
    }

    pub fn unread_counts() -> Vec<([u8; 16], u32)> {
        all(
            &core().db.messages().lock(),
            "SELECT m.conversation_id, COUNT(*) FROM incoming_receipts r
             CROSS JOIN messages m ON m.id = r.message_id
             WHERE r.is_read = 0 AND m.deleted = 0 AND m.system = 0 AND m.conversation_id NOT IN (SELECT conversation_id FROM private_conversations)
             GROUP BY m.conversation_id",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap_or_default()
    }
}

fn steps_to(conn: &rusqlite::Connection, conversation_id: &[u8; 16], id: &str, step: usize) -> rusqlite::Result<Vec<String>> {
    all(
        conn,
        "SELECT id FROM (SELECT id, row_number() OVER (ORDER BY id DESC) AS n FROM messages
         WHERE conversation_id = ?1 AND id > ?2) WHERE n % ?3 = 0 ORDER BY id DESC",
        (conversation_id.as_slice(), id, step as i64),
        |r| r.get(0),
    )
}

/// A file whose name was found, and its size.
pub type NamedFile = (String, u64);
pub type Found = (Vec<(MessageRow, Option<NamedFile>)>, Option<String>);

fn search_some(
    conn: &rusqlite::Connection, conversation_id: Option<&[u8; 16]>, query: &str, before: &str, many: usize,
) -> Result<Found> {
    let query = query.trim().to_lowercase();
    let locked: Vec<[u8; 16]> =
        all(conn, "SELECT conversation_id FROM private_conversations", [], |r| r.get(0))?;
    // The names left out are the ones we give to pictures ourselves.
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT m.*, f.name AS file, f.size AS file_size FROM messages m
         LEFT JOIN message_media f ON f.conversation_id = m.conversation_id AND f.dispatch_id = m.dispatch_id
             AND f.kind = {} AND f.name NOT IN ('photo.avif', 'video.mp4')
         WHERE {} AND m.id < ?2 ORDER BY m.id DESC LIMIT ?3",
        crate::chats::media::KIND_ATTACHMENT,
        if conversation_id.is_some() { "m.conversation_id = ?1" } else { "?1 IS NULL" },
    ))?;
    let before = if before.is_empty() { "~" } else { before };
    let mut rows = stmt.query((conversation_id, before, many))?;
    let (mut found, mut seen, mut last) = (vec![], 0, None);
    while let Some(row) = rows.next()? {
        seen += 1;
        if seen == many {
            last = Some(row.get("id")?);
        }
        let skip = row.get("deleted")? || row.get::<_, u8>("system")? != 0 || locked.contains(&row.get("conversation_id")?);
        if skip {
            continue;
        }
        let file = row.get::<_, Option<String>>("file")?.filter(|name| name.to_lowercase().contains(&query));
        let file = file.map(|name| Ok::<_, rusqlite::Error>((name, row.get("file_size")?))).transpose()?;
        if file.is_some() || row.get_ref("content")?.as_str()?.to_lowercase().contains(&query) {
            found.push((MessageRow::from_row(row)?, file));
        }
    }
    Ok((found, last))
}

fn position_at_time(
    conn: &rusqlite::Connection, conversation: &[u8; 16], timestamp: u64,
) -> Result<Option<(String, Vec<u8>, u32)>> {
    Ok(one(
        conn,
        "SELECT m.id, m.dispatch_id, (SELECT COUNT(*) FROM messages n WHERE n.conversation_id = m.conversation_id AND n.deleted = 0 AND n.id > m.id) \
         FROM messages m WHERE m.conversation_id = ?1 AND m.deleted = 0 \
         ORDER BY CASE WHEN m.timestamp >= ?2 THEN 0 ELSE 1 END, \
                  CASE WHEN m.timestamp >= ?2 THEN m.timestamp END ASC, \
                  m.timestamp DESC, m.id ASC LIMIT 1",
        (conversation.as_slice(), timestamp),
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?)
}

pub fn dump_read_state_tx(
    conn: &rusqlite::Connection,
) -> rusqlite::Result<(Vec<ReadRow>, Vec<MemberReadRow>)> {
    Ok((
        all(conn, "SELECT * FROM read_state", [], ReadRow::from_row)?,
        all(conn, "SELECT * FROM member_read_state", [], MemberReadRow::from_row)?,
    ))
}

/// Watermarks only move forward, so a blob older than the live state changes nothing.
pub fn import_read_state_tx(
    conn: &rusqlite::Connection, mine: &[ReadRow], theirs: &[MemberReadRow],
) -> Result<()> {
    for r in mine {
        conn.execute(
            "INSERT INTO read_state (conversation_id, upto_dispatch_id) VALUES (?1, ?2) \
             ON CONFLICT(conversation_id) \
             DO UPDATE SET upto_dispatch_id = MAX(upto_dispatch_id, excluded.upto_dispatch_id)",
            (r.conversation_id.as_slice(), &r.upto_dispatch_id),
        )?;
    }
    for r in theirs {
        conn.execute(
            "INSERT INTO member_read_state (conversation_id, member_ipk, upto_dispatch_id) \
             VALUES (?1, ?2, ?3) ON CONFLICT(conversation_id, member_ipk) \
             DO UPDATE SET upto_dispatch_id = MAX(upto_dispatch_id, excluded.upto_dispatch_id)",
            (r.conversation_id.as_slice(), r.member_ipk.as_slice(), &r.upto_dispatch_id),
        )?;
    }
    Ok(())
}

impl Message {
    /// Snapshot only unseen, unread arrivals. Message ids avoid sender clock
    /// skew and multiple messages in the same timestamp second.
    pub fn pending_notification_ids(conversation_id: &[u8; 16]) -> Result<Vec<String>> {
        if crate::locked::is_private(conversation_id) { return Ok(Vec::new()) }
        pending_notification_ids(&core().db.messages().lock(), conversation_id)
    }

    /// By conversation, what `pending_notification_ids` gives for each.
    pub fn all_pending_notifications() -> Vec<([u8; 16], String)> {
        let mut rows: Vec<([u8; 16], String)> = all(
            &core().db.messages().lock(),
            // CROSS keeps SQLite on the small index of what is pending.
            "SELECT m.conversation_id, m.id FROM messages m
             CROSS JOIN incoming_receipts r ON r.message_id = m.id
             WHERE m.outgoing = 0 AND m.deleted = 0 AND m.system = 0
               AND m.notification_seen = 0 AND r.is_read = 0",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap_or_default();
        rows.retain(|(conv, _)| !crate::locked::is_private(conv));
        rows
    }

    pub fn mark_notified(ids: &[String]) -> Result<()> {
        let mut conn = core().db.messages().lock();
        let tx = conn.transaction()?;
        mark_notified(&tx, ids)?;
        tx.commit()?;
        Ok(())
    }

    pub fn recent_incoming(conversation_id: &[u8; 16], limit: u32) -> Vec<MessageRow> {
        let mut rows = all(
            &core().db.messages().lock(),
            "SELECT * FROM messages \
             WHERE conversation_id = ?1 AND outgoing = 0 AND deleted = 0 \
             ORDER BY id DESC LIMIT ?2",
            (conversation_id.as_slice(), limit),
            MessageRow::from_row,
        )
        .unwrap_or_default();
        rows.reverse();
        rows
    }
}

fn pending_notification_ids(
    conn: &rusqlite::Connection, conversation_id: &[u8; 16],
) -> Result<Vec<String>> {
    Ok(all(
        conn,
        "SELECT m.id FROM messages m
         JOIN incoming_receipts r ON r.message_id = m.id
         WHERE m.conversation_id = ?1 AND m.outgoing = 0 AND m.deleted = 0 AND m.system = 0
           AND m.notification_seen = 0 AND r.is_read = 0",
        [conversation_id.as_slice()],
        |r| r.get(0),
    )?)
}

fn mark_notified(conn: &rusqlite::Connection, ids: &[String]) -> Result<()> {
    let mut stmt = conn.prepare(
        "UPDATE messages SET notification_seen = 1 WHERE id = ?1 AND notification_seen = 0",
    )?;
    for id in ids { stmt.execute([id])?; }
    Ok(())
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use super::*;
    use crate::chats::conversation::Conversation;
    use crate::test_support::data::open;
    use crate::test_support::data::ulid;
    use crate::test_support::data::with_failing_trigger;

    fn receive_delete(
        conn: &mut Connection, conv: &[u8; 16], target: &[u8; 16], author: &[u8; 32],
    ) -> Result<Option<MessageRow>> {
        let tx = conn.transaction()?;
        let (row, _) = Message::receive_delete_tx(&tx, conv, target, author)?;
        tx.commit()?;
        Ok(row)
    }

    #[test]
    fn a_search_in_steps_finds_each_message_once() {
        let conn = open(crate::db::messages::migrate);
        for i in 0..25u8 {
            let text = if i % 5 == 0 { "Über 100%" } else { "else" };
            conn.execute(
                "INSERT INTO messages (id, conversation_id, content, outgoing, timestamp, status, dispatch_id) VALUES (?1, ?2, ?3, 1, 0, 1, ?4)",
                (ulid(i), [i % 2; 16], text, [i; 16]),
            )
            .unwrap();
        }
        conn.execute("UPDATE messages SET deleted = 1 WHERE id = ?1", [ulid(10)]).unwrap();
        let find = |chat: Option<&[u8; 16]>, query: &str| {
            let (mut ids, mut next) = (vec![], Some(String::new()));
            while let Some(before) = next {
                let (rows, on) = search_some(&conn, chat, query, &before, 4).unwrap();
                ids.extend(rows.into_iter().map(|(row, _)| row.id.to_string()));
                next = on;
            }
            ids
        };
        assert_eq!(find(None, " über 100% "), [20, 15, 5, 0].map(ulid));
        assert_eq!(find(Some(&[1; 16]), "ÜBER"), [15, 5].map(ulid));
        assert!(find(None, "_").is_empty());
        let file = "INSERT INTO message_media (conversation_id, dispatch_id, kind, mime, name, size)
            SELECT conversation_id, dispatch_id, 2, '', ?2, 7 FROM messages WHERE id = ?1";
        for (n, name) in [(1, "Übersicht.PDF"), (2, "photo.avif"), (3, "übersicht.pdf"), (10, "übersicht.pdf")] {
            conn.execute(file, (ulid(n), name)).unwrap();
        }
        assert_eq!(find(None, "übersicht.pdf"), [3, 1].map(ulid));
        assert!(find(None, "photo").is_empty());
        assert_eq!(steps_to(&conn, &[1; 16], &ulid(3), 4).unwrap(), [17, 9].map(ulid));
    }

    /// A deletion can outrun its post, even across MLS catch-up.
    #[test]
    fn early_deletion_is_author_scoped_durable_and_transactional() {
        let (conv, author, other, target) = ([0xD3; 16], [0xD4; 32], [0xD5; 32], [0xD6; 16]);
        let mut conn = open(crate::db::messages::migrate);
        assert!(receive_delete(&mut conn, &conv, &target, &author).unwrap().is_none());

        // A copy of the database knows it, so the ledger is not process memory.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("messages.db");
        conn.execute("VACUUM INTO ?1", [path.to_str().unwrap()]).unwrap();
        let mut conn = Connection::open(&path).unwrap();

        let late = Message::save_incoming_tx(&conn, conv, author, &target, "late", 1, None);
        assert!(late.unwrap().is_none(), "the deleted post never lands");
        let theirs = Message::save_incoming_tx(&conn, conv, other, &target, "same id", 1, None);
        assert!(theirs.unwrap().is_some(), "no member can reserve another's dispatch id");
        assert!(receive_delete(&mut conn, &conv, &target, &author).unwrap().is_none());
        let shown = Message::get_messages_tx(&conn, &conv, 10, "").unwrap();
        assert_eq!(shown.iter().map(|m| m.content.as_str()).collect::<Vec<_>>(), ["same id"]);

        let failed = [0xD7; 16];
        Message::save_incoming_tx(&conn, conv, author, &failed, "keep", 1, None).unwrap();
        with_failing_trigger(&mut conn, "messages", "UPDATE", |conn| {
            assert!(receive_delete(conn, &conv, &failed, &author).is_err());
        });
        let markers: u32 = conn
            .query_row(
                "SELECT COUNT(*) FROM message_deletions WHERE dispatch_id = ?1",
                [failed.as_slice()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(markers, 0, "a failed tombstone leaves no marker behind");

        Conversation::clear_history_tx(&conn, &conv).unwrap();
        let after = Message::save_incoming_tx(&conn, conv, author, &target, "again", 1, None);
        assert!(after.unwrap().is_none(), "the ledger outlives clearing history");
    }

    #[test]
    fn notification_acknowledgement_does_not_consume_a_racing_arrival() {
        let db = open(crate::db::messages::migrate);
        let (conversation, sender) = ([8; 16], [7; 32]);
        let insert = |did: [u8; 16], time| {
            Message::save_incoming_tx(&db, conversation, sender, &did, "message", time, None)
                .unwrap();
        };
        insert([1; 16], 100);
        let first = pending_notification_ids(&db, &conversation).unwrap();
        assert_eq!(first.len(), 1);
        insert([2; 16], 100);
        mark_notified(&db, &first).unwrap();
        let next = pending_notification_ids(&db, &conversation).unwrap();
        assert_eq!(next.len(), 1, "the arrival after the read is still pending");
        assert_ne!(next, first);
        mark_notified(&db, &next).unwrap();
        // An older sender clock and an already-delivered dispatch are distinct cases.
        insert([3; 16], 90);
        insert([2; 16], 100);
        assert_eq!(pending_notification_ids(&db, &conversation).unwrap().len(), 1);
        crate::chats::receipts::read_tx(&db, &conversation, &[3; 16], 110).unwrap();
        assert!(pending_notification_ids(&db, &conversation).unwrap().is_empty());
    }

    #[test]
    fn dispatch_ids_strictly_increase_across_threads() {
        let threads: Vec<_> = (0..4)
            .map(|_| {
                std::thread::spawn(|| (0..1000).map(|_| next_dispatch_id()).collect::<Vec<_>>())
            })
            .collect();
        let mut every = Vec::new();
        for thread in threads {
            let ids = thread.join().unwrap();
            assert!(ids.windows(2).all(|w| w[0] < w[1]), "each caller sees a rising sequence");
            every.extend(ids);
        }
        let n = every.len();
        every.sort();
        every.dedup();
        assert_eq!(every.len(), n, "no two callers get the same id");
    }
}
