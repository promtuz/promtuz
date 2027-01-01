//! Keeps the system's notifications the same as what is unread. Every pass reads core again, so
//! nothing depends on having seen an event.

use std::collections::HashMap;
use std::time::Duration;
use std::time::Instant;

use async_channel::Sender;
use conversation::Id;
use conversation::one_line;
use conversation::preview;
use gpui::App;
use gpui::AppContext as _;
use gpui::Context;
use gpui::Entity;
use gpui::Global;
use gpui::SystemNotification;
use gpui::SystemNotificationAction;
use pz::api::messaging;
use pz::api::messaging::ConversationRecord;
use pz::api::privacy;
use pz::sync::app_prefs;
use pz::chats::conversation::KIND_GROUP;
use pz::chats::message::Message;
use pz::events::connection::ConnectionState;
use session::Change;
use session::Session;
use session::erase;
use session::kept::BADGE;
use session::kept::BADGE_MUTED;
use session::kept::NAME_ONLY;
use session::kept::SOUND;
use session::kept::SOUND_OPEN;

const READ: &str = "read";
/// More chats than this at once, as after days offline, are told in one notice.
const MOST: usize = 5;
/// The tag of that one. Every tag but this and the next is a chat's id in hex.
const MANY: &str = "many";
/// The tag of the one for all message requests. It remembers the newest one's chat instead of a dispatch.
const ASKS: &str = "requests";
const PRIVATE: &str = "private";
const REST: Duration = Duration::from_millis(150);

/// By tag, the newest message a notice tells: its row and its dispatch. `None` for one from before
/// this start, if it is there.
/// For the requests, how many it says instead of a message.
type Shown = HashMap<String, Option<(String, Id)>>;

pub struct Notices {
    /// A window of the app is in front, and the chat open in it.
    active: bool,
    open:   Option<Id>,
    /// The chat of a notice that was clicked, until a window goes there. Empty when it told of many.
    pub clicked: Option<Id>,
    /// Chats to mark as read, up to the message the notice told.
    read:   Vec<(Id, Option<Id>)>,
    shown:  Option<Shown>,
    /// 0 when they only say that something came, 1 with who wrote, 2 with what.
    says:   u8,
    revision: u64,
    sealed: u32,
    wake:   Sender<()>,
}

struct Shared(Entity<Notices>);

impl Global for Shared {}

impl Notices {
    pub fn start(cx: &mut App) {
        let (wake, wakes) = async_channel::bounded(1);
        let notices = cx.new(|cx| {
            let session = Session::get(cx).clone();
            cx.observe(&session, |this: &mut Self, session, cx| {
                if matches!(session.read(cx), Session::Running(ConnectionState::Removed)) {
                    this.dismiss(cx);
                }
                this.wake();
            }).detach();
            cx.subscribe(&session, |this, _, change, _| {
                if matches!(change, Change::Data(tables) if tables.iter().any(|table| table == "private_conversations")) {
                    this.revision += 1;
                }
                if matches!(change, Change::Data(tables) if tables.iter().any(|table| table != "partials")) {
                    this.wake();
                }
            })
            .detach();
            cx.spawn(async move |this, cx| {
                while wakes.recv().await.is_ok() {
                    let Ok(pass) = this.update(cx, Self::pass) else { return };
                    let start = Instant::now();
                    if let Some(pass) = pass {
                        pass.await;
                    }
                    cx.background_executor().timer(REST.max(start.elapsed() * 3)).await;
                }
            })
            .detach();
            Self { active: false, open: None, clicked: None, read: vec![], shown: None, says: 2, revision: 0, sealed: 0, wake }
        });
        cx.on_system_notification_response({
            let notices = notices.clone();
            move |response, cx| {
                notices.update(cx, |this, cx| {
                    if matches!(Session::get(cx).read(cx), Session::Running(ConnectionState::Removed)) { return }
                    let chat = hex::decode(response.tag.as_str()).ok();
                    let told = this.shown.as_mut().and_then(|shown| shown.remove(response.tag.as_str())).flatten();
                    if response.action_id.is_some() {
                        this.read.extend(chat.map(|chat| (chat, told.map(|(_, dispatch)| dispatch))));
                        return this.wake();
                    }
                    let asks = told.filter(|_| response.tag.as_str() == ASKS).map(|(_, chat)| chat);
                    this.clicked = Some(chat.or(asks).unwrap_or_default());
                    cx.notify();
                });
            }
        });
        // They hold names and words of the account that goes.
        cx.on_app_quit({
            let notices = notices.clone();
            move |cx| {
                let shown = notices.update(cx, |this, _| this.shown.take().filter(|_| erase::is_due()));
                let gone: Vec<_> = shown.unwrap_or_default().keys().map(|tag| cx.dismiss_system_notification(tag)).collect();
                async move {
                    for gone in gone {
                        gone.await;
                    }
                }
            }
        })
        .detach();
        cx.set_global(Shared(notices));
    }

    pub fn get(cx: &App) -> &Entity<Self> {
        &cx.global::<Shared>().0
    }

