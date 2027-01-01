//! An open chat.

mod actions;
mod attach;
mod bubble;
mod card;
mod embed;
mod calendar;
mod composer;
mod dots;
mod draft;
mod editor;
mod emoji;
mod film;
mod find;
mod info;
mod long;
mod media;
mod message;
mod picks;
mod record;
mod pictures;
mod saving;
mod shared;
mod shelf;
mod stage;
mod sticker_card;
mod sticker_pack;
pub mod sticker_page;
mod stickers;
mod suggest;
mod swipe;
mod tiles;
mod transfer;
mod trim;
mod viewer;
pub mod voice;

use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::HashSet;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;
use std::time::Instant;

use async_channel::Receiver;
use async_channel::Sender;
use common::proto::client_rel::ACTIVITY_TYPING;
use gpui::AnyElement;
use gpui::Bounds;
use gpui::ClickEvent;
use gpui::ClipboardItem;
use gpui::Context;
use gpui::CursorStyle;
use gpui::DragMoveEvent;
use gpui::Entity;
use gpui::EntityId;
use gpui::EventEmitter;
use gpui::ExternalPaths;
use gpui::FocusHandle;
use gpui::Focusable as _;
use gpui::KeyDownEvent;
use gpui::MouseButton;
use gpui::MouseDownEvent;
use gpui::MouseMoveEvent;
use gpui::MouseUpEvent;
use gpui::Pixels;
use gpui::Point;
use gpui::Render;
use gpui::Rgba;
use gpui::Role;
use gpui::ScrollDelta;
use gpui::ScrollEvent;
use gpui::SharedString;
use gpui::Task;
use gpui::WeakEntity;
use gpui::Window as Frame;
use gpui::canvas;
use gpui::div;
use gpui::point;
use gpui::prelude::*;
use gpui::px;
use pz::api::media::send_voice;
use pz::api::stickers::StickerRecord;
use pz::api::stickers::send_sticker;
use pz::api::messaging;
use invite::invites::Invite;
use pz::api::portable::is_app_link;
use pz::chats::preview;
use ::media::voice::Note;
use ::media::voice::Recorder;
use session::Change;
use session::Left;
use session::Session;
use session::kept::DOUBLE_CLICK;
use session::kept::quick_reactions;
use session::outbox;
use session::outbox::Item;
use ui::FieldEvent;
use ui::Motion;
use ui::Popup;
use ui::TextField;
use ui::Theme;
use ui::avatar;
use ui::frame_time;
use ui::surface;
use unicode_segmentation::UnicodeSegmentation as _;

use crate::record::Take;
use crate::actions::About;
use crate::attach::Flight;
use crate::bubble::Look;
use crate::bubble::PICTURE;
use crate::calendar::Calendar;
use crate::find::Find;
pub use crate::composer::stay;
pub use crate::find::found;
use crate::media::Media;
use crate::media::State;
use crate::message::Ask;
pub use crate::media::file_name;
pub use crate::message::Id;
pub use crate::saving::choosing;
pub use crate::shared::Shared;
pub use crate::shared::Leaves;
pub use crate::shared::has_shared;
pub use crate::sticker_page::Said;
pub use crate::sticker_page::StickerPage;
pub use crate::saving::is_choosing;
use crate::message::Kind;
use crate::message::Loaded;
use crate::message::Message;
pub use crate::message::Sent;
use crate::message::Window;
use crate::message::day;
pub use crate::message::is_from_someone;
use crate::message::load;
use crate::message::now;
pub use crate::message::one_line;
pub use crate::message::preview;
pub use crate::message::said_by;
use crate::picks::Picks;
use crate::pictures::Pictures;
use crate::stage::From;
use crate::stage::LINE;
use crate::stage::Row;
use crate::stage::Stage;
use crate::swipe::Swipe;

/// Wider windows leave the sides empty, so that an answer stays near its question.
const COLUMN: f32 = 820.;
const SIDES: f32 = 14.;
/// Where a message goes that was jumped to.
const SHOWN: f32 = 90.;
const TYPING: Duration = Duration::from_secs(6);
/// How long a message stays lit.
const LIT: Duration = Duration::from_millis(1600);

gpui::actions!(conversation, [Save]);

pub enum Event {
    /// Escape, with nothing left to cancel.
    Leave,
    /// Shows this above everything.
    Open(Entity<Popup>),
    /// To a message request.
    Answer(Answer),
    /// These, said in short.
    Forward(Vec<Id>, SharedString),
    /// Who wrote a message, and their name.
    Person(Vec<u8>, SharedString),
    /// An invite or a contact link in a message.
    Link(String),
    /// To write to the person on a card.
    Meet(Invite),
    /// What is known about these, sent as one.
    Inspect(Vec<Id>),
    /// To send someone's contact here.
    Contact,
    /// The page with every pack, at this one.
    Stickers(Option<Id>),
}

#[derive(Clone, Copy, PartialEq)]
pub enum Answer {
    Accept,
    Delete,
    Block,
}

/// What a chat left behind gets back when it is opened again.
#[derive(Default)]
pub struct Kept {
    draft:  SharedString,
    about:  Option<About>,
    before: (SharedString, Option<About>),
    window: Window,
    place:  Option<(String, f32)>,
    items:  Vec<Item>,
    /// What couldn't be sent after it was left.
    unsent: Unsent,
    take:   Option<Take>,
    unheard: Unheard,
}

impl Kept {
    pub fn is_empty(&self) -> bool {
        self.draft.trim().is_empty() && self.items.is_empty() && self.take.is_none()
    }
}

/// Its text, what it is about, and what is attached.
type Draft = (SharedString, Option<About>, Vec<Item>);
type Unsent = Rc<RefCell<Vec<Draft>>>;
type Unheard = Rc<RefCell<Vec<(Option<About>, Arc<Mutex<Recorder>>)>>>;

enum Job {
    Show(Ask),
    /// From where it flies. An edit doesn't.
    Send(Draft, Option<From>, Option<preview::Look>),
    Sticker(StickerRecord, Option<About>, From),
    /// With what it was recorded by, to have it back.
    Voice(Note, Option<About>, From, Arc<Mutex<Recorder>>),
}

