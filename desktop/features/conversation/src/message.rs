//! What the screen knows about a message, read from core.

use std::collections::HashMap;
use std::ops::Range;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use gpui::SharedString;
use invite::invites;
use invite::invites::Invite;
use platform::DateStyle;
use pz::api::media;
use pz::api::messaging;
use pz::api::messaging::MessageRecord;
use pz::api::portable::TimeBucket;
use pz::api::portable::is_app_link;
use pz::api::portable::time_bucket;
use pz::api::profile;
use pz::chats::conversation::KIND_DIRECT;
use pz::chats::conversation::KIND_GROUP;
use pz::chats::conversation::KIND_SELF;
use pz::devices;
use common::proto::mls_wire::LinkPreviewP;
use pz::chats::message::Message as Stored;
use pz::chats::preview;
use pz::chats::message::STATUS_DELIVERED;
use pz::chats::message::STATUS_FAILED;
use pz::chats::message::STATUS_READ;
use pz::chats::message::STATUS_SENT;
use pz::people::name;
use pz::chats::reaction::Reaction as Reactions;
use pz::people::requests::is_blocked;
use pz::rows::SYSTEM_ADDED;
use pz::rows::SYSTEM_CALL;
use pz::rows::SYSTEM_DECLINED;
use pz::rows::SYSTEM_PICTURE;
use pz::rows::SYSTEM_LEFT;
use pz::rows::SYSTEM_NONE;
use pz::rows::SYSTEM_REMOVED;
use pz::rows::SYSTEM_ROLE;
use pz::rows::SYSTEM_RULES;
use pz::rows::SYSTEM_TITLED;
use unicode_segmentation::UnicodeSegmentation as _;

use crate::embed::Link;
use crate::long;
use crate::media::Media;
use crate::media::Sort;
use crate::media::State;
use crate::media::file_name;

pub type Id = Vec<u8>;

/// How far a message of ours got.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Sent {
    Waiting,
    Sent,
    Failed,
    Delivered,
    Read,
}

