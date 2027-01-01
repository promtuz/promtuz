//! The main screen: the list of chats beside the one that is open.

mod actions;
mod add;
mod chat;
mod commands;
mod compare;
mod crop;
mod drafts;
mod forward;
mod found;
mod gather;
mod group;
mod list;
mod nickname;
mod people;
mod person;
mod pick;
mod presence;
mod private;
mod remind;
mod requests;
mod row;
mod set;
mod stickers;

use std::collections::HashMap;
use std::time::Duration;
use std::time::Instant;

use async_channel::Receiver;
use async_channel::Sender;
use common::proto::client_rel::ACTIVITY_TYPING;
use conversation::Conversation;
use conversation::Event;
use conversation::Kept;
use conversation::StickerPage;
use conversation::voice;
use conversation::voice::Voice;
use gpui::App;
use gpui::Bounds;
use gpui::Context;
use gpui::Div;
use gpui::Stateful;
use gpui::ElementInputHandler;
use gpui::Entity;
use gpui::FocusHandle;
use gpui::Focusable as _;
use gpui::FontWeight;
use gpui::KeyDownEvent;
use gpui::MouseButton;
use gpui::MouseMoveEvent;
use gpui::Pixels;
use gpui::Render;
use gpui::Role;
use gpui::SharedString;
use gpui::Task;
use gpui::WeakEntity;
use gpui::Window;
use gpui::canvas;
use gpui::div;
use gpui::point;
use gpui::prelude::*;
use gpui::px;
use gpui::size;
use gpui::svg;
use pz::sync::app_prefs;
use pz::chats::draft;
use pz::events::connection::ConnectionState;
use session::Change;
use session::Session;
use session::backup::Backups;
use session::update::Update;
use settings::Settings;
use settings::inspect::Inspect;
use settings::inspect::What;
use ui::FieldEvent;
use ui::Motion;
use ui::Popup;
use ui::Portrait;
use ui::TextField;
use ui::Theme;
use ui::avatar;
use ui::button;
use ui::clear;
use ui::frame_time;
use ui::glide;
use ui::icon;
use ui::mix;
use ui::saved_avatar;
use ui::scrollbar;
use ui::surface;

use crate::chat::Account;
use crate::chat::Chat;
use crate::chat::Id;
use crate::found::Found;
use crate::group::Group;
use crate::list::List;
use crate::list::ROW;
use crate::presence::People;
use crate::remind::Need;
use crate::remind::REMINDER;

pub use commands::AddSomeone;
pub use commands::Attach;
pub use commands::Find;
pub use commands::FindAll;
pub use commands::GroupInfo;
pub use commands::MessageAfter;
pub use commands::MessageBefore;
pub use commands::NewChat;
pub use commands::NewGroup;
pub use commands::NextChat;
pub use commands::OpenSettings;
pub use commands::PreviousChat;
pub use commands::Shortcuts;
pub use commands::bind_keys;
pub use conversation::Save;
pub use drafts::start as keep_drafts;

const HEADER: f32 = 52.;
const LIST_TOP: f32 = 98.;
const PICTURE: f32 = 44.;
const OWN_PICTURE: f32 = 30.;

const SIDE: f32 = 300.;
/// The sidebar with only the pictures, which stay where they are in the full list.
const STRIP: f32 = PICTURE + 2. * INSET + 1.;
const INSET: f32 = 20.;
/// What the strip needs above the search for our picture, below the window's buttons.
const LOWER: f32 = 40.;
/// The least that both the sidebar and the open chat get.
const LEAST: f32 = 240.;
/// Dragged below this it snaps to the strip.
const SNAP: f32 = 170.;
/// Narrower windows show either the list or a chat beside the strip.
const NARROW: f32 = 560.;
const SIDE_PREF: &str = "desktop_sidebar";

/// Core says so again while it goes on.
const TYPING: Duration = Duration::from_secs(6);
/// A connection that comes back sooner isn't worth a word.
const BLIP: Duration = Duration::from_secs(1);
const MINUTE: Duration = Duration::from_secs(60);
const CONNECTED: &str = "Chats";
const REQUESTS: &str = "Message requests";
const UPDATING: &str = "Updating";

pub struct ChatsScreen {
    account:  Option<Account>,
    list:     List,
    private:  private::Access,
    /// By chat and person.
    typing:   HashMap<(Id, Vec<u8>), Task<()>>,
    people:   People,
    /// The title, and the one it is replacing.
    title:    (&'static str, &'static str),
    turn:     Motion,
    field:    Entity<TextField>,
    query:    SharedString,
    found:    Found,
    focus:    FocusHandle,
    /// The last one is open, the others are fading out.
    popups:   Vec<Entity<Popup>>,
    /// The chat whose menu is open.
    menu_of:  Option<Id>,
    /// The sidebar's width in a wide window.
    want:     f32,
    side:     Option<Motion>,
    dragging: bool,
    chat:     Option<Entity<Conversation>>,
    /// The one before it, fading out below it.
    last:     Option<Entity<Conversation>>,
    kept:     HashMap<Id, Kept>,
    storing:  Task<()>,
    group:    Group,
    /// Where to go once it is listed.
    wanted:   Option<Id>,
    /// Opens when the settings are left, which ask first about what isn't saved.
    after:    Option<Id>,
    /// What the pane says fading in.
    opened:   Motion,
    /// 1 while a chat is open.
    open:     Motion,
    /// The strip of a voice message that plays.
    voice:    Motion,
    /// The recovery phrase isn't written down.
    due:      bool,
    /// What the card is about, also while it leaves.
    need:     Need,
    /// 1 while it shows.
    remind:   Motion,
    reminder: FocusHandle,
    /// How many requests there are and who they are from.
    asks:     (u32, SharedString),
    /// 1 while the card of the requests shows.
    asked:    Motion,
    request:  FocusHandle,
    /// 1 while the requests are listed, and the button that leaves them.
    apart:    Motion,
    back:     FocusHandle,
    /// Over everything while it is open.
    settings: Option<Entity<Settings>>,
    stickers: WeakEntity<StickerPage>,
    /// Our own picture.
    own:      FocusHandle,
    /// Has the chats read again.
    wake:     Sender<()>,
    /// The button that starts something new, and the one under an empty list.
    add:      [FocusHandle; 2],
    /// 1 while the first of them shows.
    compose:  Motion,
    /// The contacts it opens, and the page of shortcuts.
    new:      WeakEntity<Popup>,
    guide:    WeakEntity<Popup>,
    more:     FocusHandle,
    arrival:  Option<Arrival>,
    drawn:    Option<Instant>,
}