pub struct Conversation {
    pub chat:  Id,
    /// Its place on screen. Whoever shows it says so before every frame.
    pub size:  (f32, f32),
    /// What is open to the right of it takes this much.
    pub right: f32,
    window:    Window,
    stage:     Stage,
    jobs:      Sender<Job>,
    /// A page is on its way.
    paging:    bool,
    /// So is a message that was jumped to.
    jumping:   bool,
    loaded:    bool,
    unread:    u32,
    closed:    Option<&'static str>,
    request:   bool,
    name:      SharedString,
    /// The newest one that core was told was seen.
    seen:      String,
    typing:    HashMap<Id, Task<()>>,
    composer:  composer::Composer,
    focus:     FocusHandle,
    find:      Option<Find>,
    /// In which message, from where to where.
    selected:  Option<(String, usize, usize)>,
    selecting: bool,
    picks:     Picks,
    pictures:  Pictures,
    /// The play buttons that turn.
    voices:    HashMap<Id, Motion>,
    /// Where files went that were saved, and those on their way there.
    saved:     HashMap<Id, PathBuf>,
    saving:    HashSet<Id>,
    /// The photo that is open over the window, whose place here stays empty.
    /// The photo that is open, and in which viewer.
    viewing:   Option<(Id, EntityId)>,
    /// Asks again about a video that its sender still prepares.
    follow:    Option<Task<()>>,
    /// Counts the minutes an invite has left.
    ticking:   Option<Task<()>>,
    /// Where photos fly from that were just sent.
    flights:   Vec<Flight>,
    /// How often something was sent.
    turn:      usize,
    swipe:     Swipe,
    /// Files are held over it, and how far it shows that.
    dropping:  bool,
    drop:      Motion,
    /// The link that is pressed.
    pressed:   Option<String>,
    /// Lights up after it was jumped to, and when that was.
    lit:       Option<(String, Instant)>,
    /// The words that led here from the list of chats.
    pub sought: SharedString,
    /// The message whose menu is open, and how lit it is.
    menu:      Option<(String, WeakEntity<Popup>)>,
    held:      Motion,
    /// The reaction that was just given to a message, and when.
    burst:     Option<(String, SharedString, Instant)>,
    /// The button that goes to the newest message.
    down:      Motion,
    /// The day that floats above while scrolling, and when that was.
    day:       Motion,
    scrolled:  Option<Instant>,
    /// The pointer is on the day that floats, which stays for it.
    aimed:     bool,
    came:      Motion,
    column:    f32,
    clock:     f32,
    drawn:     Option<Instant>,
    /// The place to go back to once something is loaded.
    place:     Option<(String, f32)>,
    /// Another chat is open. This one only fades out.
    left:      bool,
    pub covered: bool,
    unsent:    Unsent,
    unheard:   Unheard,
    /// The pack of stickers that is being made, also while its dialog is closed.
    /// A dialog or a menu is over it.
    pub under: bool,
}

impl EventEmitter<Event> for Conversation {}

/// What is under the pointer.
enum Hit {
    Text { id: String, index: usize, link: Option<String> },
    Quote(String),
    /// One of what the message holds.
    Tile(usize),
    Bubble,
}

impl Conversation {
    pub fn new(chat: Id, kept: Option<Kept>, window: &mut Frame, cx: &mut Context<Self>) -> Self {
        let (jobs, todo) = async_channel::unbounded();
        let kept = kept.unwrap_or_default();
        let again = kept.place.is_some();
        jobs.try_send(Job::Show(if again { Ask::Again } else { Ask::Open(0) })).ok();
        cx.subscribe(&Session::get(cx).clone(), |this, _, change, cx| match change {
            Change::Data(tables) if tables.iter().any(|table| table != "partials" && table != "staging") => this.ask(Ask::Again),
            Change::Data(_) if this.waits() => this.ask(Ask::Again),
            Change::Data(_) => {},
            Change::Activity { chat, person, bits } if *chat == this.chat => this.activity(person, *bits, cx),
            Change::Activity { .. } | Change::Presence { .. } => {},
        })
        .detach();
        cx.observe_window_activation(window, Self::watched).detach();
        cx.observe_global_in::<Left>(window, Self::watched).detach();
        let voice = voice::Voice::get(cx);
        cx.observe(&voice, |_, _, cx| cx.notify()).detach();
        cx.on_release(|this, cx| this.pictures.clear(cx)).detach();
        let mut this = Self {
            chat,
            size: (0., 0.),
            right: 0.,
            window: kept.window,
            stage: Stage::default(),
            jobs,
            paging: false,
            jumping: false,
            loaded: false,
            unread: 0,
            closed: None,
            request: false,
            name: SharedString::default(),
            seen: String::new(),
            typing: HashMap::new(),
            composer: composer::Composer::new(kept.draft, kept.about, kept.before, window, cx),
            focus: cx.focus_handle(),
            find: None,
            selected: None,
            selecting: false,
            picks: Picks::new(),
            pictures: Pictures::default(),
            voices: HashMap::new(),
            saved: HashMap::new(),
            saving: HashSet::new(),
            viewing: None,
            follow: None,
            ticking: None,
            flights: vec![],
            turn: 0,
            swipe: Swipe::default(),
            dropping: false,
            drop: Motion::bouncy(0., 0.3),
            pressed: None,
            lit: None,
            sought: Default::default(),
            menu: None,
            held: Motion::smooth(0., 0.3),
            burst: None,
            down: Motion::snappy(0., 0.3),
            day: Motion::smooth(0., 0.4),
            scrolled: None,
            aimed: false,
            came: Motion::smooth(0., 0.35),
            column: 0.,
            clock: 0.,
            drawn: None,
            place: kept.place,
            left: false,
            covered: false,
            unsent: kept.unsent,
            unheard: kept.unheard,
            under: false,
        };
        this.work(todo, cx);
        this.put_items(kept.items, cx);
        this.composer.take = kept.take;
        this
    }

