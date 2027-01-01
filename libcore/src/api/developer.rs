//! What developer mode shows. It gets copied to others, so no text, names, whole keys or addresses.

use ::store::all;
use ::store::outbox::OpType;
use common::types::bytes::fixed;
use rusqlite::OptionalExtension;
use rusqlite::params;

use crate::chats::conversation;
use crate::chats::conversation::Conversation;
use crate::chats::media;
use crate::chats::message;
use crate::messaging::delivery;
use crate::people::contact::Contact;
use crate::platform::CoreError;
use crate::state::core;

#[derive(Clone)]
pub enum Fact {
    Is(String),
    /// In milliseconds.
    At(u64),
}

/// A title and what is under it.
pub type Part = (String, Vec<(&'static str, Fact)>);

pub struct Found {
    pub chat: Vec<u8>,
    /// `None` when it is the chat itself.
    pub message: Option<Vec<u8>>,
    pub parts: Vec<Part>,
}

/// A copy of something that waits to be sent.
pub struct Waiting {
    pub id: Vec<u8>,
    pub kind: &'static str,
    /// The start of their key, for a message.
    pub to: Option<String>,
    pub tried: u32,
    pub since_ms: u64,
    pub next_ms: u64,
}

fn start(key: &[u8]) -> String {
    hex::encode(&key[..key.len().min(4)])
}

fn is(text: impl ToString) -> Fact {
    Fact::Is(text.to_string())
}

fn yes(on: bool) -> Fact {
    is(if on { "Yes" } else { "No" })
}

fn sent(status: u8) -> Fact {
    is(match status {
        message::STATUS_PENDING => "Waiting",
        message::STATUS_SENT => "Sent",
        message::STATUS_FAILED => "Failed",
        message::STATUS_DELIVERED => "Delivered",
        message::STATUS_READ => "Read",
        message::STATUS_PREPARING => "Preparing",
        _ => "Unknown",
    })
}

fn op(kind: u8) -> &'static str {
    match OpType::from_u8(kind) {
        Some(OpType::Message) => "Message",
        Some(OpType::Welcome) => "Welcome to a chat",
        Some(OpType::KpPublish) => "Our public keys",
        Some(OpType::Control) => "Receipt, edit or other change",
        None => "Unknown",
    }
}

/// The message or chat with this id, or one that begins like it. Of 8 digits, as the logs write
/// them, a message's are its last. Also a group's own id, and a contact's key. `None` for what isn't here or is in a locked chat.
pub fn look_up(id: &str) -> Result<Option<Found>, CoreError> {
    let id: String = id.chars().filter(|it| !it.is_whitespace() && *it != '-').collect::<String>().to_lowercase();
    // Less would be a guess.
    if id.len() < 8 {
        return Ok(None);
    }
    let Ok(from) = hex::decode(&id[..id.len().min(64) & !1]) else { return Ok(None) };
    let mut to = from.clone();
    to.resize(32, 0xFF);
    let range = params![from, to];
    let message: Option<(Vec<u8>, Vec<u8>)> = core().db.messages().lock()
        .query_row("SELECT conversation_id, dispatch_id FROM messages WHERE CASE length(?1) WHEN 4 THEN substr(dispatch_id, 13) = ?1 ELSE dispatch_id BETWEEN ?1 AND ?2 END ORDER BY id DESC LIMIT 1", range, |r| Ok((r.get(0)?, r.get(1)?)))
        .optional().map_err(anyhow::Error::from)?;
    if let Some((chat, message)) = message {
        return inspect(chat, message);
    }
    let person: Option<Vec<u8>> = core().db.contacts().lock()
        .query_row("SELECT ipk FROM contacts WHERE ipk BETWEEN ?1 AND ?2 OR mls_group_id BETWEEN ?1 AND ?2 LIMIT 1", range, |r| r.get(0))
        .optional().map_err(anyhow::Error::from)?;
    let chat: Option<Vec<u8>> = {
        let conn = core().db.messages().lock();
        let chat = conn.query_row("SELECT id FROM conversations WHERE id BETWEEN ?1 AND ?2 OR mls_group_id BETWEEN ?1 AND ?2 LIMIT 1", range, |r| r.get(0)).optional().map_err(anyhow::Error::from)?;
        let person = person.and_then(|it| <[u8; 32]>::try_from(it).ok());
        chat.or_else(|| Conversation::find_direct(&conn, &person?).ok().flatten().map(|it| it.to_vec()))
    };
    let Some(chat) = chat else { return Ok(None) };
    let id = fixed::<16>(&chat, "conversation id")?;
    let Ok(_access) = crate::locked::require_access(&id) else { return Ok(None) };
    Ok(Some(Found { message: None, parts: vec![chat_part(&id)?], chat }))
}

/// All that is known about one message. `None` when it is gone or its chat is locked.
pub fn inspect(chat: Vec<u8>, message: Vec<u8>) -> Result<Option<Found>, CoreError> {
    let (conv, id) = (fixed::<16>(&chat, "conversation id")?, fixed::<16>(&message, "dispatch_id")?);
    let Ok(_access) = crate::locked::require_access(&conv) else { return Ok(None) };
    let (mut parts, mut row_id) = (vec![], String::new());
    {
        let conn = core().db.messages().lock();
        let about = conn.query_row(
            "SELECT id, sender_ipk, length(CAST(content AS BLOB)), outgoing, timestamp, status, edited, deleted, reply_to, system,
                    content_private, forwarded_from IS NOT NULL, accepted_at_ms
             FROM messages WHERE conversation_id = ?1 AND dispatch_id = ?2",
            params![conv, id],
            |r| {
                row_id = r.get(0)?;
                let mut facts = vec![("ID", is(hex::encode(id))), ("Here as", is(&row_id))];
                let ours: bool = r.get(3)?;
                facts.push(("From", is(if ours { "This account".into() } else { r.get::<_, Option<Vec<u8>>>(1)?.map_or("Unknown".into(), |it| start(&it)) })));
                // What is sealed on disk is longer than what was written.
                let size: u64 = r.get(2)?;
                facts.push(("Text", is(if r.get(10)? { format!("{size} bytes, sealed") } else { format!("{size} bytes") })));
                facts.push(("Written", Fact::At(r.get::<_, u64>(4)?.saturating_mul(1000))));
                if let Some(at) = r.get(12)? {
                    facts.push(("Taken by a relay", Fact::At(at)));
                }
                if ours {
                    facts.push(("State", sent(r.get(5)?)));
                }
                for (name, at) in [("Edited", 6), ("Deleted", 7), ("Written by the app", 9), ("Forwarded", 11)] {
                    if r.get(at)? {
                        facts.push((name, yes(true)));
                    }
                }
                if let Some(to) = r.get::<_, Option<Vec<u8>>>(8)? {
                    facts.push(("Answers", is(hex::encode(to))));
                }
                Ok(facts)
            },
        ).optional().map_err(anyhow::Error::from)?;
        let Some(about) = about else { return Ok(None) };
        parts.push(("Message".into(), about));

        let arrived = conn.query_row(
            "SELECT delivered_at, read_at, is_read, pending FROM incoming_receipts WHERE message_id = ?1", [&row_id],
            |r| {
                let mut facts = vec![];
                facts.extend(r.get::<_, Option<u64>>(0)?.map(|at| ("Arrived", Fact::At(at.saturating_mul(1000)))));
                facts.extend(r.get::<_, Option<u64>>(1)?.map(|at| ("Read", Fact::At(at.saturating_mul(1000)))));
                facts.push(("Marked as read", yes(r.get(2)?)));
                facts.push(("Receipt still to send", yes(r.get(3)?)));
                Ok(facts)
            },
        ).optional().map_err(anyhow::Error::from)?;
        parts.extend(arrived.map(|facts| ("On this device".into(), facts)));

        parts.extend(conn.query_row(
            "SELECT kind, mime, size, width, height, duration_ms, file_id, blob IS NOT NULL, thumb IS NOT NULL,
                    (SELECT announced FROM send_jobs j WHERE j.conversation_id = m.conversation_id AND j.dispatch_id = m.dispatch_id)
             FROM message_media m WHERE conversation_id = ?1 AND dispatch_id = ?2",
            params![conv, id],
            |r| {
                let kind = match r.get(0)? {
                    media::KIND_IMAGE => "Photo",
                    media::KIND_ATTACHMENT => "File",
                    media::KIND_VOICE => "Voice message",
                    media::KIND_STICKER => "Sticker",
                    _ => "Unknown",
                };
                let mut facts = vec![("Kind", is(kind)), ("Type", is(r.get::<_, String>(1)?)), ("Size", is(format!("{} bytes", r.get::<_, u64>(2)?)))];
                let (wide, tall, long): (u32, u32, u64) = (r.get(3)?, r.get(4)?, r.get(5)?);
                if wide > 0 {
                    facts.push(("Shape", is(format!("{wide} by {tall}"))));
                }
                if long > 0 {
                    facts.push(("Length", is(format!("{long} ms"))));
                }
                facts.extend(r.get::<_, Option<Vec<u8>>>(6)?.map(|id| ("File", is(start(&id)))));
                facts.push(("In the message itself", yes(r.get(7)?)));
                facts.push(("Small picture", yes(r.get(8)?)));
                if let Some(told) = r.get::<_, Option<bool>>(9)? {
                    facts.push(("Still to upload", is(if told { "Yes, and they know" } else { "Yes" })));
                }
                Ok(("Attachment".into(), facts))
            },
        ).optional().map_err(anyhow::Error::from)?);

        parts.extend(all(
            &conn,
            "SELECT member, send_status, sent_at, delivered_at, read_at FROM message_recipients WHERE message_id = ?1 ORDER BY member",
            [&row_id],
            |r| {
                let mut facts = vec![("State", sent(r.get(1)?))];
                for (name, at) in [("Sent", 2), ("Delivered", 3), ("Read", 4)] {
                    facts.extend(r.get::<_, Option<u64>>(at)?.map(|at| (name, Fact::At(at.saturating_mul(1000)))));
                }
                Ok((format!("For {}", start(&r.get::<_, Vec<u8>>(0)?)), facts))
            },
        ).map_err(anyhow::Error::from)?);
    }
    parts.extend(all(
        &core().db.outbox().lock(),
        "SELECT op_type, target_ipk, created_at, attempts, next_attempt, state, length(payload) FROM outbox WHERE id = ?1",
        [id.as_slice()],
        |r| {
            let to = r.get::<_, Option<Vec<u8>>>(1)?.map_or("the chat".into(), |it| start(&it));
            let mut facts = vec![("Kind", is(op(r.get(0)?))), ("Size", is(format!("{} bytes", r.get::<_, u64>(6)?))), ("Since", Fact::At(r.get(2)?)), ("Tried", is(r.get::<_, u32>(3)?))];
            if r.get::<_, u8>(5)? == 0 {
                facts.push(("Next try", Fact::At(r.get(4)?)));
            } else {
                facts.push(("Given up", yes(true)));
            }
            Ok((format!("To send to {to}"), facts))
        },
    ).map_err(anyhow::Error::from)?);
    parts.push(chat_part(&conv)?);
    Ok(Some(Found { chat, message: Some(message), parts }))
}

fn chat_part(chat: &[u8; 16]) -> anyhow::Result<Part> {
    let mut facts = vec![("ID", is(hex::encode(chat)))];
    let kind = Conversation::get(chat).map(|it| it.kind);
    facts.push(("Kind", is(match kind {
        Some(conversation::KIND_DIRECT) => "With one person",
        Some(conversation::KIND_GROUP) => "Group",
        Some(conversation::KIND_SELF) => "Saved Messages",
        _ => "Unknown",
    })));
    let peer = Conversation::direct_peer(chat);
    facts.extend(peer.map(|it| ("Person", is(start(&it)))));
    if kind == Some(conversation::KIND_GROUP) {
        facts.push(("People", is(Conversation::active_members(chat).len())));
    }
    facts.push(("Messages", is(message::Message::count_in(chat))));
    let group = Conversation::group_of(chat).or_else(|| Contact::get(&peer?)?.inner.mls_group_id);
    if let Some(group) = group {
        facts.push(("Encryption group", is(start(&group))));
        let handle = mls::MlsGroupHandle::load(&mls::PromtuzMlsProvider::shared(), &group).ok().flatten();
        facts.push(("Epoch", handle.map_or(is("Can’t be loaded"), |it| is(it.epoch()))));
        let early: u32 = core().db.mls().lock().query_row("SELECT count(*) FROM mls_epoch_ahead WHERE group_id = ?1", [group.as_slice()], |r| r.get(0))?;
        facts.push(("Came too early to read", is(early)));
    }
    Ok(("Chat".into(), facts))
}

/// What was written in it. `None` where `inspect` has nothing either.
pub fn text_of(chat: Vec<u8>, message: Vec<u8>) -> Result<Option<String>, CoreError> {
    let (chat, id) = (fixed::<16>(&chat, "conversation id")?, fixed::<16>(&message, "dispatch_id")?);
    let Ok(_access) = crate::locked::require_access(&chat) else { return Ok(None) };
    Ok(message::Message::get_live(&chat, &id).map(|it| it.inner.content))
}

/// The oldest 100, and how many there are. Without messages in chats that are locked.
pub fn waiting() -> Result<(usize, Vec<Waiting>), CoreError> {
    let rows = all(
        &core().db.outbox().lock(),
        "SELECT id, op_type, target_ipk, attempts, created_at, next_attempt FROM outbox WHERE state = 0 ORDER BY created_at",
        [],
        |r| {
            let to = r.get::<_, Option<Vec<u8>>>(2)?.map(|it| start(&it));
            Ok(Waiting { id: r.get(0)?, kind: op(r.get(1)?), to, tried: r.get(3)?, since_ms: r.get(4)?, next_ms: r.get(5)? })
        },
    ).map_err(anyhow::Error::from)?;
    let chats: Vec<Option<[u8; 16]>> = {
        let conn = core().db.messages().lock();
        let mut chat = conn.prepare("SELECT conversation_id FROM messages WHERE dispatch_id = ?1").map_err(anyhow::Error::from)?;
        rows.iter().map(|row| chat.query_row([&row.id], |r| r.get(0)).optional()).collect::<Result<_, _>>().map_err(anyhow::Error::from)?
    };
    let mut open = std::collections::HashMap::new();
    let mut shown: Vec<_> = rows.into_iter().zip(chats).filter_map(|(mut row, chat)| {
        // Which chat anything else is for isn't kept with it.
        let Some(chat) = chat else { row.to = None; return Some(row) };
        open.entry(chat).or_insert_with(|| crate::locked::require_access(&chat).is_ok()).then_some(row)
    }).collect();
    let count = shown.len();
    shown.truncate(100);
    Ok((count, shown))
}

/// Doesn't wait for the next try, which then counts as the first: enough of them fail a message.
/// False without a relay.
pub fn send_now() -> Result<bool, CoreError> {
    let Some(session) = core().session() else { return Ok(false) };
    core().db.outbox().lock().execute("UPDATE outbox SET next_attempt = 0, attempts = 0 WHERE state = 0", []).map_err(anyhow::Error::from)?;
    core().spawn(async move { delivery::reconcile(&session).await });
    Ok(true)
}

/// What is wrong with the files everything is kept in. Empty when nothing is. Blocks for as long
/// as it reads, and one at a time so do the others who need that file.
pub fn check() -> Result<Vec<String>, CoreError> {
    let db = &core().db;
    let mls = db.mls();
    let mut wrong = vec![];
    for (name, conn) in [("identity", db.identity()), ("contacts", db.contacts()), ("messages", db.messages()), ("network", db.network()), ("outbox", db.outbox()), ("transfers", db.transfers()), ("mls", &*mls)] {
        let said: Vec<String> = all(&conn.lock(), "PRAGMA quick_check(5)", [], |r| r.get(0)).map_err(anyhow::Error::from)?;
        wrong.extend(said.into_iter().filter(|it| it != "ok").map(|it| format!("{name}: {it}")));
    }
    Ok(wrong)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chats::message::Message;
    use crate::test_support::ScopedCore;

    #[tokio::test]
    async fn a_locked_chat_is_never_found() {
        let _scope = ScopedCore::new();
        let chat = Conversation::create_group("Secret plans", &[]).unwrap();
        let sent = Message::save_outgoing(chat, "the gold is under the tree", None).unwrap().inner;
        let id = hex::encode(&sent.dispatch_id);
        delivery::enqueue(&sent.dispatch_id, OpType::Message, Some([7; 32]), &[1, 2, 3]);

        let found = look_up(&format!(" {} ", &id[..11])).unwrap().expect("found by how its id begins");
        assert_eq!((found.chat, found.message), (chat.to_vec(), Some(sent.dispatch_id.clone())));
        let titles: Vec<_> = found.parts.iter().map(|it| &*it.0).collect();
        assert_eq!(titles, ["Message", "To send to 07070707", "Chat"]);
        let all: String = found.parts.iter().flat_map(|it| &it.1).filter_map(|(_, it)| if let Fact::Is(it) = it { Some(&**it) } else { None }).collect();
        assert!(!all.contains("gold") && !all.contains("plans"));
        assert!(look_up(&id[24..]).unwrap().is_some_and(|it| it.message.is_some()), "as the logs write it");
        assert!(look_up(&hex::encode(chat)).unwrap().is_some_and(|it| it.message.is_none()));
        assert!(look_up(&id[..6]).unwrap().is_none(), "too short to mean one thing");

        assert_eq!(waiting().unwrap().1[0].to.as_deref(), Some("07070707"));

        crate::locked::lock(&chat, "a code").unwrap();
        for id in [&id[..], &id[24..], &hex::encode(chat)] {
            assert!(look_up(id).unwrap().is_none());
        }
        assert!(inspect(chat.to_vec(), sent.dispatch_id.clone()).unwrap().is_none());
        assert!(text_of(chat.to_vec(), sent.dispatch_id.clone()).unwrap().is_none());
        assert_eq!(waiting().unwrap().0, 0);
        crate::locked::unlock("a code").unwrap();
        assert_eq!(text_of(chat.to_vec(), sent.dispatch_id).unwrap().as_deref(), Some("the gold is under the tree"));
        assert!(check().unwrap().is_empty());
    }
}