/// The pictures the linking screen leaves behind, flying to their places here.
struct Arrival {
    account: Portrait,
    chats:   Vec<Portrait>,
    clock:   f32,
}

/// Where everything is in this frame.
struct Frame {
    /// The list has the keyboard, not a field.
    reads: bool,
    theme: Theme,
    side:  f32,
    /// 1 when the sidebar is only the strip.
    shut:  f32,
    /// Seconds since the chats came in, endless when nothing arrives.
    clock: f32,
    /// Where the list starts.
    top:   f32,
    /// How much lower the search is than in the full list.
    lower: f32,
}

impl Frame {
    /// 0 to 1, starting at `from` and taking `long` seconds.
    fn part(&self, from: f32, long: f32) -> f32 {
        ease((self.clock - from) / long)
    }

    /// Our own picture: at the end of the title, or over the others in the strip.
    fn own(&self) -> Bounds<Pixels> {
        let end = self.side - 12. - OWN_PICTURE;
        let left = end + ((self.side - 1. - OWN_PICTURE) / 2. - end) * self.shut;
        let top = (HEADER - OWN_PICTURE) / 2. + self.lower * 1.1;
        Bounds::new(point(px(left), px(top)), size(px(OWN_PICTURE), px(OWN_PICTURE)))
    }
}

/// Only macOS draws them over our own page.
fn has_buttons(window: &Window) -> bool {
    cfg!(target_os = "macos") && !window.is_fullscreen()
}

/// Unlike what the title says of the connection.
fn is_place(title: &str) -> bool {
    title == CONNECTED || title == REQUESTS
}