    /// What the person has in front of them.
    pub fn look(&mut self, active: bool, open: Option<Id>) {
        if (self.active, &self.open) != (active, &open) {
            (self.active, self.open) = (active, open);
            self.wake();
        }
    }

    /// Full means a pass is coming anyway.
    fn wake(&self) {
        self.wake.try_send(()).ok();
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.revision += 1;
        self.read.clear();
        self.clicked = None;
        self.sealed = 0;
        platform::badge(0);
        for tag in self.shown.take().unwrap_or_default().keys() {
            cx.dismiss_system_notification(tag).detach();
        }
    }

    fn pass(&mut self, cx: &mut Context<Self>) -> Option<gpui::Task<()>> {
        // What is still arriving is told once, at its end.
        let settled = matches!(Session::get(cx).read(cx), Session::Running(state) if !matches!(state, ConnectionState::Syncing | ConnectionState::Removed));
        if !settled {
            return None;
        }
        if !Session::has_account() {
            self.dismiss(cx);
            return None;
        }
        let read = std::mem::take(&mut self.read);
        let open = self.open.clone().filter(|_| self.active);
        let (active, was) = (self.active, self.shown.clone());
        let said = self.says;
        let revision = self.revision;
        Some(cx.spawn(async move |this, cx| {
            let look = async move {
                for (chat, told) in read {
                    if privacy::lock_settings(chat.clone()).is_some() { continue }
                    match told {
                        Some(message) => messaging::mark_read(chat, message).ok(),
                        None => messaging::mark_conversation_read(chat).ok(),
                    };
                }
                let arrivals = if app_prefs::get("notif_enabled").as_deref() == Some("false") { 0 } else { privacy::locked_arrivals() };
                (compare(was, active, open, said), arrivals, unread())
            };
            let ((new, gone, mut shown, says, told, heard), arrivals, unread) = cx.background_spawn(look).await;
            this.update(cx, |this, cx| {
                if revision != this.revision || matches!(Session::get(cx).read(cx), Session::Running(ConnectionState::Removed)) {
                    return;
                }
                platform::badge(unread);
                if arrivals > this.sealed {
                    show(notice(PRIVATE.into(), "Promtuz".into(), "New message".into(), vec![]), cx);
                    shown.insert(PRIVATE.into(), None);
                }
                this.sealed = arrivals;
                if arrivals == 0 && shown.remove(PRIVATE).is_some() {
                    cx.dismiss_system_notification(PRIVATE).detach();
                }
                if !told.is_empty() {
                    cx.background_spawn(async move { Message::mark_notified(&told).ok() }).detach();
                }
                for tag in &gone {
                    cx.dismiss_system_notification(tag).detach();
                }
                for notice in new {
                    show(notice, cx);
                }
                if heard && SOUND_OPEN.is_on() {
                    platform::chime();
                }
                this.shown = Some(shown);
                this.says = says;
            })
            .ok();
        }))
    }
}

fn show(notice: SystemNotification, cx: &App) {
    if !platform::notify(&notice.tag, &notice.title, &notice.body, !notice.actions.is_empty(), SOUND.is_on()) {
        cx.show_system_notification(notice);
    }
}

/// What the app's icon counts.
fn unread() -> u32 {
    let counts = messaging::unread_counts();
    if counts.is_empty() { return 0 }
    let chats = messaging::list_conversations();
    let loud = |id: &Id| chats.iter().any(|it| it.id == *id && !(it.muted && !BADGE_MUTED.is_on() || it.locked || it.hidden || it.request));
    let counts = counts.iter().filter(|it| loud(&it.conversation_id));
    match BADGE.get() {
        0 => 0,
        1 => counts.map(|it| it.count).sum(),
        _ => counts.count() as u32,
    }
}