    /// What to give `new` when this chat is opened again.
    pub fn keep(&mut self, cx: &mut Context<Self>) -> Kept {
        self.stop_typing(cx);
        self.left = true;
        self.selecting = false;
        self.picks.let_go();
        self.window.fresh = None;
        let place = self.place.take().or_else(|| self.stage.place_now());
        let (about, before) = (self.composer.about.clone(), self.composer.before.clone());
        Kept { draft: self.composer.field.read(cx).text().clone(), about, before, window: self.window.clone(), place, items: self.composer.items(), unsent: self.unsent.clone(), take: self.composer.take.as_mut().and_then(Take::rest), unheard: self.unheard.clone() }
    }

    /// The keyboard goes to the text field.
    pub fn focus(&self, window: &mut Frame, cx: &mut Context<Self>) {
        match self.closed {
            _ if self.records() => self.focus.focus(window, cx),
            Some(_) => self.focus.focus(window, cx),
            None => self.composer.field.focus_handle(cx).focus(window, cx),
        }
    }

    /// Where what is typed goes, wherever the keyboard is.
    pub fn field(&self) -> Option<&Entity<TextField>> {
        (self.closed.is_none() && !self.records()).then_some(&self.composer.field)
    }

    /// Whether the keyboard is somewhere in here.
    pub fn is_focused(&self, window: &Frame, cx: &Context<Self>) -> bool {
        let mut fields = [&self.composer.field].into_iter().chain(self.find.as_ref().map(|find| &find.field));
        let answers = self.composer.answers.iter().any(|answer| answer.is_focused(window));
        answers || self.focus.is_focused(window) || fields.any(|field| field.focus_handle(cx).is_focused(window))
    }

    /// Whether something in the messages here is still on its way.
    fn waits(&self) -> bool {
        self.stage.rows.iter().any(|row| row.message.media.iter().any(|it| it.state != State::Here))
    }

    fn ask(&self, ask: Ask) {
        self.jobs.try_send(Job::Show(ask)).ok();
    }

    /// Reads and sends one after the other, so that a message is always sent before it is read.
    /// What was sent goes out even when the chat was left right after.
    fn work(&self, todo: Receiver<Job>, cx: &mut Context<Self>) {
        let (chat, unsent, unheard) = (self.chat.clone(), self.unsent.clone(), self.unheard.clone());
        cx.spawn(async move |this, cx| {
            let mut calm = Instant::now();
            while let Ok(mut job) = todo.recv().await {
                // While core keeps changing things this mostly rests.
                while let Job::Show(Ask::Again | Ask::Open(_)) = job {
                    match todo.try_recv() {
                        Ok(Job::Show(Ask::Again)) => {},
                        Ok(next) => job = next,
                        Err(_) if Instant::now() < calm => cx.background_executor().timer(Duration::from_millis(8)).await,
                        Err(_) => break,
                    }
                }
                let start = Instant::now();
                let (mut ask, sent) = match job {
                    Job::Show(ask) => (ask, None),
                    Job::Voice(note, to, from, recorder) => {
                        let (chat, reply) = (chat.clone(), to.as_ref().map(|to| to.dispatch.clone()));
                        let sent = cx.background_spawn(async move { send_voice(chat, note.data, "audio/ogg".into(), note.ms, note.waveform, reply) }).await;
                        if sent.is_err() {
                            unheard.borrow_mut().push((to, recorder));
                            this.update(cx, |this, cx| {
                                this.composer.fail(None);
                                cx.notify();
                            })
                            .ok();
                        }
                        (Ask::Again, sent.ok().map(|()| from))
                    },
                    Job::Sticker(sticker, to, from) => {
                        let (chat, reply) = (chat.clone(), to.as_ref().map(|to| to.dispatch.clone()));
                        let sent = cx.background_spawn(async move { send_sticker(chat, sticker, reply) }).await;
                        if sent.is_err() {
                            this.update(cx, |this, _| {
                                if this.composer.about.is_none() {
                                    this.set_about(to);
                                }
                                this.composer.fail(None);
                            })
                            .ok();
                        }
                        (Ask::Again, sent.ok().map(|()| from))
                    },
                    Job::Send((text, about, items), from, look) => {
                        let (chat, words) = (chat.clone(), text.trim().to_string());
                        let to = about.as_ref().map(|about| about.dispatch.clone());
                        let all = items.len();
                        let sent = cx.background_spawn(async move {
                            match (from.is_some(), to) {
                                (_, to) if all > 0 => outbox::send(&chat, items, &words, to),
                                (false, Some(id)) => messaging::edit_message(chat, id, words).map_err(|_| vec![]),
                                (_, to) => {
                                    let long = words.chars().count() > long::LIMIT;
                                    let parts = if long { long::split(&words).ok_or_else(Vec::new)? } else { vec![&*words] };
                                    let parts = parts.into_iter().map(str::to_owned).collect();
                                    messaging::send_parts(chat, parts, to, look).map_err(|_| vec![])
                                },
                            }
                        });
                        let sent = sent.await;
                        if let Err(rest) = sent.clone() {
                            // The first ones took the text with them.
                            let mut back = Some(if rest.len() == all { (text, about, rest) } else { (SharedString::default(), None, rest) });
                            this.update(cx, |this, cx| {
                                if let Some(back) = back.take_if(|_| !this.left) {
                                    this.give_back(back, cx);
                                }
                            })
                            .ok();
                            unsent.borrow_mut().extend(back);
                        }
                        (Ask::Again, sent.ok().and(from))
                    },
                };
                // From before it was opened, and it would come back after a crash. Who left stored what is there now.
                if sent.is_some() && this.read_with(cx, |this, _| !this.left).unwrap_or(false)
                    && let Ok(id) = <[u8; 16]>::try_from(&*chat)
                {
                    cx.background_spawn(async move { pz::chats::draft::set(&id, None).ok() }).await;
                }
                let state = this.read_with(cx, |this, _| {
                    let mut window = this.window.clone();
                    window.back = this.place.is_some() || !this.stage.at_end();
                    (window, this.typing.keys().min().cloned())
                });
                let Ok((window, typing)) = state else { continue };
                if sent.is_some() && !window.at_end() {
                    ask = Ask::End;
                }
                let loaded = cx.background_spawn({
                    let (chat, ask) = (chat.clone(), ask.clone());
                    async move { load(&chat, window, ask, typing) }
                });
                let loaded = loaded.await;
                this.update(cx, |this, cx| this.show(ask, loaded, sent, cx)).ok();
                calm = Instant::now() + (start.elapsed() * 3).max(Duration::from_millis(30));
            }
        })
        .detach();
    }