fn ease(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

impl ChatsScreen {
    /// `arrival` is the account's picture and the chats' that the linking screen shows.
    pub fn new(arrival: Option<(Portrait, Vec<Portrait>)>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::watch_locks(window, cx);
        let session = Session::get(cx).clone();
        let (wake, changes) = async_channel::bounded(1);
        wake.try_send(()).ok();
        let read = wake.clone();
        cx.subscribe(&session, move |this, _, change, cx| match change {
            Change::Data(tables) if tables.iter().any(|table| table != "partials") => {
                this.lock_changed(tables, cx);
                // Full means it reads again anyway.
                read.try_send(()).ok();
            },
            Change::Data(_) => {},
            Change::Activity { chat, person, bits } => this.activity(chat, person, *bits, cx),
            Change::Presence { person, state } => this.presence(person, state, cx),
        })
        .detach();
        cx.observe(&session, |this, _, cx| this.follow_connection(cx)).detach();
        // What had it is gone, such as the row of someone who was just blocked.
        cx.on_focus_lost(window, |this, window, cx| {
            if this.popups.is_empty() && this.settings.is_none() {
                this.settle(window, cx);
            }
        })
        .detach();
        // "Today" becomes "Yesterday".
        cx.spawn(async move |this, cx| {
            while this.update(cx, |_, cx| cx.notify()).is_ok() {
                cx.background_executor().timer(MINUTE).await;
            }
        })
        .detach();
        let field = cx.new(|cx| TextField::new("Search", 256, window, cx).reject_overflow());
        cx.observe(&field, |this, field, cx| {
            let text = field.read(cx).text().clone();
            if this.query != text {
                this.search_changed();
                this.query = text;
                let chats = this.list.chats.clone();
                this.list.set(chats, &this.query, true);
                this.find(cx);
                cx.notify();
            }
        })
        .detach();
        cx.subscribe_in(&field, window, |this, field, event, window, cx| match event {
            FieldEvent::Submit if field.focus_handle(cx).is_focused(window) => {
                this.search_submit(window, cx);
            },
            FieldEvent::Submit | FieldEvent::Paste(_) => {},
            FieldEvent::Cancel => this.end_search(window, cx),
        })
        .detach();
        let focus = cx.focus_handle().tab_stop(true);
        focus.focus(window, cx);
        let mut this = Self {
            account: None,
            list: List::new(),
            private: private::Access::default(),
            typing: HashMap::new(),
            people: People::new(),
            title: (CONNECTED, CONNECTED),
            turn: Motion::smooth(1., 0.4),
            field,
            query: SharedString::default(),
            found: Found::default(),
            focus,
            popups: vec![],
            menu_of: None,
            want: SIDE,
            side: None,
            dragging: false,
            chat: None,
            last: None,
            kept: Self::watch_drafts(cx),
            storing: Task::ready(()),
            group: Group::new(),
            wanted: None,
            after: None,
            opened: Motion::smooth(1., 0.35),
            open: Motion::smooth(0., 0.3),
            voice: Motion::snappy(0., 0.3),
            due: false,
            need: Need::Phrase,
            remind: Motion::snappy(0., 0.4),
            reminder: cx.focus_handle().tab_stop(true),
            asks: (0, SharedString::default()),
            asked: Motion::snappy(0., 0.4),
            request: cx.focus_handle().tab_stop(true),
            apart: Motion::smooth(0., 0.35),
            back: cx.focus_handle().tab_stop(true),
            settings: None,
            stickers: WeakEntity::new_invalid(),
            wake: wake.clone(),
            own: cx.focus_handle().tab_stop(true),
            add: [0; 2].map(|_| cx.focus_handle().tab_stop(true)),
            compose: Motion::bouncy(0., 0.35),
            new: WeakEntity::new_invalid(),
            guide: WeakEntity::new_invalid(),
            more: cx.focus_handle().tab_stop(true),
            arrival: arrival.map(|(account, chats)| Arrival { account, chats, clock: 0. }),
            drawn: None,
        };
        cx.observe(&Backups::get(cx).clone(), |_, _, cx| cx.notify()).detach();
        cx.observe(&Update::get(cx).clone(), |_, _, cx| cx.notify()).detach();
        let voice = Voice::get(cx);
        cx.observe(&voice, |_, _, cx| cx.notify()).detach();
        this.follow_connection(cx);
        this.keep_reading(changes, cx);
        this
    }

    /// Reads the chats after every change. While core keeps changing them this mostly rests.
    fn keep_reading(&self, changes: Receiver<()>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let (side, due, drafts) = cx
                .background_spawn(async {
                    (app_prefs::get(SIDE_PREF).and_then(|side| side.parse::<f32>().ok()), recovery::is_due(), draft::all())
                })
                .await;
            this.update(cx, |this, _| {
                this.due = due;
                for (id, draft) in drafts {
                    this.kept.entry(id).or_insert_with(|| Kept::stored(draft));
                }
            })
            .ok();
            if let Some(side) = side.filter(|side| side.is_finite()) {
                this.update(cx, |this, _| this.want = side).ok();
            }
            while changes.recv().await.is_ok() {
                let start = Instant::now();
                let Ok((revision, keep)) = this.read_with(cx, |this, _| {
                    let drafts = this.kept.iter().filter(|(_, kept)| !kept.is_empty()).map(|(id, _)| id);
                    (this.private.revision, drafts.chain(&this.wanted).chain(&this.list.selected).cloned().collect())
                }) else { return };
                let ((account, chats, known), has_codes) = cx.background_spawn(async move {
                    (chat::load(keep), pz::api::privacy::private_conversation_ids().is_ok_and(|ids| !ids.is_empty()))
                }).await;
                let rest = (start.elapsed() * 3).max(Duration::from_millis(60));
                let shown = this.update(cx, |this, cx| {
                    if revision != this.private.revision { return }
                    this.private.has_codes = has_codes;
                    if this.account.as_ref() != Some(&account) {
                        this.account = Some(account);
                        cx.notify();
                    }
                    this.know(known);
                    this.show(chats, cx);
                    this.read_group(cx);
                });
                if shown.is_err() {
                    return;
                }
                cx.background_executor().timer(rest).await;
            }
        })
        .detach();
    }

    fn show(&mut self, mut chats: Vec<Chat>, cx: &mut Context<Self>) {
        self.private.include_hidden(&mut chats);
        for chat in &mut chats {
            chat.here = !chat.locked && self.people.is_here(&chat.key);
        }
        if chats == self.list.chats {
            return;
        }
        // One may be gone or locked since the window before this one was closed.
        if self.list.chats.is_empty() {
            self.kept.retain(|id, _| chats.iter().any(|chat| chat.id == *id && !chat.locked));
        }
        let invalid: Vec<_> = self.list.chats.iter().filter(|old| {
            !old.locked && !old.bare && !chats.iter().any(|it| it.id == old.id && !it.locked)
        }).map(|it| it.id.clone()).collect();
        for id in invalid {
            self.hide_content(&id, cx);
        }
        // A message ends the typing that announced it.
        let at = |chats: &[Chat], id: &Id| chats.iter().find(|chat| chat.id == *id).map(|chat| chat.at);
        self.typing.retain(|(id, _), _| at(&chats, id) <= at(&self.list.chats, id));
        self.found.keep(&chats);
        self.count_requests(&chats);
        // Its newest message is gone, and maybe more.
        let less = self.found.hits.iter().any(|hit| at(&chats, &hit.chat.id) < at(&self.list.chats, &hit.chat.id));
        let request = |list: &List| list.current().is_some_and(|chat| chat.request);
        let asked = request(&self.list);
        self.list.set(chats, &self.query, false);
        // The open one is a chat now, or the last one was answered.
        if asked && self.list.selected.is_some() && !request(&self.list) || self.asks.0 == 0 {
            self.show_requests(false, cx);
        }
        if less {
            self.find(cx);
        }
        // It may be the open one that is gone.
        if self.list.selected.is_none() {
            self.leave(cx);
        }
        cx.notify();
    }

    fn activity(&mut self, chat: &Id, person: &[u8], bits: u16, cx: &mut Context<Self>) {
        let was = self.typing.len();
        let key = (chat.clone(), person.to_vec());
        if bits & ACTIVITY_TYPING == 0 {
            self.typing.remove(&key);
        } else {
            let over = key.clone();
            let task = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(TYPING).await;
                this.update(cx, |this, cx| this.activity(&over.0, &over.1, 0, cx)).ok();
            });
            self.typing.insert(key, task);
        }
        if was != self.typing.len() {
            self.list.renew_line(chat);
            cx.notify();
        }
    }

    fn follow_connection(&mut self, cx: &mut Context<Self>) {
        if matches!(Session::get(cx).read(cx), Session::Running(ConnectionState::Removed)) {
            self.relock(cx);
        }
        let title = |this: &Self, cx: &Context<Self>| match Session::get(cx).read(cx) {
            Session::Running(ConnectionState::Connected) if this.list.requests => REQUESTS,
            Session::Running(ConnectionState::Connected) => CONNECTED,
            Session::Running(ConnectionState::Syncing) => UPDATING,
            Session::Running(ConnectionState::Resolving | ConnectionState::Connecting | ConnectionState::Handshaking) => {
                "Connecting"
            },
            Session::Running(ConnectionState::Removed) => "Signed out",
            _ => "Offline",
        };
        let now = title(self, cx);
        if is_place(now) {
            return self.set_title(now, cx);
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(BLIP).await;
            this.update(cx, |this, cx| this.set_title(title(this, cx), cx)).ok();
        })
        .detach();
    }

    fn set_title(&mut self, title: &'static str, cx: &mut Context<Self>) {
        if self.title.0 != title {
            self.title = (title, self.title.0);
            self.turn.jump(0.);
            cx.notify();
        }
        if !is_place(title) && title != UPDATING {
            self.lose_sight();
            cx.notify();
        }
    }

    fn select(&mut self, id: Id, window: &mut Window, cx: &mut Context<Self>) {
        if self.list.chats.iter().any(|chat| chat.id == id && chat.locked) && !self.private.allows(&id) {
            return self.ask_unlock(id, window, cx);
        }
        let request = self.list.chats.iter().find(|chat| chat.id == id).map(|chat| chat.request);
        if self.list.selected.as_ref() != Some(&id) && let Some(request) = request {
            self.show_requests(request, cx);
            if !self.private.allows(&id) { self.leave(cx) }
            self.wanted = None;
            self.list.select(id.clone());
            let kept = self.kept.remove(&id);
            if kept.as_ref().is_some_and(|kept| kept.line().is_some()) {
                self.list.renew_line(&id);
            }
            let chat = cx.new(|cx| Conversation::new(id, kept, window, cx));
            cx.subscribe_in(&chat, window, |this, chat, event, window, cx| match event {
                Event::Leave if this.leave_panel(window, cx) => {},
                Event::Leave => {
                    this.focus.focus(window, cx);
                    this.close_chat(cx);
                },
                Event::Open(popup) => this.open(popup.clone(), cx),
                Event::Inspect(items) => {
                    let what = What::Messages(chat.read(cx).chat.clone(), items.clone());
                    let inspect = cx.new(|cx| Inspect::new(what, cx));
                    let popup = cx.new(|cx| Popup::view(None, inspect, window, cx));
                    this.open(popup, cx);
                },
                Event::Contact => this.share_contact(window, cx),
                Event::Meet(invite) => this.meet(invite.clone(), window, cx),
                Event::Link(link) => this.open_link(link.clone(), window, cx),
                Event::Answer(answer) => this.answer(chat.read(cx).chat.clone(), *answer, window, cx),
                Event::Forward(items, subject) => this.forward(items.clone(), subject.clone(), window, cx),
                Event::Person(who, name) => this.see_person(who.clone(), name.clone(), window, cx),
                Event::Stickers(pack) => this.open_stickers(pack.clone(), window, cx),
            })
            .detach();
            self.chat = Some(chat);
            self.opened.jump(0.);
            cx.notify();
        }
    }

    /// At a message that was found. The others stay listed.
    fn open_at(&mut self, chat: Id, message: String, window: &mut Window, cx: &mut Context<Self>) {
        self.select(chat.clone(), window, cx);
        // It may be gone.
        let Some(open) = self.chat.as_ref().filter(|open| open.read(cx).chat == chat) else { return };
        let sought = self.query.clone();
        open.update(cx, |open, cx| {
            open.sought = sought;
            open.jump(message, cx);
        });
        self.uncover(window);
        self.write(window, cx);
    }

    /// The chat that can be seen.
    pub fn open_chat(&self, cx: &App) -> Option<&Id> {
        self.list.selected.as_ref().filter(|_| self.settings.as_ref().is_none_or(|it| !it.read(cx).covers() && it.read(cx).is_closing()))
    }

    /// Nothing is open above the chats.
    pub fn is_free(&self) -> bool {
        self.popups.is_empty()
    }

    pub fn go_to(&mut self, id: Id, cx: &mut Context<Self>) {
        (self.wanted, self.after) = (Some(id), None);
        cx.notify();
    }

    /// Remembers what was written and read in the open chat.
    fn leave(&mut self, cx: &mut Context<Self>) {
        if self.list.selected.as_ref().is_some_and(|id| self.private.allows(id)) { return self.relock(cx) }
        if let Some(chat) = self.chat.take() {
            let (id, kept) = chat.update(cx, |chat, cx| (chat.chat.clone(), chat.keep(cx)));
            if self.list.chats.iter().any(|it| it.id == id && it.bare) {
                // It goes if nothing was written.
                self.wake.try_send(()).ok();
            }
            self.kept.insert(id.clone(), kept);
            self.store_draft(&id, cx);
            if self.kept[&id].line().is_some() {
                self.list.renew_line(&id);
            }
            self.last = Some(chat);
        }
    }

    /// The keyboard goes to the open chat.
    fn write(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(chat) = self.chat.as_ref().filter(|_| !self.covered(window)) {
            chat.update(cx, |chat, cx| chat.focus(window, cx));
        }
    }

    /// The keyboard goes back to the chats, for a popup to return it there: what opened it may go.
    pub(crate) fn settle(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(settings) = self.settings.as_ref().filter(|it| !it.read(cx).is_closing()) {
            return settings.update(cx, |settings, cx| settings.focus(window, cx));
        }
        self.focus.focus(window, cx);
        self.write(window, cx);
    }

    fn close_chat(&mut self, cx: &mut Context<Self>) {
        if self.list.selected.is_some() {
            self.leave(cx);
            self.list.deselect();
            cx.notify();
        }
    }

    /// In the open chat, or in all.
    fn find_here(&mut self, _: &Find, window: &mut Window, cx: &mut Context<Self>) {
        if !self.popups.is_empty() {
            return;
        }
        if let Some(settings) = self.settings.as_ref().filter(|it| !it.read(cx).is_closing()) {
            return settings.update(cx, |settings, cx| settings.search(window, cx));
        }
        self.uncover(window);
        match self.chat.as_ref().filter(|_| self.list.current().is_some_and(|chat| !chat.locked || self.private.allows(&chat.id))) {
            Some(chat) => chat.update(cx, |chat, cx| chat.find(window, cx)),
            None => self.search_all(window, cx),
        }
    }

    fn search_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.relock(cx);
        self.unfold(window, cx);
        self.field.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// For what the strip has no room for.
    pub(crate) fn unfold(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.side.as_ref().is_some_and(|side| side.get() < SNAP) {
            if f32::from(window.viewport_size().width) < NARROW {
                self.close_chat(cx);
            }
            self.want = self.want.max(SIDE);
            self.keep_side(cx);
        }
    }

    fn first_result(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(&first) = self.list.rows.first() {
            let id = self.list.current().filter(|chat| self.list.place(&chat.id).is_some());
            let id = id.unwrap_or(&self.list.chats[first]).id.clone();
            self.select(id, window, cx);
            self.end_search(window, cx);
        } else if let Some((chat, id)) = self.found.first() {
            self.open_at(chat, id, window, cx);
        }
    }

    fn end_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.field.update(cx, |field, cx| field.set_text(SharedString::default(), cx));
        // Unless a message is being written.
        if self.field.focus_handle(cx).is_focused(window) {
            self.focus.focus(window, cx);
        }
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.is_some() {
            return;
        }
        let keys = event.keystroke.modifiers;
        if keys.modified() {
            return;
        }
        let by = match event.keystroke.key.as_str() {
            "down" => 1,
            "up" => -1,
            "escape" if self.list.selected.is_none() && self.query.is_empty() && self.list.requests => {
                self.show_requests(false, cx);
                return self.settle(window, cx);
            },
            "escape" if self.list.selected.is_none() => return self.end_search(window, cx),
            "escape" if self.covered(window) && self.leave_panel(window, cx) => return cx.stop_propagation(),
            "escape" if self.chat.as_ref().is_some_and(|chat| chat.update(cx, |chat, cx| chat.back(cx))) => {
                return cx.stop_propagation();
            },
            "escape" if self.leave_panel(window, cx) => return cx.stop_propagation(),
            "escape" => return self.close_chat(cx),
            // Any other button takes it itself.
            "enter" if self.focus.is_focused(window) => {
                self.write(window, cx);
                return cx.stop_propagation();
            },
            _ => return,
        };
        if let Some(id) = self.list.go(by) {
            if let Some(chat) = self.list.chats.iter().find(|chat| chat.id == id) {
                self.field.update(cx, |field, cx| field.tell(chat.name.clone(), cx));
            }
            self.select(id, window, cx);
        }
        cx.stop_propagation();
    }

    fn drag(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.dragging {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            return self.drop_edge(cx);
        }
        let (x, width) = (f32::from(event.position.x), f32::from(window.viewport_size().width));
        if width < NARROW {
            // There the strip is what a chat leaves of the list. Pulled open, it is the list again.
            if x > SNAP {
                self.dragging = false;
                self.close_chat(cx);
            }
            return;
        }
        self.want = if x < SNAP { STRIP } else { x.clamp(LEAST, width - LEAST) };
        // The strip has no room for the search.
        if x < SNAP {
            self.end_search(window, cx);
        }
        cx.notify();
    }

    fn drop_edge(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.dragging) {
            self.keep_side(cx);
            cx.notify();
        }
    }

    fn keep_side(&self, cx: &mut Context<Self>) {
        let side = self.want.to_string();
        cx.background_spawn(async move { app_prefs::set(SIDE_PREF, &side) }).detach();
    }

    /// Moves everything on to this frame.
    fn step(&mut self, width: f32, window: &mut Window, cx: &mut Context<Self>) -> Frame {
        let dt = frame_time(self.drawn, cx);
        let open = self.list.selected.is_some();
        let want = match width < NARROW {
            true if open => STRIP,
            true => width,
            false if self.want < SNAP => STRIP,
            false => self.want.clamp(LEAST, width - LEAST),
        };
        self.follow_group(window, cx);
        let mut moving = self.group.step(dt);
        match &mut self.side {
            // It sticks to the pointer, and a full list to its window.
            Some(side) if !((self.dragging || !open && width < NARROW) && (side.get() - want).abs() < 40.) => {
                moving |= side.step(want, dt);
            },
            Some(side) => side.jump(want),
            None => self.side = Some(Motion::snappy(want, 0.4)),
        }
        let need = self.needed(cx);
        self.need = need.unwrap_or(self.need);
        moving |= self.remind.step(need.is_some() as u8 as f32, dt);
        // The strip has no room for the way back.
        if self.list.requests && want == STRIP && width >= NARROW {
            cx.defer_in(window, |this, _, cx| this.show_requests(false, cx));
        }
        let asks = self.asks.0 > 0 && !self.list.requests && self.query.is_empty();
        moving |= self.asked.step(asks as u8 as f32, dt);
        moving |= self.apart.step(self.list.requests as u8 as f32, dt);
        let side = self.side.as_ref().map_or(want, Motion::get);
        let shut = 1. - ease((side - 100.) / 120.);
        let buttons = has_buttons(window) as u8 as f32;
        let lower = LOWER * shut * glide("window buttons", buttons, Motion::smooth, 0.3, window, cx);
        let top = LIST_TOP + lower + REMINDER * (self.remind.get() + self.asked.get()) * (1. - shut);
        self.list.height = (f32::from(window.viewport_size().height) - top).max(ROW);
        // Nothing new is asked for while something is looked for.
        let compose = self.account.is_some() && !self.list.is_empty() && !self.list.requests && self.query.is_empty();
        moving |= self.compose.step(compose as u8 as f32, dt);
        self.list.below = self.found.height() + if compose { add::ROOM } else { 0. };
        moving |= self.list.step(dt) | self.found.step(self.list.rows.len(), dt);
        moving |= self.turn.step(1., dt);
        moving |= self.step_status(self.opened.get() <= 0., dt);
        moving |= self.opened.step(1., dt);
        moving |= self.open.step(open as u8 as f32, dt);
        let voice = Voice::get(cx);
        // Without a chat there is nothing to stop it with.
        if !open && voice.read(cx).is_open() {
            cx.defer(move |cx| voice.update(cx, |voice, cx| voice.stop(cx)));
        }
        moving |= self.voice.step((open && Voice::get(cx).read(cx).is_open()) as u8 as f32, dt);
        // Nothing can be typed in a chat that was left.
        if self.last.as_ref().is_some_and(|last| last.update(cx, |last, cx| last.is_focused(window, cx))) {
            cx.defer_in(window, |this, window, cx| this.focus.focus(window, cx));
        }
        if self.opened.get() >= 1. && open || self.open.get() <= 0. {
            self.last = None;
        }
        // They stayed in the settings.
        if self.popups.is_empty() && self.settings.as_ref().is_some_and(|it| !it.read(cx).may_leave()) {
            self.after = None;
        }
        if self.account.is_some() && let Some(id) = self.wanted.take_if(|id| self.list.chats.iter().any(|chat| chat.id == *id)) {
            cx.defer_in(window, |this, window, cx| {
                this.close_popup(window, cx);
                if let Some(settings) = this.settings.clone().filter(|it| !it.read(cx).is_closing() && it.read(cx).unsaved(cx)) {
                    this.after = Some(id);
                    return settings.update(cx, |settings, cx| settings.close(window, cx));
                }
                this.close_settings(window, cx);
                this.select(id, window, cx);
                this.end_search(window, cx);
                this.write(window, cx);
            });
        }
        let mut clock = f32::INFINITY;
        if let Some(arrival) = &mut self.arrival {
            arrival.clock += dt;
            clock = arrival.clock;
            moving = true;
            if clock > 1.6 {
                self.arrival = None;
            }
        }
        self.drawn = moving.then(|| cx.background_executor().now());
        if moving {
            window.request_animation_frame();
        }
        // The strip hides these, and the first chat takes the last.
        let gone = if self.list.requests { self.own.is_focused(window) } else { self.back.is_focused(window) } || !asks && self.request.is_focused(window);
        let gone = gone || !compose && self.add[0].is_focused(window) || self.chat.is_none() && self.more.is_focused(window);
        let gone = gone || shut >= 1. && [&self.reminder, &self.request, &self.back].iter().any(|it| it.is_focused(window));
        if gone || (shut >= 1. || !self.list.is_empty()) && self.add[1].is_focused(window) {
            cx.defer_in(window, |this, window, cx| this.settle(window, cx));
        }
        // And the field. Left alone, losing it would count as pressing Enter.
        if want == STRIP && shut >= 1. && (!self.query.is_empty() || self.field.focus_handle(cx).is_focused(window)) {
            cx.defer_in(window, Self::end_search);
        }
        Frame { theme: Theme::of(window), reads: self.focus.is_focused(window), side, shut, clock, top, lower }
    }
}

