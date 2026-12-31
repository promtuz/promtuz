//! What the list knows about a chat, read from core.

use std::collections::HashMap;
use std::collections::HashSet;

pub use conversation::Id;
pub use conversation::Sent;
use conversation::is_from_someone;
use conversation::one_line;
use conversation::preview;
use gpui::SharedString;
use pz::api::messaging;
use pz::api::profile;
use pz::api::profile::profile_identity;
use pz::api::profile::profile_name;
use pz::people::card::contact_card;
use pz::people::contact::PAIR_STATUS_PAIRED;
use pz::people::contact::PAIR_STATUS_PENDING;
use pz::people::contact::PAIR_STATUS_REJECTED;
use pz::chats::conversation::KIND_DIRECT;
use pz::chats::conversation::KIND_SELF;
use pz::devices;

use crate::presence::members;

#[derive(Clone, Copy, Default, PartialEq)]
pub enum Tone {
    #[default]
    Quiet,
    Accent,
    Danger,
}

#[derive(Clone, Default, PartialEq)]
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
    /// From someone who isn't a contact, and not accepted yet.
    pub request: bool,
    /// Listed only while it is open: nothing was written in it, and it isn't with a contact.
    pub bare:   bool,
    /// Of a group, with us.
    pub members: usize,
    /// The other person has the app open.
    pub here:   bool,
}

impl Chat {
    pub fn is_group(&self) -> bool {
        self.key == self.id && !self.saved
    }
}

#[derive(PartialEq)]
pub struct Account {
    pub name: SharedString,
    pub key:  Vec<u8>,
    /// Made or brought back here, so this computer has the recovery phrase.
    pub main: bool,
}

/// Our contacts.
pub struct Known {
    pub names: HashMap<Vec<u8>, SharedString>,
    /// Whose presence to ask for, those of the newest chats first.
    pub ask:   Vec<Vec<u8>>,
}

/// Blocks, a few hundred milliseconds with thousands of chats. Core puts them in order.
// ponytail: core runs several queries per chat here. One query for the whole list if it ever shows.
/// `keep` are listed even if nothing was written in them yet.
pub fn load(keep: Vec<Id>) -> (Account, Vec<Chat>, Known) {
    let account = Account { name: profile::profile_name().into(), key: profile::profile_identity(), main: devices::is_main() };
    let mut newest: HashMap<_, _> =
        messaging::get_conversations().into_iter().map(|m| (m.conversation_id.clone(), m)).collect();
    let unread: HashMap<_, _> =
        messaging::unread_counts().into_iter().map(|u| (u.conversation_id, u.count)).collect();
    let contacts: HashMap<_, _> = messaging::get_contacts().into_iter().map(|c| (c.ipk.clone(), c)).collect();

    let mut private = HashSet::new();
    let chats = messaging::list_conversations().into_iter().filter_map(|chat| {
        if chat.locked {
            private.extend(chat.peer.clone());
        }
        if chat.hidden { return None }
        let newest = newest.remove(&chat.id).filter(|_| !chat.locked);
        let contact = chat.peer.as_ref().and_then(|peer| contacts.get(peer));
        let started = newest.is_some() || chat.locked || chat.request;
        let bare = !started && (chat.kind == KIND_SELF || chat.kind == KIND_DIRECT && contact.is_none());
        if bare && !keep.contains(&chat.id) {
            return None;
        }
        let status = contact.map(|c| c.status);
        let (line, tone) = match &newest {
            _ if chat.locked => ("Locked chat".into(), Tone::Quiet),
            None if chat.request => ("Wants to write to you".into(), Tone::Quiet),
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
            request: chat.request,
            bare,
            members: members(chat.kind, chat.others.len()),
            here: false,
            id: chat.id,
        })
    });
    let chats: Vec<_> = chats.collect();
    let paired = |key: &&Vec<u8>| !private.contains(*key) && contacts.get(*key).is_some_and(|contact| contact.status == PAIR_STATUS_PAIRED);
    let ask = chats.iter().map(|chat| &chat.key).chain(contacts.keys()).filter(paired).cloned().collect();
    (account, chats, Known { ask, names: contacts.into_values().filter(|c| !private.contains(&c.ipk)).map(|c| (c.ipk, c.name.into())).collect() })
}

/// Who can be in a group with us.
pub fn contacts() -> Vec<Chat> {
    let private: HashSet<_> = messaging::list_conversations().into_iter().filter(|c| c.locked).filter_map(|c| c.peer).collect();
    let paired = messaging::get_contacts().into_iter().filter(|contact| contact.status == PAIR_STATUS_PAIRED && !private.contains(&contact.ipk));
    let mut people: Vec<_> = paired.map(|it| Chat { id: it.ipk.clone(), key: it.ipk, name: it.name.into(), ..Chat::default() }).collect();
    people.sort_by_cached_key(|person| person.name.to_lowercase());
    people
}

/// Who can be written to: ourselves first, then our contacts.
pub fn everyone() -> Vec<Chat> {
    let own = messaging::saved_messages_id()
        .map(|id| Chat { key: id.clone(), id, name: "Saved Messages".into(), saved: true, ..Chat::default() });
    own.into_iter().chain(contacts()).collect()
}

/// Who can be told about in a chat with `peer`: us first, then those who gave us their card.
pub fn cards(peer: &[u8]) -> Vec<Chat> {
    let me = profile_identity();
    let own = Chat { id: me.clone(), key: me, name: profile_name().into(), line: "Your contact".into(), ..Chat::default() };
    let cards = |it: &Chat| it.key != peer && contact_card(it.key.clone()).is_ok();
    std::iter::once(own).chain(contacts()).filter(cards).collect()
}

/// Every chat that can be written in, for picking one. Saved Messages first.
pub fn targets() -> Vec<Chat> {
    let paired = messaging::get_contacts().into_iter().filter(|contact| contact.status == PAIR_STATUS_PAIRED);
    let paired: HashSet<_> = paired.map(|contact| contact.ipk).collect();
    let takes = |chat: &messaging::ConversationRecord| match chat.kind {
        _ if chat.locked || chat.request => false,
        KIND_DIRECT => chat.peer.as_ref().is_some_and(|peer| paired.contains(peer)),
        KIND_SELF => true,
        _ => chat.can_send,
    };
    let chats = messaging::list_conversations().into_iter().filter(takes).map(|chat| Chat {
        name: chat.display_name.into(),
        saved: chat.kind == KIND_SELF,
        members: members(chat.kind, chat.others.len()),
        key: chat.peer.unwrap_or_else(|| chat.id.clone()),
        id: chat.id,
        ..Chat::default()
    });
    let mut chats: Vec<_> = chats.collect();
    chats.sort_by_key(|chat| !chat.saved);
    chats
}

fn declined(reason: Option<u8>) -> &'static str {
    match reason {
        Some(0) => "Couldn't start the chat. Try again.",
        Some(1) => "Couldn't connect. Their invite was already used",
        Some(2) => "Couldn't connect. They declined",
        _ => "Couldn't connect",
    }
}