impl Sent {
    pub fn of(status: u8) -> Self {
        match status {
            STATUS_SENT => Self::Sent,
            STATUS_FAILED => Self::Failed,
            STATUS_DELIVERED => Self::Delivered,
            STATUS_READ => Self::Read,
            _ => Self::Waiting,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Text,
    /// Nothing but a few emoji, shown large without a bubble.
    Emoji,
    /// Pictures and files, with or without words.
    Media,
    /// Something without its own look yet, said in words.
    File,
    Call,
    /// A line about the chat.
    Event,
    /// Someone is writing. Always the last one.
    Typing,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Person {
    pub key:  Vec<u8>,
    pub name: SharedString,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Quote {
    /// `None` when it is gone.
    pub id:   Option<String>,
    pub name: SharedString,
    pub text: SharedString,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Reaction {
    pub emoji: SharedString,
    /// Who gave it, the first one first.
    pub names: Vec<SharedString>,
    pub mine:  bool,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Message {
    /// Sorts by time.
    pub id:       String,
    pub dispatch: Id,
    pub kind:     Kind,
    pub text:     SharedString,
    pub links:    Vec<(Range<usize>, String)>,
    pub ours:     bool,
    /// Who wrote it, in a group.
    pub from:     Option<Person>,
    pub at:       u64,
    pub time:     SharedString,
    pub sent:     Option<Sent>,
    pub quote:    Option<Quote>,
    /// "Forwarded from" whom.
    pub origin:   Option<SharedString>,
    /// All pictures of an album, or only itself.
    pub items:    Vec<Id>,
    /// Those of them that didn't go out.
    pub failed:   Vec<Id>,
    pub media:    Vec<Media>,
    pub given:    Vec<Reaction>,
    /// The invite or the contact it is all about, shown instead of the text.
    pub card:     Option<Invite>,
    /// The card is all it says.
    pub alone:    bool,
    pub link:     Option<Link>,
}

/// Sorts after every message.
const TYPING: &str = "~";

impl Message {
    fn typing(from: Option<Person>) -> Self {
        Self {
            id: TYPING.into(),
            dispatch: vec![],
            kind: Kind::Typing,
            text: SharedString::default(),
            links: vec![],
            ours: false,
            from,
            at: now(),
            time: SharedString::default(),
            sent: None,
            quote: None,
            origin: None,
            items: vec![],
            failed: vec![],
            media: vec![],
            given: vec![],
            card: None,
            alone: false,
            link: None,
        }
    }

    /// An edit must fit in a single message.
    pub fn editable(&self) -> bool {
        self.ours && self.origin.is_none() && !self.alone && self.says_something() && self.items.len() < 2 && self.text.chars().count() <= long::LIMIT
    }

    /// Whether there are words to copy.
    pub fn says_something(&self) -> bool {
        matches!(self.kind, Kind::Text | Kind::Emoji | Kind::Media) && !self.text.is_empty()
    }

    /// Its words, or what it holds.
    pub fn said(&self) -> SharedString {
        if let Some(card) = self.card.as_ref().filter(|_| self.alone) {
            return named(card).into();
        }
        match &self.media[..] {
            [one, ..] if self.text.is_empty() => match self.media.iter().filter(|it| it.sort == one.sort).count() {
                1 => one.word().to_string().into(),
                n if one.is_picture() => format!("{n} {}s", one.word().to_lowercase()).into(),
                n => format!("{n} files").into(),
            },
            _ => self.text.clone(),
        }
    }

    /// Whether `next` continues what this one's author was saying.
    pub fn joins(&self, next: &Self) -> bool {
        let same = self.ours == next.ours && self.from.as_ref().map(|it| &it.key) == next.from.as_ref().map(|it| &it.key);
        same && self.kind != Kind::Event && next.kind != Kind::Event && next.at.abs_diff(self.at) <= 300
    }
}

/// The messages that are loaded. Ids, where nothing means no limit on that side.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Window {
    /// Loaded messages come before this one.
    before: String,
    /// The oldest loaded one.
    until:  String,
    /// What `before` was as newer pages were let go.
    newer:  Vec<String>,
    /// Nothing is older than what is loaded.
    pub start: bool,
    /// What is read isn't the newest, so new ones may not push it out.
    pub back:  bool,
    /// The first message that wasn't read when the chat opened.
    pub fresh: Option<String>,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Ask {
    /// As far back as this many unread ones.
    Open(u32),
    End,
    /// Around this message.
    To(String),
    Again,
    Older,
    Newer,
}

/// The most that is shown of a message. Nothing limits what others send.
const LONGEST: usize = 20_000;
/// The most different reactions a message shows.
const KINDS: usize = 12;
const PAGE: usize = 80;
/// Pages this many messages long are loaded at once, however long the chat is.
const MOST: usize = 4 * PAGE;

impl Window {
    /// The newest message is loaded.
    pub fn at_end(&self) -> bool {
        self.newer.is_empty()
    }

    /// Moves to what is asked for and returns the messages there, the oldest first. `read` gives up
    /// to so many before an id, `steps` where the pages between an id and the end begin.
    fn go(
        &mut self, ask: &Ask, read: impl Fn(&str, usize) -> Vec<MessageRecord>, steps: impl Fn(&str) -> Vec<String>,
    ) -> Vec<MessageRecord> {
        match ask {
            Ask::Open(_) | Ask::End | Ask::To(_) => {
                let to = if let Ask::To(id) = ask { id.as_str() } else { "~" };
                let mut left = if let Ask::Open(unread) = ask { *unread } else { 0 };
                *self = Self::default();
                // Walks back to it with a little above, letting go of what is far below.
                let mut pages = vec![String::new()];
                if let Ask::To(id) = ask {
                    pages.extend(steps(id));
                }
                loop {
                    let page = read(&pages[pages.len() - 1], PAGE);
                    self.start = page.len() < PAGE;
                    let mut above = page.partition_point(|row| row.id.as_str() < to);
                    for (i, row) in page.iter().enumerate().rev().filter(|(_, row)| may_be_unread(row)) {
                        if left > 0 {
                            left -= 1;
                            (above, self.fresh) = (i, Some(row.id.clone()));
                        }
                    }
                    pages.extend(page.first().map(|oldest| oldest.id.clone()));
                    if self.start || left == 0 && above >= 20 {
                        break;
                    }
                }
                self.until = pages.pop().unwrap_or_default();
                self.newer = pages.drain(..pages.len().saturating_sub(MOST / PAGE)).collect();
                self.before = pages.into_iter().next().unwrap_or_default();
            },
            Ask::Older => {
                let page = read(&self.until, PAGE);
                self.start = page.len() < PAGE;
                if let Some(oldest) = page.first() {
                    self.until = oldest.id.clone();
                }
            },
            Ask::Newer => self.before = self.newer.pop().unwrap_or_default(),
            Ask::Again => {},
        }
        let mut rows: Vec<MessageRecord> = vec![];
        loop {
            let before = rows.first().map_or(&self.before, |row| &row.id).clone();
            let mut page = read(&before, PAGE);
            let last = page.len() < PAGE;
            page.retain(|row| row.id >= self.until);
            let done = last || page.len() < PAGE;
            page.append(&mut rows);
            rows = page;
            if done {
                break;
            }
        }
        if rows.len() > MOST + PAGE / 2 {
            if *ask == Ask::Older || *ask == Ask::Again && self.back {
                let cut = rows.split_off(MOST);
                self.newer.push(std::mem::replace(&mut self.before, cut[0].id.clone()));
                self.newer.extend(cut[1..].iter().rev().skip(PAGE - 1).step_by(PAGE).map(|row| row.id.clone()));
            } else {
                rows.drain(..rows.len() - MOST);
                self.until = rows[0].id.clone();
                self.start = false;
            }
        }
        rows
    }
}

/// Someone wrote it, so it counts as unread until it was seen.
fn may_be_unread(row: &MessageRecord) -> bool {
    !row.outgoing && row.system == SYSTEM_NONE
}

pub const UNTIL: &str = "They can't see that you read this.";

/// What the screen shows, the oldest message first.
pub struct Loaded {
    pub messages: Vec<Message>,
    pub window:   Window,
    pub unread:   u32,
    pub name:     SharedString,
    /// Why nothing can be written here.
    pub closed:   Option<&'static str>,
    /// It waits for an answer to be accepted.
    pub request:  bool,
}

/// Blocks. `typing` is the key of who writes right now.
pub fn load(chat: &Id, mut window: Window, ask: Ask, typing: Option<Id>) -> Loaded {
    let record = messaging::get_conversation(chat.clone()).ok().flatten();
    let group = record.as_ref().is_some_and(|it| it.kind == KIND_GROUP);
    let saved = record.as_ref().is_some_and(|it| it.kind == KIND_SELF);
    let closed = match &record {
        _ if devices::removal().is_some() => Some("This computer is no longer on your account"),
        None => Some("This chat is unavailable"),
        Some(it) if it.request => Some(UNTIL),
        Some(it) if it.kind == KIND_DIRECT && it.peer.as_deref().and_then(|peer| peer.try_into().ok()).is_some_and(is_blocked) => Some("You blocked them"),
        Some(it) if group && !it.am_member => Some("You’re no longer in this group"),
        Some(it) if group && !it.can_send => Some("Only admins can send messages"),
        _ => None,
    };
    let private = record.as_ref().is_some_and(|it| it.locked);
    let unread = if private {
        pz::api::privacy::private_conversation_unread_count(chat.clone()).unwrap_or(0)
    } else {
        let count = messaging::unread_counts().into_iter().find(|it| it.conversation_id == *chat);
        count.map_or(0, |it| it.count)
    };
    let ask = if let Ask::Open(_) = ask { Ask::Open(unread) } else { ask };
    let read = |before: &str, limit| messaging::get_messages(chat.clone(), limit as u32, before.into()).unwrap_or_default();
    let steps = |id: &str| chat.as_slice().try_into().map_or(vec![], |chat| Stored::steps_to(chat, id, PAGE));
    let rows = window.go(&ask, read, steps);
    let mut held: HashMap<Id, media::MediaRecord> = HashMap::new();
    if let (Some(first), Some(last)) = (rows.first(), rows.last()) {
        let found = media::media_between(chat.clone(), &first.id, &last.id).unwrap_or_default();
        held.extend(found.into_iter().map(|it| (it.dispatch_id.clone(), it)));
    }
    let mut shown: HashMap<Id, LinkPreviewP> = HashMap::new();
    if let (Some(first), Some(last), Ok(chat), Ok(me)) = (rows.first(), rows.last(), chat.as_slice().try_into(), profile::profile_identity().as_slice().try_into()) {
        shown.extend(preview::between(chat, me, &first.id, &last.id));
    }
    let unplayed = pz::chats::media::unplayed(chat).unwrap_or_default();
    let following = media::following_preparing();
    let me = profile::profile_identity();
    let mut names: HashMap<Vec<u8>, SharedString> = HashMap::new();
    let mut name = |key: &[u8]| match names.get(key) {
        Some(name) => name.clone(),
        None => {
            let name: SharedString = key.try_into().map_or("Someone".into(), |key| name::resolve(key).into());
            names.insert(key.to_vec(), name.clone());
            name
        },
    };
    let mut given: HashMap<Id, Vec<Reaction>> = HashMap::new();
    if let (Some(first), Some(last), Ok(id)) = (rows.first(), rows.last(), chat.as_slice().try_into()) {
        for it in Reactions::between(id, &first.id, &last.id) {
            let (list, mine) = (given.entry(it.dispatch_id).or_default(), it.reactor[..] == me[..]);
            // Others can send anything as a reaction.
            let one = it.emoji.len() <= 64 && it.emoji.graphemes(true).count() == 1 && is_emoji(&it.emoji);
            let at = list.iter().position(|had| *had.emoji == it.emoji);
            if !one || at.is_none() && !mine && list.len() >= KINDS {
                continue;
            }
            let at = at.unwrap_or_else(|| {
                list.push(Reaction { emoji: it.emoji.into(), names: vec![], mine: false });
                list.len() - 1
            });
            list[at].names.push(if mine { "You".into() } else { name(&it.reactor) });
            list[at].mine |= mine;
        }
    }
    let quoted = |id: &Id| {
        let (chat, id) = (chat.as_slice().try_into().ok()?, id.as_slice().try_into().ok()?);
        Stored::get_live(&chat, &id).map(|it| MessageRecord::from(it.inner))
    };
    // Pictures sent together, also where a page ends between them.
    let mut albums: Vec<Vec<MessageRecord>> = vec![];
    for row in rows {
        let group = |row: &MessageRecord| held.get(&row.dispatch_id).and_then(|it| it.group_id.clone());
        match albums.last_mut() {
            Some(album) if group(&row).is_some_and(|it| group(&album[0]) == Some(it)) && album[0].sender_ipk == row.sender_ipk => album.push(row),
            _ => albums.push(vec![row]),
        }
    }
    let mut message = |rows: Vec<MessageRecord>| {
        let (items, sent) = (rows.iter().map(|row| row.dispatch_id.clone()).collect(), sent(&rows));
        let failed = rows.iter().filter(|row| Sent::of(row.status) == Sent::Failed).map(|row| row.dispatch_id.clone()).collect();
        let held: Vec<_> = rows.iter().filter_map(|row| held.remove(&row.dispatch_id)).collect();
        let row = rows.into_iter().next()?;
        let quote = row.reply_to.as_ref().map(|id| match quoted(id) {
            Some(it) => {
                let who = if it.outgoing { "You".into() } else { it.sender_ipk.as_deref().map(&mut name).unwrap_or_default() };
                Quote { id: Some(it.id.clone()), name: who, text: one_line(&words(&it)).into() }
            },
            None => Quote { id: None, name: SharedString::default(), text: "Message unavailable".into() },
        });
        let origin = match (row.conversation_id.as_slice().try_into(), row.system) {
            (Ok(chat), SYSTEM_NONE) => Stored::forwarded_from(&chat, &row.dispatch_id).ok().flatten(),
            _ => None,
        };
        let origin = origin.map(|from| if from.trim().is_empty() { "Forwarded".into() } else { format!("Forwarded from {}", one_line(&from)).into() });
        let event = !matches!(row.system, SYSTEM_NONE | SYSTEM_CALL);
        let spoken = held.first().map(said).unwrap_or_default();
        let mut media: Vec<Media> = held.into_iter().filter_map(|it| Media::of(it, private)).collect();
        if !row.outgoing && !private {
            media.iter_mut().for_each(|it| it.arrived(&unplayed, &following));
        }
        if sent == Some(Sent::Failed) {
            media.iter_mut().filter(|it| matches!(it.state, State::Preparing(_))).for_each(|it| it.state = State::Failed);
        }
        let mut text = match () {
            _ if event => event_line(&row, &me),
            _ if row.system == SYSTEM_CALL => "Call".into(),
            _ if !row.content.is_empty() || !media.is_empty() => row.content.clone(),
            _ => spoken,
        };
        if let Some((end, _)) = text.char_indices().nth(LONGEST) {
            text.truncate(end);
            text.push('…');
        }
        let kind = match () {
            _ if event => Kind::Event,
            _ if row.system == SYSTEM_CALL => Kind::Call,
            _ if quote.is_none() && origin.is_none() && media.iter().any(|it| it.sort == Sort::Sticker) => Kind::Emoji,
            _ if !media.is_empty() => Kind::Media,
            _ if row.content.is_empty() => Kind::File,
            _ if quote.is_none() && origin.is_none() && is_emoji(&text) => Kind::Emoji,
            _ => Kind::Text,
        };
        let (card, alone) = card(&text).filter(|_| kind == Kind::Text).map_or((None, false), |(card, alone)| (Some(card), alone));
        let links = if matches!(kind, Kind::Text | Kind::Media) { links(&text) } else { vec![] };
        // It may have been edited since.
        let link = shown.remove(&row.dispatch_id).filter(|it| kind == Kind::Text && links.iter().any(|(_, link)| *link == it.url));
        let link = link.and_then(|it| Link::of(it, [&row.dispatch_id[..], row.sender_ipk.as_ref().unwrap_or(&me)].concat()));
        Some(Message {
            card,
            alone,
            links,
            link,
            text: text.into(),
            kind,
            ours: row.outgoing,
            from: row.sender_ipk.as_ref().filter(|_| group && !row.outgoing && !event).map(|key| Person { key: key.clone(), name: name(key) }),
            at: row.timestamp,
            time: [if row.edited { "edited " } else { "" }, &platform::format_time(row.timestamp as i64, DateStyle::Clock)].concat().into(),
            sent: sent.filter(|_| row.outgoing && !saved),
            quote,
            origin,
            items,
            failed,
            media,
            given: given.remove(&row.dispatch_id).unwrap_or_default(),
            id: row.id,
            dispatch: row.dispatch_id,
        })
    };
    let mut messages: Vec<_> = albums.into_iter().filter_map(&mut message).collect();
    if let Some(key) = typing.filter(|_| window.at_end()) {
        messages.push(Message::typing(group.then(|| Person { name: name(&key), key })));
    }
    let request = record.as_ref().is_some_and(|it| it.request);
    Loaded { messages, window, unread, name: record.map(|it| it.display_name.into()).unwrap_or_default(), closed, request }
}

/// What a message says, or what it holds.
pub fn words(row: &MessageRecord) -> String {
    if row.system == SYSTEM_CALL {
        return "Call".into();
    }
    if !row.content.is_empty() {
        return card(&row.content).filter(|it| it.1).map_or_else(|| row.content.clone(), |it| named(&it.0));
    }
    let held = media::media_between(row.conversation_id.clone(), &row.id, &row.id).unwrap_or_default();
    held.first().map_or("Message".into(), said)
}

fn said(it: &media::MediaRecord) -> String {
    match it.kind {
        1 => "Photo".into(),
        2 if it.mime.starts_with("image/") => "Photo".into(),
        2 if it.mime.starts_with("video/") => "Video".into(),
        2 => file_name(&it.name),
        3 => "Voice message".into(),
        4 => "Sticker".into(),
        _ => "Message".into(),
    }
}

/// How far messages sent together got: as far as the last of them.
fn sent(rows: &[MessageRecord]) -> Option<Sent> {
    let far = |it: &Sent| match it {
        Sent::Failed => 0,
        Sent::Waiting => 1,
        Sent::Sent => 2,
        Sent::Delivered => 3,
        Sent::Read => 4,
    };
    rows.iter().map(|row| Sent::of(row.status)).min_by_key(far)
}

/// Not a line about the chat, which names who did it by itself.
pub fn is_from_someone(message: &MessageRecord) -> bool {
    matches!(message.system, SYSTEM_NONE | SYSTEM_CALL)
}

/// One message as the chat list and a notification say it.
pub fn preview(message: &MessageRecord, kind: u8) -> String {
    match message.system {
        SYSTEM_NONE | SYSTEM_CALL => format!("{}{}", said_by(message, kind), words(message)),
        _ => event_line(message, &profile::profile_identity()),
    }
}

/// Before what they said, where it isn't clear without.
pub fn said_by(message: &MessageRecord, kind: u8) -> String {
    if message.outgoing && kind != KIND_SELF {
        return "You: ".into();
    }
    match message.sender_ipk.as_deref().and_then(|who| who.try_into().ok()) {
        Some(who) if kind == KIND_GROUP => {
            let name = name::resolve(who);
            format!("{}: ", name.split_whitespace().next().unwrap_or(&name))
        },
        _ => String::new(),
    }
}

/// A line about the chat, the same sentences as Android's `systemLine`.
pub fn event_line(message: &MessageRecord, me: &[u8]) -> String {
    let named = |key: &[u8], ours: &str| match key.try_into() {
        _ if key == me => ours.to_string(),
        Ok(key) => name::resolve(key),
        Err(_) => "someone".into(),
    };
    let who = match &message.sender_ipk {
        Some(key) => named(key, "You"),
        None if message.outgoing => "You".into(),
        None => "Someone".into(),
    };
    let (target, detail) = match message.system {
        SYSTEM_ROLE | SYSTEM_RULES => message.content.split_once(':').unwrap_or((&message.content, "")),
        _ => (message.content.as_str(), ""),
    };
    let whom = |ours: &str| named(&hex::decode(target).unwrap_or_default(), ours);
    let to_all = detail == "1";
    match message.system {
        SYSTEM_ADDED => format!("{who} added {}", whom("you")),
        SYSTEM_LEFT => format!("{} left", whom("You")),
        SYSTEM_REMOVED => format!("{who} removed {}", whom("you")),
        SYSTEM_ROLE => match detail {
            "2" => format!("{who} made {} an owner", whom("you")),
            "1" => format!("{who} made {} an admin", whom("you")),
            _ => format!("{who} dismissed {} as admin", whom("you")),
        },
        SYSTEM_RULES => {
            let allowed = match (target, to_all) {
                ("send", true) => "everyone send messages",
                ("send", false) => "only admins send messages",
                ("edit", true) => "everyone edit group info",
                ("edit", false) => "only admins edit group info",
                ("add", true) => "everyone add members",
                ("add", false) => "only admins add members",
                ("appoint", true) => "admins make admins",
                _ => "only owners make admins",
            };
            format!("{who} let {allowed}")
        },
        SYSTEM_PICTURE if target == "removed" => format!("{who} removed the group photo"),
        SYSTEM_PICTURE => format!("{who} changed the group photo"),
        SYSTEM_DECLINED => format!("{who} declined your message request"),
        SYSTEM_TITLED => format!("{who} named the group \"{target}\""),
        _ => String::new(),
    }
}

pub fn one_line(text: &str) -> String {
    text.chars().take(300).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_emoji(text: &str) -> bool {
    let emoji = |g: &str| {
        let first = g.chars().next().unwrap_or(' ') as u32;
        first >= 0x1F000 || g.contains('\u{FE0F}') || (0x2600..0x27C0).contains(&first)
    };
    let text = text.trim();
    !text.is_empty() && text.graphemes(true).count() <= 3 && text.graphemes(true).all(emoji)
}

/// The web addresses in a text. Nothing else opens from a message, nor does an address that may
/// look like another one.
pub fn links(text: &str) -> Vec<(Range<usize>, String)> {
    let word = |word: &str| {
        let start = word.as_ptr() as usize - text.as_ptr() as usize;
        let from = ["http://", "https://", "www."].iter().filter_map(|start| word.find(start)).min()?;
        let around = |c| ['.', ',', ';', ':', '!', '?', '"', '\'', '*', '>', '»', '”', '…'].contains(&c);
        let opens = word[from..].contains(['(', '[']);
        let link = word[from..].trim_end_matches(|c| around(c) || !opens && [')', ']'].contains(&c));
        let host = link.trim_start_matches("https://").trim_start_matches("http://").trim_start_matches("www.");
        let host = host.split(['/', '?', '#']).next()?;
        let plain = host.chars().all(|c| c.is_ascii_alphanumeric() || ['.', '-', ':'].contains(&c));
        let hidden = |c: char| c.is_control() || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{FEFF}');
        if !plain || !(host.contains('.') || host.starts_with("localhost")) || link.contains(hidden) {
            return None;
        }
        let address = if link.starts_with("www.") { format!("https://{link}") } else { link.to_string() };
        Some((start + from..start + from + link.len(), address))
    };
    text.split_whitespace().filter_map(word).collect()
}

/// What the first link of ours in it leads to, and whether there is nothing else but the name it carries.
fn card(text: &str) -> Option<(Invite, bool)> {
    let (at, link) = links(text).into_iter().find(|(_, link)| is_app_link(link))?;
    let card = invites::read(link).ok()?;
    let rest = [&text[..at.start], &text[at.end..]].concat();
    let rest = rest.split_whitespace().collect::<Vec<_>>().join(" ");
    let alone = rest.is_empty() || rest == *card.name;
    Some((card, alone))
}

fn named(card: &Invite) -> String {
    format!("{}: {}", if card.card { "Contact" } else { "Invite" }, card.name)
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |now| now.as_secs())
}

/// The day a message is from, as it is said above the first one of it.
pub fn day(at: u64) -> SharedString {
    let style = match time_bucket(at * 1000, now() * 1000, platform::offset_at(at as i64)) {
        TimeBucket::Today => return "Today".into(),
        TimeBucket::Yesterday => return "Yesterday".into(),
        TimeBucket::ThisWeek | TimeBucket::ThisYear => DateStyle::Day,
        TimeBucket::Older => DateStyle::Full,
    };
    platform::format_time(at as i64, style).into()
}

/// Two times with the same number are on the same day here.
pub fn day_number(at: u64) -> i64 {
    (at as i64 + platform::offset_at(at as i64) as i64).div_euclid(86_400)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(n: usize) -> MessageRecord {
        MessageRecord {
            id: format!("{n:06}"),
            conversation_id: vec![],
            sender_ipk: None,
            content: String::new(),
            outgoing: false,
            timestamp: 0,
            status: 0,
            dispatch_id: vec![],
            edited: false,
            deleted: false,
            reply_to: None,
            system: 0,
            album_items: vec![],
            in_album: false,
            media_kind: 0,
        }
    }

    fn chat(len: usize) -> impl Fn(&str, usize) -> Vec<MessageRecord> {
        move |before, limit| {
            let end = if before.is_empty() { len } else { before.parse().unwrap() };
            (end.saturating_sub(limit)..end).map(row).collect()
        }
    }

    fn span(rows: &[MessageRecord]) -> (usize, usize) {
        let n: Vec<usize> = rows.iter().map(|row| row.id.parse().unwrap()).collect();
        assert!(n.windows(2).all(|w| w[1] == w[0] + 1), "nothing is missing or twice");
        n.first().zip(n.last()).map_or((0, 0), |(a, b)| (*a, *b))
    }

    #[test]
    fn walks_a_long_chat_to_its_start_and_back() {
        let (mut window, read) = (Window::default(), chat(1000));
        assert_eq!(span(&window.go(&Ask::Open(0), &read, steps)), (920, 999));
        let (mut oldest, mut newest) = (920, 999);
        while !window.start {
            let rows = window.go(&Ask::Older, &read, steps);
            assert!(rows.len() <= MOST + PAGE / 2);
            assert!(span(&rows).0 < oldest);
            assert!(span(&rows).1 >= oldest, "what was on screen stays loaded");
            (oldest, newest) = span(&rows);
        }
        assert_eq!(oldest, 0);
        while !window.at_end() {
            let (from, to) = span(&window.go(&Ask::Newer, &read, steps));
            assert!(to > newest && from <= newest, "{from} {to} {newest}");
            newest = to;
        }
        assert_eq!(newest, 999);
    }

    #[test]
    fn opens_at_the_first_of_many_unread() {
        for unread in [0, 5, 59, 60, 61, 79, 80, 100, 139, 160, 700, 999, 1000] {
            let mut window = Window::default();
            let (from, to) = span(&window.go(&Ask::Open(unread), chat(1000), steps));
            let first = 1000 - unread as usize;
            assert!(from <= first && (to >= first || unread == 0), "{unread}: {from} {to}");
            assert_eq!(window.fresh, (unread > 0).then(|| format!("{first:06}")));
            assert!(to - from <= MOST, "{unread}: {from} {to}");
            assert!(first < 20 || from + 15 <= first, "{unread}: something above it");
        }
    }

    /// Of a chat with a thousand messages.
    fn steps(id: &str) -> Vec<String> {
        let id = id.parse::<usize>().unwrap() + 1;
        (id..1000).rev().skip(PAGE - 1).step_by(PAGE).map(|i| format!("{i:06}")).collect()
    }

    #[test]
    fn opens_around_any_message() {
        for to in [0, 3, 21, 500, 920, 999] {
            let mut window = Window::default();
            let (from, mut last) = span(&window.go(&Ask::To(format!("{to:06}")), chat(1000), steps));
            assert!(from <= to && last >= to && (from == 0 || from + 15 <= to), "{to}: {from} {last}");
            while !window.at_end() {
                let (from, to) = span(&window.go(&Ask::Newer, chat(1000), steps));
                assert!(to > last && from <= last, "{from} {to} {last}");
                last = to;
            }
            assert_eq!(last, 999);
        }
    }

    #[test]
    fn new_messages_join_what_is_loaded() {
        let mut window = Window::default();
        window.go(&Ask::Open(0), chat(100), steps);
        assert_eq!(span(&window.go(&Ask::Again, chat(103), steps)), (20, 102));
        assert_eq!(window.go(&Ask::Again, chat(0), steps).len(), 0);
    }

    #[test]
    fn many_new_messages_leave_what_is_read() {
        let mut window = Window::default();
        window.go(&Ask::Open(0), chat(100), steps);
        window.back = true;
        assert_eq!(span(&window.go(&Ask::Again, chat(1000), steps)), (20, 339));
        assert!(!window.at_end());
        let (from, to) = span(&window.go(&Ask::Newer, chat(1000), steps));
        assert!(from <= 300 && to > 339, "{from} {to}");
    }

    #[test]
    fn finds_links_without_what_surrounds_them() {
        let found = |text: &str| links(text).into_iter().map(|(at, to)| (text[at].to_string(), to)).collect::<Vec<_>>();
        let same = |s: &str| (s.to_string(), s.to_string());
        assert_eq!(found("see https://a.org/x, and (http://b.co)."), [same("https://a.org/x"), same("http://b.co")]);
        assert_eq!(found("www.c.dev!"), [("www.c.dev".into(), "https://www.c.dev".into())]);
        assert_eq!(found("https://en.wiki.org/A_(b)"), [same("https://en.wiki.org/A_(b)")]);
        assert_eq!(found("https://web.a.org/http://b.c"), [same("https://web.a.org/http://b.c")]);
        assert!(found("https://bank.com@evil.org https://b\u{430}nk.com https://a.org/\u{202E}moc").is_empty());
        assert!(found("javascript:alert(1) file:///etc https:// www.").is_empty());
    }
}
