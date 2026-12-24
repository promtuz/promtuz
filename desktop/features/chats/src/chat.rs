//! What the list knows about a chat, read from core.

use std::collections::HashMap;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

pub use conversation::Id;
pub use conversation::Sent;
use conversation::event_line;
use conversation::one_line;
use conversation::words;
use gpui::SharedString;
use platform::DateStyle;
use pz::api::messaging;
use pz::api::messaging::MessageRecord;
use pz::api::portable::TimeBucket;
use pz::api::portable::time_bucket;
use pz::api::profile;
use pz::data::contact::PAIR_STATUS_PENDING;
use pz::data::contact::PAIR_STATUS_REJECTED;
use pz::data::conversation::KIND_DIRECT;
use pz::data::conversation::KIND_GROUP;
use pz::data::conversation::KIND_SELF;
use pz::data::peer_name;
use pz::db::messages::SYSTEM_CALL;
use pz::db::messages::SYSTEM_NONE;

#[derive(Clone, Copy, PartialEq)]
pub enum Tone {
    Quiet,
    Accent,
    Danger,
}

#[derive(Clone, PartialEq)]
pub struct Chat {
    pub id:     Id,
    pub name:   SharedString,
    /// What its colour comes from: the other person's key, or the group's id.
    pub key:    Vec<u8>,
    pub saved:  bool,
    pub line:   SharedString,
    pub tone:   Tone,
    /// Unix seconds.
    pub at:     u64,
    pub sent:   Option<Sent>,
    pub unread: u32,
    pub pinned: bool,
    pub muted:  bool,
    pub locked: bool,
}

#[derive(PartialEq)]
pub struct Account {
    pub name: SharedString,
    pub key:  Vec<u8>,
}

/// Blocks, a few hundred milliseconds with thousands of chats. Core puts them in order.
// ponytail: core runs several queries per chat here. One query for the whole list if it ever shows.
pub fn load() -> (Account, Vec<Chat>) {
    let account = Account { name: profile::profile_name().into(), key: profile::profile_identity() };
    let mut newest: HashMap<_, _> =
        messaging::get_conversations().into_iter().map(|m| (m.conversation_id.clone(), m)).collect();
    let unread: HashMap<_, _> =
        messaging::unread_counts().into_iter().map(|u| (u.conversation_id, u.count)).collect();
    let contacts: HashMap<_, _> = messaging::get_contacts().into_iter().map(|c| (c.ipk.clone(), c)).collect();

    let chats = messaging::list_conversations().into_iter().filter(|chat| !chat.request).filter_map(|chat| {
        let newest = newest.remove(&chat.id);
        let contact = chat.peer.as_ref().and_then(|peer| contacts.get(peer));
        // Opened once and never written in. Saved Messages joins with its first message.
        let started = newest.is_some() || chat.locked;
        if !started && (chat.kind == KIND_SELF || chat.kind == KIND_DIRECT && contact.is_none()) {
            return None;
        }
        let status = contact.map(|c| c.status);
        let (line, tone) = match &newest {
            _ if chat.locked => ("Locked chat".into(), Tone::Quiet),
            None if status == Some(PAIR_STATUS_PENDING) => ("Waiting to connect…".into(), Tone::Accent),
            _ if status == Some(PAIR_STATUS_REJECTED) => {
                (declined(contact.and_then(|c| c.reject_reason)).into(), Tone::Danger)
            },
            None => ("No messages yet".into(), Tone::Quiet),
            Some(newest) => (preview(newest, chat.kind), Tone::Quiet),
        };
        let ours = newest.as_ref().filter(|m| m.outgoing && is_from_someone(m) && chat.kind != KIND_SELF);
        Some(Chat {
            name: chat.display_name.into(),
            key: chat.peer.unwrap_or_else(|| chat.id.clone()),
            saved: chat.kind == KIND_SELF,
            // One line, whatever the message looked like.
            line: one_line(&line).into(),
            tone,
            at: newest.as_ref().map_or(chat.created_at, |m| m.timestamp),
            sent: ours.map(|m| Sent::of(m.status)),
            unread: unread.get(&chat.id).copied().unwrap_or(0),
            pinned: chat.pinned,
            muted: chat.muted,
            locked: chat.locked,
            id: chat.id,
        })
    });
    (account, chats.collect())
}

/// Not a line about the group, which names who did it by itself.
fn is_from_someone(message: &MessageRecord) -> bool {
    matches!(message.system, SYSTEM_NONE | SYSTEM_CALL)
}

fn preview(message: &MessageRecord, kind: u8) -> String {
    let text = match message.system {
        SYSTEM_NONE | SYSTEM_CALL => words(message),
        _ => return event_line(message, &profile::profile_identity()),
    };
    if message.outgoing && kind != KIND_SELF {
        return format!("You: {text}");
    }
    match message.sender_ipk.as_deref().and_then(|who| who.try_into().ok()) {
        Some(who) if kind == KIND_GROUP => {
            let name = peer_name::resolve(who);
            format!("{}: {text}", name.split_whitespace().next().unwrap_or(&name))
        },
        _ => text,
    }
}

fn declined(reason: Option<u8>) -> &'static str {
    match reason {
        Some(0) => "Couldn't start the chat. Try again.",
        Some(1) => "Couldn't connect. Their invite was already used",
        Some(2) => "Couldn't connect. They declined",
        _ => "Couldn't connect",
    }
}

/// When a message came, as short as it stays clear.
pub fn when(at: u64) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |now| now.as_millis() as u64);
    let style = match time_bucket(at * 1000, now, platform::offset_at(at as i64)) {
        TimeBucket::Today => DateStyle::Clock,
        TimeBucket::Yesterday => return "Yesterday".into(),
        TimeBucket::ThisWeek => DateStyle::Weekday,
        TimeBucket::ThisYear => DateStyle::Day,
        TimeBucket::Older => DateStyle::Full,
    };
    platform::format_time(at as i64, style)
}