    fn show(&mut self, ask: Ask, loaded: Loaded, from: Option<From>, cx: &mut Context<Self>) {
        let Loaded { messages, mut window, unread, mut name, mut closed, mut request } = loaded;
        // It was declined, and this only fades out.
        if self.request && name.is_empty() {
            (name, closed, request) = (self.name.clone(), self.closed, true);
        }
        let first = !std::mem::replace(&mut self.loaded, true);
        if !first {
            // It may be gone since this was asked for.
            window.fresh = self.window.fresh.take();
        }
        // What arrives while nobody looks starts below the line too.
        let newest = self.stage.rows.iter().rev().find(|row| row.message.kind != Kind::Typing).map(|row| &row.message.id);
        if let (Some(newest), false, true, None) = (newest, self.composer.active, self.window.at_end(), &window.fresh) {
            let new = |message: &&Message| message.id > *newest && !message.ours && !matches!(message.kind, Kind::Event | Kind::Typing);
            window.fresh = messages.iter().find(new).map(|message| message.id.clone());
        }
        if from.is_some() {
            window.fresh = None;
        }
        if let Some(about) = &self.composer.about
            && (window.start || messages.first().is_some_and(|first| first.id <= about.id))
            && (window.at_end() || messages.last().is_some_and(|last| last.id >= about.id))
            && !messages.iter().any(|message| message.id == about.id)
        {
            self.drop_about(cx);
        }
        // From before this chat was left, or from right after it was opened again.
        if !self.left {
            for draft in self.unsent.take().into_iter().rev() {
                match draft {
                    // Nothing went wrong with these.
                    (text, None, items) if text.is_empty() => self.put_items(items, cx),
                    draft => self.give_back(draft, cx),
                }
            }
        }
        let grows = |it: &Media| it.file.is_none() && it.local.is_none() && matches!(it.state, State::Coming(_));
        // Nothing says when one of these stops. What comes of it changes the database.
        self.follow = messages.iter().flat_map(|message| &message.media).any(grows).then(|| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                this.update(cx, |this, _| this.ask(Ask::Again)).ok();
            })
        });
        let height = self.height();
        let moved = ask == Ask::Again && !first;
        self.stage.set(messages, window.fresh.as_deref(), moved, from);
        if let Some(from) = from {
            self.land(from.turn);
        }
        match &ask {
            Ask::Open(_) => {
                if let Some(fresh) = &window.fresh {
                    self.stage.show(fresh, SHOWN, None);
                }
            },
            // Of several pictures sent together only the first one has a row.
            Ask::To(id) => {
                self.jumping = false;
                let row = self.stage.rows.iter().rev().find(|row| row.message.id <= *id);
                if let Some(id) = row.map(|row| row.message.id.clone()) {
                    self.jump(id, cx);
                }
            },
            Ask::End => self.stage.glide_to_end(height),
            Ask::Again if from.is_some() => self.stage.glide_to_end(height),
            _ => {},
        }
        if let Some((id, hang)) = self.place.take() {
            self.stage.resume(&id, hang);
        }
        self.window = window;
        self.renew_picks();
        self.unread = unread;
        self.closed = closed;
        self.request = request;
        if first {
            self.composer.asks.jump(request as u8 as f32);
            self.composer.tall = None;
        }
        self.name = name;
        self.paging &= !matches!(ask, Ask::Older | Ask::Newer);
        cx.notify();
    }

    fn activity(&mut self, person: &[u8], bits: u16, cx: &mut Context<Self>) {
        let was = self.typing.keys().min().cloned();
        if bits & ACTIVITY_TYPING == 0 {
            self.typing.remove(person);
        } else {
            let over = person.to_vec();
            let task = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(TYPING).await;
                this.update(cx, |this, cx| this.activity(&over, 0, cx)).ok();
            });
            self.typing.insert(person.to_vec(), task);
        }
        if was.as_ref() != self.typing.keys().min() {
            self.ask(Ask::Again);
        }
    }

    /// Where the messages end and the text field begins.
    fn height(&self) -> f32 {
        (self.size.1 - self.composer.space()).max(1.)
    }

    /// The left of the messages, from the left of the screen this fills.
    fn left(&self) -> f32 {
        (self.size.0 - self.column) / 2.
    }

    pub fn jump(&mut self, id: String, cx: &mut Context<Self>) {
        self.place = None;
        match self.stage.rows.iter().any(|row| row.message.id == id) {
            true => {
                let fly = (self.came.get() > 0.).then(|| self.height());
                self.stage.show(&id, SHOWN, fly);
                self.stage.word = self.word(&id);
                self.sought = Default::default();
                self.lit = Some((id, cx.background_executor().now()));
            },
            false => {
                self.jumping = true;
                self.ask(Ask::To(id));
            },
        }
        cx.notify();
    }

    fn go_down(&mut self, cx: &mut Context<Self>) {
        match self.window.at_end() {
            true => self.stage.glide_to_end(self.height()),
            false => self.ask(Ask::End),
        }
        cx.notify();
    }

    fn wheel(&mut self, event: &ScrollEvent, window: &mut Frame, cx: &mut Context<Self>) {
        if self.swipe(event, window, cx) {
            return;
        }
        match event.delta {
            ScrollDelta::Pixels(by) => self.stage.scroll(by.y.into()),
            ScrollDelta::Lines(by) => self.stage.glide(by.y * 48.),
        }
        (self.scrolled, self.aimed) = (Some(cx.background_executor().now()), false);
        cx.notify();
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Frame, cx: &mut Context<Self>) {
        let page = self.height() * 0.85;
        match event.keystroke.key.as_str() {
            "pageup" => self.stage.glide(page),
            "pagedown" => self.stage.glide(-page),
            "end" => self.go_down(cx),
            "escape" => self.cancel(cx),
            "enter" if self.records() => self.send(window, cx),
            "space" if self.records() => self.record(window, cx),
            "up" if self.picks.on() => self.stage.glide(48.),
            "down" if self.picks.on() => self.stage.glide(-48.),
            "enter" if self.picks.on() => {},
            "backspace" | "delete" if self.picks.on() && self.focus.is_focused(window) => self.delete_picks(window, cx),
            "up" if !event.keystroke.modifiers.modified() && self.composer.field.focus_handle(cx).is_focused(window) => {
                if self.composer.field.read(cx).text().is_empty() {
                    self.edit_last(window, cx);
                }
            },
            way @ ("up" | "down")
                if event.keystroke.modifiers == gpui::Modifiers::shift() && self.composer.field.focus_handle(cx).is_focused(window) =>
            {
                self.step_reply(way == "up", window, cx);
            },
            _ => return,
        }
        (self.scrolled, self.aimed) = (Some(cx.background_executor().now()), false);
        cx.stop_propagation();
        cx.notify();
    }

    /// The top left of the messages, in the window.
    fn origin(&self, window: &Frame) -> Point<Pixels> {
        let view = window.viewport_size();
        point(view.width - px(self.right + self.size.0 - self.left()), view.height - px(self.size.1))
    }

    fn local(&self, at: Point<Pixels>, window: &Frame) -> Point<Pixels> {
        at - self.origin(window)
    }

    /// The message at this height, and its bubble. `None` over the text field too, which covers the
    /// messages below it.
    fn row_at(&self, at: Point<Pixels>, window: &Frame) -> Option<(&Row, Bounds<Pixels>)> {
        let at = self.local(at, window);
        if self.left || at.y > px(self.height() + composer::ABOVE) {
            return None;
        }
        self.stage.placed.iter().find_map(|(i, y)| {
            let row = self.stage.rows.get(*i).filter(|row| !row.leaving)?;
            Some((row, row.bounds(*y))).filter(|(_, bounds)| at.y >= bounds.top() && at.y <= bounds.bottom())
        })
    }

    fn hit(&self, at: Point<Pixels>, window: &Frame) -> Option<Hit> {
        let (row, bounds) = self.row_at(at, window)?;
        let at = self.local(at, window);
        if !bounds.contains(&at) {
            return None;
        }
        let (laid, at) = (row.laid.as_ref()?, at - bounds.origin);
        if let Some(id) = row.message.quote.as_ref().filter(|_| laid.quote().is_some_and(|it| it.contains(&at))) {
            return Some(id.id.clone().map_or(Hit::Bubble, Hit::Quote));
        }
        if matches!(row.message.kind, Kind::Event | Kind::Typing) || row.message.alone {
            return Some(Hit::Bubble);
        }
        if let Some(i) = laid.tiles.iter().position(|tile| tile.bounds.contains(&at)) {
            return Some(Hit::Tile(i));
        }
        let under = laid.text.under(at - laid.at);
        let link = under.and_then(|index| row.message.links.iter().find(|(range, _)| range.contains(&index)));
        let link = link.map(|(_, link)| link.clone());
        Some(Hit::Text { id: row.message.id.clone(), index: laid.text.index_at(at - laid.at), link })
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Frame, cx: &mut Context<Self>) {
        if self.left {
            return;
        }
        self.composer.field.update(cx, |field, cx| field.deselect(cx));
        (self.selected, self.pressed) = (None, None);
        cx.notify();
        if self.press_pick(event, window, cx) {
            return;
        }
        self.focus(window, cx);
        window.prevent_default();
        match self.hit(event.position, window) {
            Some(Hit::Quote(id)) => {
                self.picks.let_go();
                self.jump(id, cx);
            },
            Some(Hit::Text { id, index, link }) => {
                let text = self.text(&id);
                let word = text.split_word_bound_indices().find(|(start, word)| (*start..start + word.len()).contains(&index));
                self.selected = Some(match (event.click_count, word) {
                    (2, Some((start, word))) => (id, start, start + word.len()),
                    (3.., _) => (id, 0, text.len()),
                    _ => (id, index, index),
                });
                self.selecting = event.click_count == 1;
                self.pressed = link.filter(|_| self.selecting);
            },
            Some(Hit::Tile(_)) => {},
            // Beside its text a message is answered, or reacted to.
            _ if event.click_count == 2 && self.closed.is_none() => {
                let message = self.message_at(event.position, window).filter(|it| it.kind != Kind::Call).cloned();
                match (message, DOUBLE_CLICK.get()) {
                    (Some(message), 1) => self.begin(self.about(false, &message), window, cx),
                    (Some(message), 2) => {
                        let [first, ..] = quick_reactions();
                        self.react(&message, first.into(), cx);
                    },
                    _ => {},
                }
            },
            _ => {},
        }
    }

    /// A link opens when it is let go of where it was pressed, with nothing selected on the way.
    fn mouse_up(&mut self, event: &MouseUpEvent, window: &mut Frame, cx: &mut Context<Self>) {
        self.let_go();
        let still = self.selected.as_ref().is_some_and(|(_, from, to)| from == to);
        if let (Some(pressed), Some(Hit::Text { link: Some(link), .. }), true) = (self.pressed.take(), self.hit(event.position, window), still)
            && pressed == link
        {
            if is_app_link(&link) { cx.emit(Event::Link(link)) } else { cx.open_url(&link) }
        }
    }

    fn let_go(&mut self) {
        self.selecting = false;
        self.picks.let_go();
        if self.picks.on() {
            self.selected = None;
        }
    }

    fn drag(&mut self, event: &MouseMoveEvent, window: &mut Frame, cx: &mut Context<Self>) {
        if !event.dragging() {
            self.let_go();
        }
        if self.drag_pick(event.position, window, cx) {
            return;
        }
        let at = self.local(event.position, window);
        let Some((id, _, head)) = self.selected.as_mut().filter(|_| self.selecting) else { return };
        let row = self.stage.placed.iter().find_map(|(i, y)| Some((self.stage.rows.get(*i)?, *y)).filter(|(row, _)| row.message.id == *id));
        if let Some((row, y)) = row
            && let Some(laid) = &row.laid
        {
            *head = laid.text.index_at(at - row.bounds(y).origin - laid.at);
            cx.notify();
        }
    }

    fn text(&self, id: &str) -> SharedString {
        self.stage.rows.iter().find(|row| row.message.id == id).map(|row| row.message.text.clone()).unwrap_or_default()
    }

    /// The selected part of a message.
    fn part(&self, id: &str) -> Range<usize> {
        let part = self.selected.as_ref().filter(|(of, ..)| of == id && !self.picks.on()).map(|(_, a, b)| *a.min(b)..*a.max(b));
        // The message may have been edited since.
        part.filter(|part| self.text(id).get(part.clone()).is_some()).unwrap_or_default()
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        if self.picks.on() {
            return self.copy_picks(cx);
        }
        let Some((id, ..)) = &self.selected else { return };
        let part = self.part(id);
        if !part.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.text(id)[part].to_string()));
        }
    }

    fn watched(&mut self, window: &mut Frame, cx: &mut Context<Self>) {
        // Nothing is drawn while the screen is off.
        self.composer.active = window.is_window_active() && !Left::is(cx);
        if !self.composer.active {
            self.window.fresh = None;
            self.stop_typing(cx);
        }
        self.ask(Ask::Again);
        cx.notify();
    }

    /// Asks for more messages near the ends, and tells core what was seen.
    fn follow(&mut self, window: &Frame, cx: &mut Context<Self>) {
        if !self.paging && self.loaded {
            let ask = match () {
                _ if !self.stage.down && self.stage.near_start() && !self.window.start => Some(Ask::Older),
                _ if self.stage.down && self.stage.near_end() && !self.window.at_end() => Some(Ask::Newer),
                _ => None,
            };
            if let Some(ask) = ask {
                self.paging = true;
                self.ask(ask);
            }
        }
        if !window.is_window_active() || Left::is(cx) || self.left || self.covered {
            return;
        }
        // Core goes by when they arrived, and one that took long isn't the lowest. At the end all are seen.
        let all = self.window.at_end() && self.stage.at_end() && self.unread > 0;
        if let Some(seen) = self.stage.lowest_seen().filter(|it| it.id > self.seen || all) {
            self.seen.clone_from(&seen.id);
            self.unread = if all { 0 } else { self.unread };
            let (chat, upto) = (self.chat.clone(), seen.dispatch.clone());
            cx.background_spawn(async move {
                if all { messaging::mark_conversation_read(chat) } else { messaging::mark_read(chat, upto) }
            })
            .detach();
        }
    }

    /// Moves everything on to this frame.
    fn step(&mut self, window: &mut Frame, cx: &mut Context<Self>) {
        let dt = frame_time(self.drawn, cx);
        let column = (self.size.0 - 2. * SIDES).clamp(1., COLUMN);
        self.column = column;
        let mut moving = self.composer.step(column, self.closed.is_some(), self.request, dt, window, cx);
        let finding = self.covered();
        moving |= self.pull(dt, window, cx) | self.picks.step(dt);
        moving |= self.stage.place((column, self.height()), self.composer.space(), dt, window);
        self.tick(cx);
        moving |= self.see(dt, window, cx) | self.turn_voices(dt, cx);
        moving |= self.loaded && self.came.step(1., dt);
        moving |= self.drop.step((self.dropping && cx.has_active_drag()) as u8 as f32, dt);
        let far = self.loaded && !(self.stage.at_end() && self.window.at_end());
        let far = far && (self.stage.hang > 60. || !self.stage.at_last() || !self.window.at_end());
        moving |= self.down.step(far as u8 as f32, dt);
        let now = cx.background_executor().now();
        self.lit.take_if(|(_, at)| now - *at > LIT);
        self.burst.take_if(|(_, _, at)| now - *at > actions::BURST);
        moving |= self.swipe.step(dt);
        moving |= self.lit.is_some() | self.burst.is_some();
        self.find.take_if(|find| !find.step(&mut moving, dt));
        // The header was drawn before this.
        moving |= finding != self.covered();
        let held = self.menu.as_ref().is_some_and(|(_, menu)| menu.upgrade().is_some());
        moving |= self.held.step(held as u8 as f32, dt);
        let scrolling = self.scrolled.is_some_and(|at| now - at < Duration::from_millis(1200));
        moving |= scrolling | self.day.step((scrolling || self.aimed) as u8 as f32, dt);
        // The dots hop while they are in view.
        let dots = self.stage.placed.last().and_then(|(i, _)| self.stage.rows.get(*i)).is_some_and(|row| row.message.kind == Kind::Typing);
        moving |= dots && self.composer.active && !cx.reduce_motion();
        self.clock += if dt.is_finite() { dt } else { 0. };
        self.drawn = moving.then_some(now);
        if moving {
            window.request_animation_frame();
        }
        self.follow(window, cx);
    }

    fn row(&self, i: usize, y: f32, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let row = &self.stage.rows[i];
        let (Some(laid), message) = (&row.laid, &row.message) else { return vec![] };
        let come = row.come.get().clamp(0., 1.);
        let mut bounds = row.bounds(y);
        let room = if message.ours || message.kind == Kind::Event { 0. } else { self.picks.shown() * picks::ROOM };
        bounds.origin.x += px(room + self.swiped(&message.id));
        let lit = self.lit.as_ref().filter(|(id, _)| *id == message.id).zip(self.drawn);
        let lit = lit.map_or(0., |((_, at), now)| {
            let (age, whole) = ((now - *at).as_secs_f32(), LIT.as_secs_f32());
            (age / 0.15).min((whole - age) * 2. / whole).clamp(0., 1.)
        });
        let held = self.menu.as_ref().filter(|(id, _)| *id == message.id).map_or(0., |_| self.held.get());
        let gone = if row.leaving && matches!(message.kind, Kind::Text | Kind::Media | Kind::File | Kind::Call) { 1. - come } else { 0. };
        if gone > 0. {
            bounds.size = gpui::size(px(laid.size.0), px(laid.size.1));
        }
        let (query, mark) = self.mark(message);
        let look = Look {
            query,
            mark,
            laid: laid.clone(),
            text: row.was.as_ref().unwrap_or(laid).clone(),
            near: [0, 1].map(|i: usize| row.near[i].get()),
            ticks: [0, 1, 2].map(|i: usize| row.ticks[i].get()),
            sent: message.sent,
            selected: self.part(&message.id),
            lit: lit.max(held * 0.6),
            gone,
            field: if row.from.is_some_and(|from| from.field) { 1. - come } else { 0. },
            clock: self.clock,
        };
        let (back, time) = (look.clone(), look.clone());
        // One that flies takes over what is already there, so only its words may come in.
        let (all, inside) = match row.from {
            Some(from) if !row.leaving => (1., if from.field { 1. } else { come }),
            _ if gone > 0. => (1., come * 3. - 2.),
            _ => (come, 1.),
        };
        // The time would lie over the words until the bubble has its size.
        let off = (bounds.size.width - px(laid.size.0)).abs() + (bounds.size.height - px(laid.size.1)).abs();
        let settled = (1. - f32::from(off) / 24.).clamp(0., 1.);
        let mut said = vec![];
        said.extend(message.from.as_ref().map(|from| from.name.to_string()));
        said.extend(message.origin.as_ref().map(|origin| origin.to_string()));
        said.extend([message.said().to_string(), message.time.to_string()]);
        let bubble = div()
            .id(SharedString::from(message.id.clone()))
            .role(Role::ListItem)
            .aria_label(said.join(", "))
            .when(self.picks.on(), |bubble| bubble.aria_selected(self.picks.mark(&message.id) > 0.5))
            .absolute()
            .left(bounds.left())
            .top(bounds.top())
            .w(bounds.size.width)
            .h(bounds.size.height)
            .opacity(all)
            .child(canvas(|_, _, _| (), move |bounds, _, window, _| back.paint_box(bounds, window)).absolute().size_full())
            .child(
                div().absolute().size_full().opacity(inside.max(0.)).child(
                    canvas(|_, _, _| (), move |bounds, _, window, cx| look.paint(bounds, window, cx)).size_full(),
                ),
            )
            .children(self.tiles(row, cx))
            .children(self.card(row, cx))
            .children(self.embed(row, settled, cx))
            .child(
                div().absolute().size_full().opacity(inside.max(0.) * settled).child(
                    canvas(|_, _, _| (), move |bounds, _, window, cx| time.paint_time(bounds, window, cx)).size_full(),
                ),
            );
        let fold = laid.fold_at.filter(|_| !self.picks.on() && !row.leaving).map(|top| {
            let id = message.id.clone();
            let label = if row.expanded { "Show less" } else { "Read more" };
            let color = if message.ours { laid.theme.on_bubble_out } else { laid.theme.accent };
            div()
                .id(("read more", i))
                .role(Role::Button)
                .aria_label(label)
                .absolute()
                .left(px(bubble::PAD.0))
                .top(px(top))
                .h(px(24.))
                .text_size(px(13.))
                .line_height(px(24.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(color)
                .opacity(settled)
                .cursor_pointer()
                .child(label)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.stage.toggle_text(&id, y);
                    cx.notify();
                }))
        });
        let bubble = bubble.children(fold).children(self.chips(row, cx));
        let mut parts = self.pick_box(row, bounds, come);
        parts.extend(self.swipe_mark(row, bounds));
        parts.push(bubble.into_any_element());
        if let Some(from) = message.from.as_ref().filter(|_| !row.joined.1) {
            let top = bounds.bottom() - px(PICTURE);
            let (key, name) = (from.key.clone(), from.name.clone());
            let picture = div()
                .id(("about", i))
                .role(Role::Button)
                .aria_label(format!("About {name}"))
                .absolute()
                .left(px(room))
                .top(top)
                .opacity(come)
                .child(avatar(&from.name, &from.key, px(PICTURE)))
                .when(!self.picks.on(), |it| {
                    it.cursor_pointer()
                        .on_mouse_down(MouseButton::Left, composer::stay)
                        .on_click(cx.listener(move |_, _, _, cx| cx.emit(Event::Person(key.clone(), name.clone()))))
                });
            parts.push(picture.into_any_element());
        }
        let mut top = y + 10.;
        if let Some(day) = &row.day {
            // The floating one takes over at the top.
            let hidden = if top < 8. { self.day.get().clamp(0., 1.) } else { 0. };
            parts.push(self.pill(("day", i), day.clone(), message.at, top, come * (1. - hidden), cx));
            top += LINE;
        }
        let line = row.line.get().clamp(0., 1.);
        if line > 0. {
            parts.push(self.fresh(top - (1. - line) * 12., come * line));
        }
        parts
    }

    /// The day of a message. A click picks another one.
    fn pill(&self, id: (&'static str, usize), text: SharedString, at: u64, top: f32, shown: f32, cx: &mut Context<Self>) -> AnyElement {
        let pill = div().id(id).role(Role::Button).aria_label(format!("{text}, go to a day"));
        let pill = pill
            .cursor_pointer()
            .hover(|style| style)
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                this.aimed = *over && id.0 == "floating day";
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Left, composer::stay)
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| this.open_calendar(at, event.position(), window, cx)));
        let pill = pill.relative().px(px(11.)).py(px(4.)).text_size(px(12.)).line_height(px(16.)).child(
            surface(12., |over, window| {
                let theme = Theme::of(window);
                (Rgba { a: if over { 1. } else { 0.92 }, ..theme.bubble_in }, Rgba { a: over as u8 as f32, ..theme.divider })
            }),
        );
        let pill = pill.child(div().relative().child(text));
        div().absolute().top(px(top)).left_0().right_0().flex().justify_center().opacity(shown).child(pill).into_any_element()
    }

    /// To the first message from `at`, in Unix seconds, on.
    fn go_to_day(&mut self, at: u64, cx: &mut Context<Self>) {
        let chat = self.chat.clone();
        let found = cx.background_spawn(async move { messaging::message_at_time(chat, at).ok().flatten() });
        cx.spawn(async move |this, cx| {
            if let Some(found) = found.await {
                this.update(cx, |this, cx| this.jump(found.id, cx)).ok();
            }
        })
        .detach();
    }

    fn open_calendar(&mut self, at: u64, place: Point<Pixels>, window: &mut Frame, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let calendar = cx.new(|cx| Calendar::new(at, now(), this, cx));
        let left = (place.x - px(calendar::WIDE / 2.)).min(window.viewport_size().width - px(calendar::WIDE));
        let place = point(left, place.y + px(14.));
        let popup = cx.new(|cx| Popup::view(Some(place), calendar, window, cx));
        cx.emit(Event::Open(popup));
    }

    /// The line above the first unread message.
    fn fresh(&self, top: f32, shown: f32) -> AnyElement {
        let line = || {
            canvas(|_, _, _| (), |bounds, _, window, _| {
                window.paint_quad(gpui::fill(bounds, Rgba { a: 0.35, ..Theme::of(window).accent }).corner_radii(px(0.75)));
            })
            .flex_1()
            .h(px(1.5))
        };
        let accent = self.stage.rows.iter().find_map(|row| row.laid.as_ref()).map_or(gpui::rgb(0), |laid| laid.theme.accent);
        div()
            .absolute()
            .top(px(top))
            .left_0()
            .right_0()
            .h(px(24.))
            .flex()
            .items_center()
            .gap(px(10.))
            .opacity(shown)
            .text_size(px(12.))
            .text_color(accent)
            .child(line())
            .child("New messages")
            .child(line())
            .into_any_element()
    }

    /// The day of what is at the top while it scrolls, pushed away by the next one.
    fn floating_day(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let shown = self.day.get().clamp(0., 1.);
        let (first, y) = *self.stage.placed.first().filter(|_| shown > 0.)?;
        let first = self.stage.rows.get(first)?;
        if first.day.is_some() && y + 10. >= 8. || first.message.kind == Kind::Typing {
            return None;
        }
        let labels = self.stage.placed.iter().filter(|(i, _)| self.stage.rows.get(*i).is_some_and(|row| row.day.is_some()));
        let next = labels.map(|(_, y)| y + 10.).find(|y| *y >= 8.).unwrap_or(f32::INFINITY);
        Some(self.pill(("floating day", 0), day(first.message.at), first.message.at, (next - 30.).min(8.), shown, cx))
    }
}