impl Render for ChatsScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let began = Instant::now();
        let viewport = window.viewport_size();
        let (width, height) = (f32::from(viewport.width), f32::from(viewport.height));
        let page = div().id("page").role(Role::Group).absolute().top_0().left_0().size_full().overflow_hidden().text_size(px(14.)).line_height(px(20.));
        if self.private.covered() { return page.bg(Theme::of(window).grouped_page) }
        if self.account.is_none() {
            let left = self.arrival.iter().flat_map(|arrival| arrival.chats.iter().chain([&arrival.account]));
            return page.children(left.map(|it| portrait(it, 0., (0., 0.), 0.)));
        }
        let frame = self.step(width, window, cx);
        let theme = frame.theme;
        let settings = self.settings.clone();
        if let Some(settings) = &settings {
            settings.update(cx, |settings, _| settings.from = (frame.side, (!self.list.requests).then(|| frame.own())));
        }
        // Nothing of it can be seen, nor counts as read.
        if settings.as_ref().is_some_and(|settings| settings.read(cx).covers()) {
            return self.commands(page, cx).children(settings).children(self.popups.clone()).children(ui::meter(began, window));
        }
        let (dot, update) = self.update_button(&frame, window, cx);
        let dot = ui::glide("update dot", dot as u8 as f32, Motion::bouncy, 0.4, window, cx).max(0.);
        let slid = frame.side * (frame.part(0., 0.6) - 1.);
        let own = self.account.as_ref().filter(|_| self.apart.get() < 1. && frame.part(0., 0.6) >= 1.);
        let sidebar = div()
            .absolute()
            .top_0()
            .left(px(slid))
            .w(px(frame.side))
            .h_full()
            .overflow_hidden()
            .bg(theme.card)
            .border_r_1()
            .border_color(theme.divider)
            .child(self.header(&frame, update, window, cx))
            .children(own.map(|account| self.own_picture(account, dot, &frame, cx)))
            .child(self.search(&frame, window, cx))
            .children(self.reminder(&frame, cx))
            .children(self.requests_card(&frame, cx))
            .child(self.rows(&frame, cx))
            .children(self.compose(&frame, cx))
            .child(div().absolute().top(px(frame.top)).left_0().right(px(4.)).bottom_0().child(scrollbar("chats bar", &self.list.scroll, window, cx)));
        let edge = div()
            .id("edge")
            .absolute()
            .top_0()
            .left(px(frame.side - 5.))
            .w(px(9.))
            .h_full()
            .cursor_col_resize()
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                this.dragging = true;
                cx.stop_propagation();
            }));
        // Whatever is typed over the list goes to the open chat, if it can be seen.
        let chat = self.chat.as_ref().filter(|_| !self.covered(window));
        let (focus, field) = (self.focus.clone(), chat.and_then(|chat| chat.read(cx).field().cloned()));
        let typed = canvas(|_, _, _| (), move |bounds, _, window, cx| {
            if let Some(field) = field {
                window.handle_input(&focus, ElementInputHandler::new(bounds, field), cx);
            }
        });
        let resizable = width >= NARROW || self.list.selected.is_some();
        self.commands(page, cx).when(self.dragging, |page| page.cursor_col_resize())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_mouse_move(cx.listener(Self::drag))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.drop_edge(cx)))
            .child(self.pane(&frame, (width, height), window, cx))
            .child(sidebar)
            .when(resizable, |page| page.child(edge))
            .children(self.arrival(&frame))
            .children(settings)
            .children(self.popups.clone())
            .child(typed.absolute())
            .children(ui::meter(began, window))
    }
}