/// What to show, which to take away, what is there after that, and whether something came that the
/// person in front of the app should hear.
fn compare(was: Option<Shown>, active: bool, open: Option<Id>, said: u8) -> (Vec<SystemNotification>, Vec<String>, Shown, u8, Vec<String>, bool) {
    let mut pending: HashMap<Id, Vec<String>> = HashMap::new();
    for (chat, message) in Message::all_pending_notifications() {
        pending.entry(chat.to_vec()).or_default().push(message);
    }
    if pending.is_empty() && was.as_ref().is_some_and(HashMap::is_empty) {
        return (vec![], vec![], Shown::new(), said, vec![], false);
    }
    let on = |key: &str| app_prefs::get(key).is_none_or(|value| value != "false");
    let (all, groups, chats) = (on("notif_enabled"), on("notif_groups"), on("notif_chats"));
    let records = messaging::list_conversations();
    let unread: HashMap<Id, u32> =
        messaging::unread_counts().into_iter().map(|it| (it.conversation_id, it.count)).collect();
    let quiet = |chat: &ConversationRecord| {
        !all || chat.locked || chat.hidden || chat.muted || chat.request || !if chat.kind == KIND_GROUP { groups } else { chats }
    };
    let silent = |chat: &ConversationRecord| quiet(chat) || open.as_ref() == Some(&chat.id);
    // What waits at the start came before.
    let first = was.is_none();
    let heard = active && was.is_some() && records.iter().any(|chat| pending.contains_key(&chat.id) && !quiet(chat));

    let mut shown = was.unwrap_or_else(|| {
        let tags = records.iter().map(|chat| hex::encode(&chat.id));
        let private = privacy::private_conversation_ids().unwrap_or_default().into_iter().map(hex::encode);
        tags.chain(private).chain([MANY.into(), ASKS.into(), PRIVATE.into()]).map(|tag| (tag, None)).collect()
    });
    let asks = records.iter().filter(|chat| chat.request && all && on("notif_requests"));
    let asks: Vec<_> = asks.filter(|chat| unread.contains_key(&chat.id) && open.as_ref() != Some(&chat.id)).collect();
    let mut gone = vec![];
    let waiting = records.iter().any(|chat| unread.contains_key(&chat.id) && !silent(chat));
    let says = if !on("notif_preview") { 0 } else if NAME_ONLY.is_on() { 1 } else { 2 };
    // What is there at the start was shown under the same choice.
    let lower = says < said && !first;
    shown.retain(|tag, message| {
        if tag == PRIVATE { return true }
        if lower && tag != MANY {
            gone.push(tag.clone());
            return false;
        }
        let id = hex::decode(tag).ok();
        let chat = records.iter().find(|chat| Some(&chat.id) == id.as_ref());
        let stays = match (chat, message) {
            (_, Some((count, asked))) if tag == ASKS => {
                *count == asks.len().to_string() && asks.iter().any(|chat| chat.id == *asked)
            },
            _ if tag == ASKS => !asks.is_empty(),
            _ if tag == MANY => !active && waiting,
            (Some(chat), _) if silent(chat) || !unread.contains_key(&chat.id) => false,
            (Some(chat), Some((message, _))) => find(&chat.id, message).is_some(),
            (Some(_), None) => true,
            (None, _) => false,
        };
        if !stays {
            gone.push(tag.clone());
        }
        stays
    });

    if let (Some(told @ None), Some(chat)) = (shown.get_mut(ASKS), asks.first()) {
        *told = Some((asks.len().to_string(), chat.id.clone()));
    }

    let told: Vec<String> = pending.values().flatten().cloned().collect();
    let (new, _): (Vec<_>, Vec<_>) =
        records.iter().filter(|chat| pending.contains_key(&chat.id)).partition(|chat| !silent(chat));
    let mut notices = vec![];
    if new.len() > MOST {
        if !active {
            notices.push(notice(MANY.into(), "New messages".into(), format!("In {} chats", new.len()), vec![]));
            shown.insert(MANY.into(), None);
        }
    } else {
        for chat in new {
            let newest = pending[&chat.id].iter().max();
            let Some(message) = newest.and_then(|id| find(&chat.id, id)) else { continue };
            let count = unread.get(&chat.id).copied().unwrap_or(1);
            let title = match (says, count) {
                (0, _) => "Promtuz".into(),
                (_, 0 | 1) => one_line(&chat.display_name),
                (_, count) => format!("{} ({count})", one_line(&chat.display_name)),
            };
            let body = if says == 2 { one_line(&preview(&message, chat.kind)) } else { "New message".into() };
            let read = SystemNotificationAction { id: READ.into(), label: "Mark as read".into() };
            let tag = hex::encode(&chat.id);
            notices.push(notice(tag.clone(), title, body, vec![read]));
            shown.insert(tag, Some((message.id, message.dispatch_id)));
        }
    }
    let newest = asks.iter().filter_map(|chat| Some((pending.get(&chat.id)?.iter().max()?, chat))).max_by_key(|(id, _)| *id);
    if let Some((_, chat)) = newest {
        let body = match asks.len() {
            _ if says == 0 => "Someone new wrote to you".into(),
            1 => format!("{} sent you a message", one_line(&chat.display_name)),
            count => format!("{count} people sent you messages"),
        };
        notices.push(notice(ASKS.into(), "Message request".into(), body, vec![]));
        shown.insert(ASKS.into(), Some((asks.len().to_string(), chat.id.clone())));
    }
    // The new one takes the old one's place by itself.
    gone.retain(|tag| !notices.iter().any(|new| new.tag == *tag));
    (notices, gone, shown, says, told, heard)
}

/// `None` once it was deleted.
fn find(chat: &Id, message: &str) -> Option<messaging::MessageRecord> {
    let recent = messaging::recent_incoming(chat.clone(), 50).ok()?;
    recent.into_iter().find(|it| it.id == message)
}

// ponytail: some Linux desktops read markup in the body. See whether gpui escapes it when that
// build is first run.
fn notice(tag: String, title: String, body: String, actions: Vec<SystemNotificationAction>) -> SystemNotification {
    SystemNotification { tag: tag.into(), title: title.into(), body: body.into(), actions }
}