impl Render for Conversation {
    fn render(&mut self, window: &mut Frame, cx: &mut Context<Self>) -> impl IntoElement {
        self.composer.active = window.is_window_active() && !Left::is(cx);
        self.mind_take(cx);
        if (self.closed.is_some() || self.records()) && self.composer.field.focus_handle(cx).is_focused(window) {
            cx.defer_in(window, |this, window, cx| this.focus.focus(window, cx));
        }
        // Its button went with the request.
        if !self.request && self.composer.answers.iter().any(|answer| answer.is_focused(window)) {
            cx.defer_in(window, |this, window, cx| this.focus(window, cx));
        }
        self.step(window, cx);
        if self.closed.is_none() && !self.left && !self.picks.on() && self.focus.is_focused(window) {
            cx.defer_in(window, |this, window, cx| this.focus(window, cx));
        }
        let theme = Theme::of(window);
        let cursor = match self.hit(window.mouse_position(), window) {
            _ if self.picks.on() => CursorStyle::PointingHand,
            _ if self.selecting => CursorStyle::IBeam,
            Some(Hit::Text { link: Some(_), .. } | Hit::Quote(_) | Hit::Tile(_)) => CursorStyle::PointingHand,
            Some(Hit::Text { .. }) => CursorStyle::IBeam,
            _ => CursorStyle::Arrow,
        };
        // One that leaves the text field flies above it.
        let (flying, resting): (Vec<_>, Vec<_>) =
            self.stage.placed.iter().partition(|(i, _)| self.stage.rows[*i].from.is_some_and(|from| from.field));
        let [rows, flying] = [resting, flying].map(|rows| {
            let rows = rows.into_iter().flat_map(|(i, y)| self.row(i, y, cx));
            div().absolute().top_0().left(px(self.left())).w(px(self.column)).h_full().children(rows)
        });
        let this = cx.entity();
        let dragging = (self.selecting || self.picks.is_pressed()).then(|| {
            canvas(|_, _, _| (), move |_, _, window, _| {
                let up = this.clone();
                window.on_mouse_event(move |_: &MouseUpEvent, _, _, cx| up.update(cx, |this, _| this.let_go()));
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase.bubble() {
                        this.update(cx, |this, cx| this.drag(event, window, cx));
                    }
                });
            })
            .absolute()
        });
        let messages = div()
            .id("messages")
            .role(Role::List)
            .aria_label("Messages")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .cursor(cursor)
            .on_scroll(cx.listener(Self::wheel))
            .on_mouse_move(cx.listener(|_, _, _, cx| cx.notify()))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::open_menu))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .child(rows.opacity(self.came.get().clamp(0., 1.)).children(self.floating_day(cx)))
            .children(dragging)
            .children(self.swipe_end(cx));
        // What is typed while messages are picked is still written.
        let typed = self.field().filter(|_| self.picks.on()).cloned().map(|field| {
            let focus = self.focus.clone();
            canvas(|_, _, _| (), move |bounds, _, window, cx| {
                window.handle_input(&focus, gpui::ElementInputHandler::new(bounds, field), cx);
            })
            .absolute()
        });
        div()
            .size_full()
            .relative()
            .overflow_hidden()
            .text_size(px(bubble::font_size()))
            .line_height(px(bubble::row_height()))
            .text_color(theme.text)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_action(cx.listener(|this, _: &ui::Copy, _, cx| this.copy(cx)))
            .on_drag_move(cx.listener(|this, event: &DragMoveEvent<ExternalPaths>, _, cx| {
                this.dropping = this.closed.is_none() && !this.under && event.bounds.contains(&event.event.position);
                cx.notify();
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| this.attach_paths(paths.paths(), false, window, cx)))
            .child(messages)
            .child(self.write_bar(theme, cx))
            .child(flying)
            .children(self.drop_here(theme))
            .children(typed)
    }
}