/// One of the arriving pictures, `t` of the way to its place.
fn portrait(it: &Portrait, t: f32, to: (f32, f32), side: f32) -> Div {
    let at = |from: gpui::Pixels, to: f32| from + (px(to) - from) * t;
    let from = it.bounds;
    div()
        .absolute()
        .left(at(from.left(), to.0))
        .top(at(from.top(), to.1))
        .child(avatar(&it.name, &it.key, at(from.size.width, side)))
}

impl ChatsScreen {
    fn arrival(&self, frame: &Frame) -> Vec<Div> {
        let Some(arrival) = &self.arrival else { return vec![] };
        let own = frame.part(0., 0.6);
        let mut flying = vec![];
        if own < 1. {
            let to = frame.own().origin;
            flying.push(portrait(&arrival.account, own, (to.x.into(), to.y.into()), OWN_PICTURE));
        }
        for it in &arrival.chats {
            let place = self.list.rows.iter().position(|&i| self.list.chats[i].key == it.key);
            match place.filter(|&place| (place as f32) * ROW < self.list.height) {
                Some(place) => {
                    let t = frame.part(row::delay(place), 0.6);
                    let to = (INSET, frame.top + place as f32 * ROW + 10.);
                    flying.extend((t < 1.).then(|| portrait(it, t, to, PICTURE)));
                },
                None => flying.push(portrait(it, 0., (0., 0.), 0.).opacity(1. - frame.part(0., 0.3))),
            }
        }
        flying
    }

    fn is_flying(&self, key: &[u8]) -> bool {
        self.arrival.as_ref().is_some_and(|arrival| arrival.chats.iter().any(|it| it.key == key))
    }

    /// The title turns into the next one.
    fn title(&self, theme: Theme) -> impl IntoElement + use<> {
        let turn = self.turn.get().clamp(0., 1.);
        let line = |text: &'static str, shown: f32, up: f32| {
            div()
                .absolute()
                .w_full()
                .truncate()
                .top(px(up))
                .opacity(shown)
                .text_color(if is_place(text) { theme.text } else { theme.muted })
                .child(text)
        };
        div()
            .id("title")
            .role(Role::Heading)
            .aria_label(self.title.0)
            .relative()
            .flex_1()
            .min_w_0()
            .h(px(22.))
            .text_size(px(16.))
            .line_height(px(22.))
            .font_weight(FontWeight::SEMIBOLD)
            .child(line(self.title.0, turn, (1. - turn) * 8.))
            .when(turn < 1., |title| title.child(line(self.title.1, 1. - turn, turn * -8.)))
    }

    fn header(&self, frame: &Frame, update: Option<Stateful<Div>>, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = 1. - (frame.shut * 1.6).min(1.);
        let apart = self.apart.get().clamp(0., 1.);
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(HEADER))
            .pl(px(if has_buttons(window) { STRIP } else { INSET }))
            .pr(px(20. + OWN_PICTURE * (1. - apart)))
            .flex()
            .items_center()
            .gap(px(8.))
            .opacity(shown)
            .children((shown > 0. && apart > 0.).then(|| self.back_button(apart, frame.theme, cx)))
            // Left out once invisible: a screen reader would still read it.
            .when(shown > 0., |header| header.child(div().flex_1().min_w_0().opacity(frame.part(0.45, 0.25)).child(self.title(frame.theme))))
            .children(update.filter(|_| shown > 0.))
    }

    fn search(&self, frame: &Frame, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = frame.theme;
        let handle = self.field.focus_handle(cx);
        let (page, accent, shut) = (theme.page, theme.accent, frame.shut);
        let page = if theme.card == page { theme.grouped_page } else { page };
        let focus = handle.is_focused(window) as u8 as f32;
        let field = div()
            .relative()
            .flex_1()
            .min_w_0()
            .opacity(1. - shut)
            .text_color(theme.text)
            .child(self.field.clone());
        div()
            .id("search")
            .role(Role::Search)
            .absolute()
            .top(px(54. + frame.lower))
            .left(px(12.))
            .right(px(12.))
            .h(px(36.))
            // Its middle is that of the pictures below.
            .pl(px(INSET + PICTURE / 2. - 12. - 9.))
            .pr(px(11. * (1. - shut)))
            .flex()
            .items_center()
            .gap(px(8.))
            .overflow_hidden()
            .cursor_text()
            .opacity(frame.part(0.45, 0.25))
            .child(surface(14., move |_, _| (page, mix(clear(accent), accent, focus * (1. - shut)))))
            .child(svg().path(icon::actions::outlined::SEARCH).size(px(18.)).flex_none().text_color(theme.muted))
            .when(shut < 1., |search| search.child(field))
            .on_click(cx.listener(|this, _, window, cx| this.search_all(window, cx)))
    }

    fn rows(&self, frame: &Frame, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = frame.theme;
        let fill = theme.card_high;
        let highlight = self.list.highlight().map(|y| {
            let back = surface(18., move |_, _| (fill, clear(fill)));
            div().absolute().top(px(y)).left(px(8.)).right(px(8.)).h(px(ROW)).opacity(self.open.get().clamp(0., 1.)).child(back)
        });
        let rows: Vec<_> = self.list.visible().into_iter().map(|row| self.row(row, frame, cx)).collect();
        let empty = match (self.list.is_empty(), self.list.rows.is_empty()) {
            (true, _) => Some(("No chats yet", "Add someone to start one.")),
            (_, true) if self.found.nothing && self.found.height() == 0. => Some(("Nothing found", "")),
            _ => None,
        };
        div()
            .id("chats")
            .role(Role::ListBox)
            .aria_label("Chats")
            .absolute()
            .top(px(frame.top))
            .left_0()
            .right_0()
            .bottom_0()
            .overflow_y_scroll()
            .track_scroll(&self.list.scroll)
            .child(div().relative().w_full().h(px(self.list.rows.len() as f32 * ROW + self.list.below)).children(highlight).children(rows).children(self.hits(frame, cx)))
            .children(empty.filter(|_| frame.shut < 0.5).map(|(title, text)| {
                let title = div().text_size(px(15.)).font_weight(FontWeight::MEDIUM).text_color(theme.text).child(title);
                let page = div().absolute().top(px(110.)).left_0().right_0().px(px(24.)).flex().flex_col().items_center();
                let add = self.list.is_empty().then(|| button("Add someone", true, &self.add[1], theme).mt(px(14.)));
                page.text_color(theme.muted).opacity(frame.part(0.45, 0.25)).child(title).child(text)
                    .children(add.map(|add| add.on_click(cx.listener(|this, _, window, cx| this.add_someone(window, cx)))))
            }))
    }

    /// The open chat, or what to do without one.
    fn pane(&self, frame: &Frame, (width, height): (f32, f32), window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = frame.theme;
        let whole = width - frame.side;
        let beside = group::fits(whole);
        let panel = self.group_panel(if beside { group::PANEL } else { whole }, theme, window, cx);
        // What the panel leaves of it.
        let taken = if beside { group::PANEL * self.group.shown.get().clamp(0., 1.) } else { 0. };
        let wide = whole - taken;
        let shown = self.opened.get().clamp(0., 1.);
        let pane = div().absolute().top_0().bottom_0().right_0().left(px(frame.side)).overflow_hidden().opacity(frame.part(0.4, 0.3));
        let state = (frame.shut > 0. && !is_place(self.title.0)).then(|| {
            div().relative().flex_none().text_color(theme.muted).child(self.title.0)
        });
        let open = self.open.get().clamp(0., 1.);
        let bar = div().absolute().size_full().bg(theme.card).border_b_1().border_color(theme.divider).opacity(open);
        // Another chat's name comes in anew. Closing takes the name along with the bar.
        let shown = if self.list.selected.is_some() { shown } else { open };
        let name = self.list.marked().filter(|_| open > 0.).map(|chat| {
            let picture = if chat.saved { saved_avatar(px(32.)) } else { avatar(&chat.name, &chat.key, px(32.)) };
            let name = div().relative().flex().items_center().gap(px(10.)).child(picture).child(div().flex_1().min_w_0().child(self.name(chat, theme)));
            let name = if self.group.is_there() && self.list.selected.as_ref() == Some(&chat.id) {
                let ring = ui::focus("about the group", window, cx);
                let (accent, edge) = (theme.accent, ring.clone());
                let around = surface(12., move |_, window| (clear(accent), mix(clear(accent), accent, ui::focused(&edge, window))));
                name.id("about the group")
                    .role(Role::Button)
                    .aria_label(if chat.is_group() { "About this group" } else { "About this person" })
                    .track_focus(&ring)
                    .cursor_pointer()
                    .child(around)
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_group(window, cx)))
                    .into_any_element()
            } else {
                name.into_any_element()
            };
            div().relative().top(px((1. - shown) * 6.)).opacity(shown).child(name)
        });
        let finding = self.chat.as_ref().map_or(0., |chat| chat.read(cx).covered());
        let gone = if self.chat.is_some() { 1. - shown } else { open };
        let bars = self.last.iter().map(|it| (it, gone)).chain(self.chat.iter().map(|it| (it, open)));
        let locked = self.list.marked().is_none_or(|chat| chat.locked && !self.private.allows(&chat.id));
        let bars: Vec<_> = bars.filter_map(|(it, shown)| {
            // Only one magnifier while a chat turns into the next.
            let magnifier = !locked && (self.chat.is_none() || self.chat.as_ref() == Some(it));
            let bar = (magnifier || it.read(cx).covered() > 0.).then(|| {
                it.update(cx, |chat, cx| chat.bar(wide, theme, window, cx).into_any_element())
            })?;
            Some(div().id(("find", it.entity_id())).absolute().top_0().left_0().size_full().opacity(shown).child(bar))
        }).collect();
        // Gone before the search or a selection has the whole bar.
        let more = self.list.current().filter(|_| finding < 0.5 && open > 0.).map(|chat| self.more_button(chat.id.clone(), open * (1. - finding * 2.), theme, cx));
        let header = div()
            .absolute()
            .top_0()
            .left_0()
            .right(px(taken))
            .h(px(HEADER))
            .pl(px(16.))
            .pr(px(86.))
            .flex()
            .items_center()
            .gap(px(10.))
            .child(bar.left_0().top_0())
            .child(div().flex_1().min_w_0().opacity((1. - finding * 2.).max(0.)).children(name.filter(|_| finding < 0.5)))
            .children(state.map(|state| state.opacity(frame.shut * (1. - finding))))
            .children(more)
            .children(bars);
        let hint = !self.list.is_empty() && open < 1.;
        let hint = hint.then(|| div().opacity(1. - open).child("Choose a chat"));
        let middle = div().size_full().flex().items_center().justify_center().text_color(theme.muted).children(hint);
        let wall = div().absolute().top_0().left_0().size_full().bg(theme.wallpaper).opacity(open);
        let heard = self.voice.get().clamp(0., 1.);
        let top = HEADER + heard * voice::STRIP;
        let strip = voice::strip(theme, cx).filter(|_| heard > 0.);
        let strip = strip.map(|strip| div().absolute().top(px(top - voice::STRIP)).left_0().right(px(taken)).h(px(voice::STRIP)).child(strip));
        let under = !self.popups.is_empty();
        let mut chat = |chat: &Entity<Conversation>, shown: f32| {
            chat.update(cx, |chat, _| (chat.size, chat.right, chat.under) = ((wide, height - top), taken, under));
            div().absolute().top(px(top)).left_0().right(px(taken)).bottom_0().opacity(shown).child(chat.clone())
        };
        let last = self.last.iter().map(|it| (it, gone));
        let chats: Vec<_> = last.chain(self.chat.iter().map(|it| (it, open))).map(|(it, shown)| chat(it, shown)).collect();
        pane.child(middle).child(wall).children(chats).children(strip).child(header).children(panel)
    }
}
