//! Everything that can be set, and how this Promtuz is connected and protected.

mod art;
mod developer;
mod devices;
mod except;
pub mod inspect;
pub mod kit;
pub mod logs;
mod look;
mod me;
pub mod news;
mod pages;
mod storage;

use std::time::Duration;
use std::time::Instant;

use gpui::App;
use gpui::Bounds;
use gpui::ClickEvent;
use gpui::Context;
use gpui::Div;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FocusHandle;
use gpui::Focusable as _;
use gpui::FontWeight;
use gpui::Global;
use gpui::KeyDownEvent;
use gpui::Pixels;
use gpui::Point;
use gpui::Render;
use gpui::Rgba;
use gpui::Role;
use gpui::ScrollHandle;
use gpui::SharedString;
use gpui::Stateful;
use gpui::Task;
use gpui::Window;
use gpui::div;
use gpui::prelude::*;
use gpui::px;
use platform::Permission;
use session::Change;
use session::Session;
use session::backup::Backups;
use session::settings::CoreError;
use session::settings::Facts;
use session::settings::Stored;
use ui::Choice;
use ui::FieldEvent;
use ui::Motion;
use ui::Popup;
use ui::TextField;
use ui::Theme;
use ui::avatar;
use ui::clear;
use ui::focused;
use ui::frame_time;
use ui::glide;
use ui::icon;
use ui::mix;
use ui::scrollbar;
use ui::surface;

use ui::focus;
use crate::kit::symbol;
pub use crate::look::start;

const SIDE: f32 = 280.;
/// Narrower windows show either the list or a page.
const NARROW: f32 = 640.;
/// The most a page is wide.
const COLUMN: f32 = 780.;
const TOP: f32 = 98.;
const OWN_ROW: f32 = 52.;
const ROW: f32 = 33.;
const GAP: f32 = 11.;
const OWN_PICTURE: f32 = 38.;
/// How often what core doesn't announce is read again: the relays and our devices.
const AGAIN: Duration = Duration::from_secs(5);
/// Between two reads, while core keeps changing things.
const REST: Duration = Duration::from_millis(400);

pub enum Event {
    /// The keyboard is free again, and what is behind comes back.
    Leave,
    /// Nothing of it is left on the screen.
    Gone,
    Open(Entity<Popup>),
    Phrase,
    Backup,
    /// Another photo of ours is to be picked.
    Photo,
    /// The code others write to us with.
    Code,
    ResetLocks,
    Shortcuts,
    /// The page with every pack.
    Stickers,
    /// The logs are to go to a chat.
    Logs,
}

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Profile,
    Devices,
    Recovery,
    Privacy,
    /// Who sees what of our profile.
    Visible,
    Blocked,
    Compared,
    Encryption,
    Notifications,
    Muted,
    Chats,
    Appearance,
    Storage,
    Connection,
    General,
    Advanced,
    Developer,
    Logs,
    /// What waits to be sent.
    Queue,
    Sync,
    Soon,
    About,
    Report,
}

use Page::*;

const GROUPS: [&[Page]; 4] = [&[Devices, Recovery], &[Privacy, Notifications, Chats, Appearance], &[Storage, Connection, General], &[Advanced, About]];

/// Decided on and not built: where its row is, under which title, and what it says. Building one deletes its line.
const SOON: &[(Page, &str, &str, &str)] = &[
    (Recovery, "", "Export a chat", "Text and photos, to read outside Promtuz."),
    (Recovery, "", "Delete my account", "Leaves every chat and erases it on all your devices."),
    (Privacy, "Who can reach you", "Who can add you to groups", ""),
    (Privacy, "What others see", "Exceptions for last seen", ""),
    (Privacy, "Locks", "App lock", "Ask who you are before Promtuz opens."),
    (Privacy, "Messages", "Disappearing messages", "How long new chats keep what you write."),
    (Notifications, "Tell me about", "Reactions to your messages", ""),
    (Notifications, "Tell me about", "Mentions in muted groups", ""),
    (Notifications, "Tell me about", "Unread messages, once a day", ""),
    (Chats, "Messages", "Turn voice messages into text", ""),
    (Chats, "Stickers and emoji", "Telegram packs by link", ""),
    (Chats, "Stickers and emoji", "Emoji skin tone", ""),
    (Chats, "Chat list", "Folders", ""),
    (Chats, "Chat list", "Archive", ""),
    (Chats, "", "Calls", "On Android today."),
    (Appearance, "More", "Your own themes", ""),
    (Appearance, "More", "Language", ""),
    (Connection, "More", "Your own servers", "Run your own relay and find people through it."),
    (Connection, "More", "Proxy", ""),
];

gpui::actions!(settings, [OpenAtLogin]);

/// What the system last said, since it takes far longer than a frame to say.
#[derive(Default)]
pub struct AtLogin {
    on:     Option<bool>,
    asking: bool,
}

impl Global for AtLogin {}

/// What the system lets this app do, which it may take a while to say.
#[derive(Default)]
pub struct Permits(Vec<Permission>);

impl Global for Permits {}

impl Permits {
    pub fn ask(cx: &mut App) {
        let answer = cx.background_spawn(async { platform::permissions() });
        cx.spawn(async move |cx| {
            let answer = answer.await;
            cx.update(|cx| {
                cx.set_global(Self(answer));
                cx.refresh_windows();
            })
        })
        .detach();
    }
}

impl AtLogin {
    pub fn get(cx: &App) -> Option<bool> {
        cx.try_global::<Self>()?.on
    }

    /// With `to`, turns it on or off first.
    pub fn ask(to: Option<bool>, cx: &mut App) {
        let this = cx.default_global::<Self>();
        if std::mem::replace(&mut this.asking, true) {
            return;
        }
        this.on = to.or(this.on);
        cx.refresh_windows();
        let answer = cx.background_spawn(async move {
            if let Some(on) = to {
                platform::open_at_login(on);
            }
            platform::opens_at_login()
        });
        cx.spawn(async move |cx| {
            let on = answer.await;
            cx.update(|cx| {
                cx.set_global(Self { on, asking: false });
                cx.refresh_windows();
            })
        })
        .detach();
    }
}

const FINDS: &[(&str, Page, &str)] = &[
    ("Name", Profile, "profile edit"),
    ("About you", Profile, "bio profile edit"),
    ("Photo", Profile, "picture avatar profile edit"),
    ("Your code", Profile, "qr code link invite address share"),
    ("Log out", Profile, "sign out leave delete account"),
    ("Devices", Devices, "phone computer linked main"),
    ("This computer's name", Devices, "device rename"),
    ("Link a device", Devices, "qr code scan pair"),
    ("Remove a device", Devices, "sign out unlink"),
    ("Remove all other devices", Devices, "sign out unlink"),
    ("Recovery phrase", Recovery, "words seed restore"),
    ("Backup", Recovery, "copy restore icloud"),
    ("Automatic backups", Recovery, "schedule background"),
    ("Who can write to you", Privacy, "message requests strangers everyone contacts"),
    ("Blocked people", Blocked, "unblock block someone"),
    ("Compared keys", Compared, "verify security code safety number contacts"),
    ("Save files to", Storage, "folder downloads ask where"),
    ("Your stickers", Chats, "packs import add signal whatsapp discord gif move rename name order sort"),
    ("Recently used packs first", Chats, "stickers order"),
    ("Clear recently used stickers", Chats, "forget recent"),
    ("Who sees your name", Visible, "profile privacy"),
    ("Who sees your photo", Visible, "profile privacy picture"),
    ("Who sees what's about you", Visible, "bio profile privacy"),
    ("Last seen and online", Privacy, "activity presence status"),
    ("Typing indicators", Privacy, "activity typing"),
    ("Read receipts", Privacy, "activity read"),
    ("Forgot a chat code", Privacy, "lock hidden private reset"),
    #[cfg(not(target_os = "linux"))]
    ("Limit screen capture", Privacy, "screenshots screen sharing recording"),
    ("Encryption", Encryption, "quantum safe keys x-wing mls security"),
    ("Notifications", Notifications, "alerts"),
    ("Chat notifications", Notifications, "alerts"),
    ("Group notifications", Notifications, "alerts"),
    ("Message request notifications", Notifications, "alerts"),
    ("What notifications show", Notifications, "preview names messages hide private"),
    ("Notification sound", Notifications, "silent chime ring"),
    ("Muted chats", Muted, "unmute silent quiet"),
    ("Reset notifications", Notifications, "default"),
    #[cfg(target_os = "macos")]
    ("Number on the app's icon", Notifications, "badge dock count unread muted"),
    ("Send with", Chats, "enter return key command ctrl new line"),
    ("Suggest emoji and stickers", Chats, "colon autocomplete emoticon"),
    ("Turn :) into emoji", Chats, "smiley replace emoticon automatic"),
    ("Double click", Chats, "reply react message mouse"),
    ("Quick reactions", Chats, "emoji react favourite"),
    ("Preview links you send", Chats, "websites embeds url address link previews"),
    ("Send photos as", Chats, "default quality video file hd original standard"),
    ("Theme", Appearance, "dark light system mode"),
    ("Dark theme", Appearance, "night mode"),
    ("Color", Appearance, "accent colour tint"),
    ("Clock", Appearance, "time 12 24 hour am pm"),
    ("Less motion", Appearance, "animations reduce accessibility"),
    ("Text size", Appearance, "font bigger smaller"),
    ("Storage", Storage, "space disk size"),
    ("Download files automatically", Storage, "media auto download unmetered wifi"),
    ("Largest automatic download", Storage, "limit size cap"),
    ("Download Saved Messages automatically", Storage, "saved messages"),
    ("Keep sent files available", Storage, "retention expiry download sent files"),
    ("Clear photos and files", Storage, "delete media videos voice space"),
    ("Review chat files", Storage, "delete media videos voice messages"),
    ("Sticker cache", Storage, "stickers downloads clear space"),
    ("Your internet address", Connection, "ip direct p2p peer"),
    ("Always go through a relay", Connection, "ip address privacy proxy"),
    ("Relays", Connection, "server latency network ping"),
    ("Open at login", General, "start startup launch"),
    ("Start hidden", General, "login startup background window"),
    ("When the window closes", General, "quit keep running background"),
    ("Show in the menu bar", General, "tray icon status"),
    ("Permissions", General, "notifications microphone allow access"),
    ("Keyboard shortcuts", General, "keys hotkeys"),
    ("Developer mode", Advanced, "debug inspect message id"),
    ("Reset settings", Advanced, "default factory"),
    ("Look something up", Developer, "message chat device id inspect debug find"),
    ("Show IDs in chats", Developer, "debug"),
    ("Logs", Logs, "debug warnings errors"),
    ("Waiting to send", Queue, "outbox unsent messages"),
    ("Connect again", Developer, "reconnect relay"),
    ("Send everything that is waiting", Developer, "retry outbox"),
    ("Check the database", Developer, "integrity corrupt"),
    ("Show frame time", Developer, "fps slow lag drawing"),
    ("Slow animations down", Developer, "motion drawing"),
    ("Coming soon", Soon, "planned roadmap"),
    ("Version", About, "update check"),
    ("What's new", About, "changes release notes version"),
    ("Report a problem", Report, "logs error debug bug share diagnose what went wrong"),
    ("Source code", About, "github open"),
    ("License", About, "agpl"),
];

impl Page {
    fn look(self) -> (&'static str, &'static str) {
        match self {
            Profile => (icon::people::filled::USER, "Your profile"),
            Devices => (icon::devices::filled::DEVICES, "Devices"),
            Recovery => (icon::privacy::filled::KEY, "Backup and recovery"),
            Privacy => (icon::privacy::filled::LOCK, "Privacy and security"),
            Visible => (icon::privacy::filled::EYE, "Who sees your profile"),
            Blocked => (icon::people::filled::USERS, "Blocked people"),
            Compared => (icon::privacy::filled::KEY, "Compared keys"),
            Encryption => (icon::privacy::filled::ENCRYPTED, "How your chats are protected"),
            Notifications => (icon::settings::filled::BELL, "Notifications"),
            Muted => (icon::settings::filled::BELL, "Muted chats"),
            Chats => (icon::chat::filled::MESSAGE_TEXT, "Chats"),
            Appearance => (icon::settings::filled::PALETTE, "Appearance"),
            Storage => (icon::settings::filled::STORAGE, "Storage and data"),
            Connection => (icon::settings::filled::CONNECTIONS, "Connection"),
            General => (icon::settings::filled::GEAR, "General"),
            About => (icon::settings::filled::INFO, "Help and about"),
            Report => (icon::settings::filled::LOGS, "Report a problem"),
            Advanced => (icon::settings::filled::SLIDERS, "Advanced"),
            Developer => (icon::settings::filled::SLIDERS, "Developer tools"),
            Logs => (icon::settings::filled::LOGS, "Logs"),
            Queue => (icon::settings::filled::LOGS, "Waiting to send"),
            Sync => (icon::devices::filled::DEVICES, "Your devices"),
            Soon => (icon::settings::filled::INFO, "Coming soon"),
        }
    }

    /// The page in the list that leads to it. `None` when it is there itself.
    fn parent(self) -> Option<Self> {
        match self {
            Visible | Blocked | Compared | Encryption => Some(Privacy),
            Muted => Some(Notifications),
            Developer | Logs | Queue | Sync | Soon => Some(Advanced),
            Report => Some(About),
            _ => None,
        }
    }

    fn all() -> impl Iterator<Item = Self> {
        [Profile].into_iter().chain(GROUPS.into_iter().flatten().copied())
    }

    /// Of its row in the list, from the top, and its height.
    fn place(self) -> (f32, f32) {
        let mut y = OWN_ROW;
        for pages in GROUPS {
            y += GAP;
            if let Some(at) = pages.iter().position(|page| *page == self) {
                return (y + at as f32 * (ROW + 1.), ROW);
            }
            y += pages.len() as f32 * (ROW + 1.);
        }
        (0., OWN_ROW)
    }
}

#[derive(Default)]
struct Writes(Option<Task<()>>);

impl Global for Writes {}

pub struct Settings {
    logging_out: bool,
    linking: devices::Linking,
    facts:    Option<Facts>,
    /// The largest first, and `None` until it was added up.
    stored:   Option<Vec<Stored>>,
    /// Bytes of cached sticker pictures, once read on the Storage page.
    stickers: Option<u64>,
    stickers_reading: bool,
    stickers_again: bool,
    stickers_failed: bool,
    /// The chat whose files are open in Storage, and how many of them are listed.
    open_files: Option<(Vec<u8>, usize)>,
    weighing: bool,
    weigh_again: bool,
    storage_failed: bool,
    reading:  Option<Task<()>>,
    again:    bool,
    /// Counts our own changes. What was read before the last one is out of date.
    edits:    usize,
    /// Changes core hasn't confirmed.
    writing:  usize,
    page:     Page,
    /// Where the arrow on a page that isn't in the list goes, and how far down that one was.
    behind:   (Page, Point<Pixels>),
    /// The one before it, fading out, and 1 once it has.
    last:     Option<Page>,
    turn:     Motion,
    /// In a narrow window, whether the page covers the list.
    inside:   bool,
    slide:    Motion,
    scrolls:  [ScrollHandle; 2],
    list:     ScrollHandle,
    /// The top and height of the highlight in the list.
    mark:     [Motion; 2],
    me:       me::Me,
    logs:     Entity<logs::Logs>,
    tools:    developer::Tools,
    field:    Entity<TextField>,
    query:    SharedString,
    focus:    FocusHandle,
    /// The chats' sidebar and our picture in it, where this one grows from.
    pub from: (f32, Option<Bounds<Pixels>>),
    shown:    Motion,
    closing:  bool,
    /// 1 when everything goes through a relay.
    detour:   Motion,
    /// Seconds since the page's picture was set going.
    clock:    f32,
    /// Whether a colour of one's own is being picked.
    mixing:   bool,
    drawn:    Option<Instant>,
}

impl EventEmitter<Event> for Settings {}

impl Settings {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| TextField::new("Search settings", 64, window, cx));
        cx.observe(&field, |this, field, cx| {
            this.query = field.read(cx).text().trim().to_lowercase().into();
            cx.notify();
        })
        .detach();
        cx.subscribe_in(&field, window, |this, field, event, window, cx| match event {
            // Losing the keyboard submits too.
            FieldEvent::Submit if field.focus_handle(cx).is_focused(window) => {
                if let Some((_, page, _)) = this.found(cx).first() {
                    this.go(*page, cx);
                    this.end_search(window, cx);
                }
            },
            FieldEvent::Submit | FieldEvent::Paste(_) => {},
            FieldEvent::Cancel if this.query.is_empty() => this.focus.focus(window, cx),
            FieldEvent::Cancel => this.end_search(window, cx),
        })
        .detach();
        cx.subscribe(&Session::get(cx).clone(), |this, _, change, cx| {
            if matches!(change, Change::Data(_)) {
                this.read(cx);
            }
        })
        .detach();
        cx.observe(&Session::get(cx).clone(), |this, _, cx| this.read(cx)).detach();
        cx.observe(&Backups::get(cx).clone(), |_, _, cx| cx.notify()).detach();
        cx.observe(&session::update::Update::get(cx).clone(), |_, _, cx| cx.notify()).detach();
        cx.spawn(async move |this, cx| {
            while this.update(cx, Self::read).is_ok() {
                cx.background_executor().timer(AGAIN).await;
            }
        })
        .detach();
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        // What had the keyboard is gone, and Escape has to go somewhere.
        cx.on_focus_lost(window, |this, window, cx| {
            if !this.closing {
                this.focus(window, cx);
            }
        })
        .detach();
        let logs = cx.new(|cx| logs::Logs::new(None, window, cx));
        cx.subscribe(&logs, |_, _, _: &logs::Share, cx| cx.emit(Event::Logs)).detach();
        let tools = developer::Tools::new(window, cx);
        let mut this = Self {
            tools,
            logging_out: false,
            linking: devices::Linking::default(),
            facts: None,
            stored: None,
            stickers: None,
            stickers_reading: false,
            stickers_again: false,
            stickers_failed: false,
            open_files: None,
            weighing: false,
            weigh_again: false,
            storage_failed: false,
            reading: None,
            again: false,
            edits: 0,
            writing: 0,
            page: Profile,
            behind: (Profile, Default::default()),
            last: None,
            turn: Motion::smooth(1., 0.35),
            inside: false,
            slide: Motion::smooth(0., 0.4),
            scrolls: [0; 2].map(|_| ScrollHandle::new()),
            list: ScrollHandle::new(),
            mark: [0., OWN_ROW].map(|it| Motion::snappy(it, 0.3)),
            me: me::Me::new(window, cx),
            logs,
            field,
            query: SharedString::default(),
            focus,
            from: (SIDE, None),
            shown: Motion::smooth(0., 0.45),
            closing: false,
            detour: Motion::smooth(0., 0.9),
            clock: 0.,
            mixing: false,
            drawn: None,
        };
        this.weigh(cx);
        this.count_stickers(cx);
        this
    }

    /// Whether nothing behind it can be seen.
    pub fn covers(&self) -> bool {
        self.shown.get() >= 0.4
    }

    pub fn is_closing(&self) -> bool {
        self.closing
    }

    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.closing && self.unsaved(cx) {
            return self.ask_unsaved(window, cx);
        }
        self.leave(cx);
    }

    fn leave(&mut self, cx: &mut Context<Self>) {
        if !std::mem::replace(&mut self.closing, true) {
            self.linking.cancel();
            cx.emit(Event::Leave);
            cx.notify();
        }
    }

    /// Whether it is on its way out, or saving first.
    pub fn may_leave(&self) -> bool {
        self.closing || self.writing > 0
    }

    /// Asked for again while it closes.
    pub fn stay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.closing = false;
        self.focus(window, cx);
        cx.notify();
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
    }

    pub fn search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.linking.cancel();
        self.inside = false;
        self.field.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn end_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.field.update(cx, |field, cx| field.set_text(SharedString::default(), cx));
        self.focus.focus(window, cx);
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        self.read_queue(cx);
        if self.reading.is_some() {
            self.again = true;
            return;
        }
        let edits = self.edits;
        self.reading = Some(cx.spawn(async move |this, cx| {
            let facts = cx.background_spawn(async { Facts::load() }).await;
            this.update(cx, |this, cx| {
                if this.writing == 0 && this.edits == edits {
                    if this.facts.is_none() {
                        this.detour.jump(facts.relay_only as u8 as f32);
                    }
                    this.me.follow(this.facts.as_ref(), &facts, cx);
                    this.facts = Some(facts);
                    cx.notify();
                }
            })
            .ok();
            cx.background_executor().timer(REST).await;
            this.update(cx, |this, cx| {
                this.reading = None;
                if std::mem::take(&mut this.again) {
                    this.read(cx);
                }
            })
            .ok();
        }));
    }

    fn count_stickers(&mut self, cx: &mut Context<Self>) {
        if self.stickers_reading {
            self.stickers_again = true;
            return;
        }
        self.stickers_reading = true;
        self.stickers_failed = false;
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async { session::settings::sticker_cache_bytes() }).await;
            this.update(cx, |this, cx| {
                this.stickers_reading = false;
                if std::mem::take(&mut this.stickers_again) {
                    return this.count_stickers(cx);
                }
                this.stickers_failed = result.is_err();
                this.stickers = result.ok();
                cx.notify();
            }).ok();
        }).detach();
    }

    /// Adds up what the chats keep here.
    fn weigh(&mut self, cx: &mut Context<Self>) {
        if self.weighing {
            self.weigh_again = true;
            return;
        }
        self.weighing = true;
        self.storage_failed = false;
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async { session::settings::stored() }).await;
            this.update(cx, |this, cx| {
                this.weighing = false;
                if std::mem::take(&mut this.weigh_again) {
                    return this.weigh(cx);
                }
                this.storage_failed = result.is_err();
                this.stored = result.ok();
                if this.stored.as_ref().is_some_and(|all| !all.iter().any(|stored| this.open_files.as_ref().is_some_and(|(chat, _)| *chat == stored.chat))) {
                    this.open_files = None;
                }
                cx.notify();
            }).ok();
        })
        .detach();
    }

    /// `show` is how it looks once core has done it, which is shown at once.
    fn change(
        &mut self, show: impl FnOnce(&mut Facts), act: impl Future<Output = Result<(), CoreError>> + Send + 'static,
        window: &mut Window, cx: &mut Context<Self>,
    ) {
        self.facts.as_mut().map(show);
        self.edits += 1;
        self.writing += 1;
        cx.notify();
        let previous = cx.default_global::<Writes>().0.take();
        let task = cx.spawn_in(window, async move |this, cx| {
            if let Some(previous) = previous {
                previous.await;
            }
            let trouble = session::run(act).await;
            this.update_in(cx, |this, window, cx| {
                this.writing -= 1;
                this.read(cx);
                if this.page == Storage {
                    this.weigh(cx);
                    this.count_stickers(cx);
                }
                let leaving = this.writing == 0 && std::mem::take(&mut this.me.leaving);
                if let Some(text) = trouble {
                    this.me.sent = None;
                    this.dialog("That didn't work", text, vec![Choice::new("OK", |_, _| ())], window, cx);
                } else if leaving {
                    this.leave(cx);
                }
            })
            .ok();
        });
        cx.default_global::<Writes>().0 = Some(task);
    }

    fn dialog(
        &self, title: impl Into<SharedString>, text: impl Into<SharedString>, choices: Vec<Choice>, window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let popup = cx.new(|cx| Popup::dialog(title, text, choices, window, cx));
        cx.emit(Event::Open(popup));
    }

    fn menu(&self, event: &ClickEvent, choices: Vec<Choice>, window: &mut Window, cx: &mut Context<Self>) {
        let menu = cx.new(|cx| Popup::menu(event.position(), choices, window, cx));
        cx.emit(Event::Open(menu));
    }

    fn go(&mut self, page: Page, cx: &mut Context<Self>) {
        self.inside = true;
        if self.page != page {
            self.linking.cancel();
            let turn = self.turn.get();
            self.open_files = None;
            if turn > 0.25 {
                self.last = Some(self.page);
                self.turn.jump((1. - turn).max(0.) / 1.5);
                self.scrolls.swap(0, 1);
            }
            self.page = page;
            if page == General {
                Permits::ask(cx);
            }
            self.behind = (page.parent().unwrap_or(page), Default::default());
            self.scrolls[0].set_offset(Default::default());
            self.clock = 0.;
            self.mixing = false;
        }
        if page == Storage {
            self.weigh(cx);
            self.count_stickers(cx);
        }
        if page == General {
            AtLogin::ask(None, cx);
        }
        if matches!(page, Logs | Report) {
            self.logs.update(cx, |logs, _| logs.plain = page == Report);
        }
        self.read_queue(cx);
        cx.notify();
    }

    /// From a row on the page that is open, to one that isn't in the list.
    fn enter(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        let behind = (self.page, self.scrolls[0].offset());
        self.go(page, cx);
        self.behind = behind;
        self.focus(window, cx);
    }

    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.linking.cancel();
        if self.page.parent().is_some() {
            let (page, at) = self.behind;
            self.go(page, cx);
            self.scrolls[0].set_offset(at);
        } else {
            self.inside = false;
        }
        self.focus(window, cx);
        cx.notify();
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let by = match event.keystroke.key.as_str() {
            "down" if self.query.is_empty() => 1,
            "up" if self.query.is_empty() => -1,
            "enter" if !self.inside && is_narrow(window) && self.focus.is_focused(window) => {
                self.go(self.page, cx);
                return cx.stop_propagation();
            },
            "escape" => {
                let list = is_narrow(window) && !self.inside;
                match !list && (is_narrow(window) || self.page.parent().is_some()) {
                    true => self.back(window, cx),
                    false => self.close(window, cx),
                }
                cx.notify();
                return cx.stop_propagation();
            },
            _ => return,
        };
        let at = Page::all().position(|page| page == self.page.parent().unwrap_or(self.page)).unwrap_or(0) as i32;
        if let Some(page) = usize::try_from(at + by).ok().and_then(|at| Page::all().nth(at)) {
            let inside = self.inside;
            self.go(page, cx);
            self.inside = inside;
            // Or Enter would go back to the row that was clicked.
            self.focus(window, cx);
        }
        cx.stop_propagation();
    }

    /// Settings with every word that was typed.
    fn found(&self, cx: &App) -> Vec<(&'static str, Page, &'static str)> {
        let has = |(title, page, more): &(&str, Page, &str)| {
            let all = format!("{} {more} {}", title.to_lowercase(), page.look().1.to_lowercase());
            self.query.split_whitespace().all(|word| all.contains(word))
        };
        let backup = Backups::get(cx).read(cx).file.is_some();
        let downloads = platform::watches_network();
        let auto_downloads = self.facts.as_ref().is_some_and(|facts| facts.downloads.auto);
        if self.query.is_empty() { vec![] } else {
            FINDS.iter().copied().filter(has).filter(|(_, page, _)| !page.is_tool() || session::kept::DEVELOPER.is_on()).filter(|(title, _, _)| match *title {
                "Open at login" => AtLogin::get(cx).is_some(),
                "Start hidden" => AtLogin::get(cx) == Some(true),
                "Notification sound" => platform::HAS_SOUNDS,
                "Number on the app's icon" => platform::HAS_BADGE,
                "When the window closes" | "Show in the menu bar" => platform::HAS_MENU_BAR,
                "Permissions" => cx.try_global::<Permits>().is_some_and(|all| !all.0.is_empty()),
                "Link a device" | "Remove a device" | "Remove all other devices" | "Recovery phrase" => self.facts.as_ref().is_some_and(|facts| facts.main),
                "Blocked people" => self.facts.as_ref().is_some_and(|facts| !(facts.blocked.is_empty() && facts.blockable.is_empty())),
                "Compared keys" => self.facts.as_ref().is_some_and(|facts| !facts.compared.is_empty()),
                "Muted chats" => self.facts.as_ref().is_some_and(|facts| !facts.muted.is_empty()),
                "Log out" => self.facts.as_ref().is_some_and(|facts| !facts.main),
                "Automatic backups" => backup,
                "Download files automatically" | "Download Saved Messages automatically" => downloads,
                "Largest automatic download" => downloads && auto_downloads,
                _ => true,
            }).collect()
        }
    }

    /// Moves everything on to this frame.
    fn step(&mut self, narrow: bool, window: &mut Window, cx: &mut Context<Self>) {
        let dt = frame_time(self.drawn, cx);
        // Not before there is something to show.
        let mut moving = (self.facts.is_some() || self.closing) && self.shown.step(!self.closing as u8 as f32, dt);
        moving |= self.turn.step(1., dt);
        if self.turn.get() >= 1. {
            self.last = None;
        }
        moving |= self.slide.step((self.inside && narrow) as u8 as f32, dt);
        let (top, tall) = self.page.parent().unwrap_or(self.page).place();
        moving |= self.mark[0].step(top, dt) | self.mark[1].step(tall, dt);
        let detour = self.facts.as_ref().is_some_and(|facts| facts.relay_only);
        moving |= self.detour.step(detour as u8 as f32, dt);
        if [Connection, Encryption].contains(&self.page) && self.clock < art::LONG {
            self.clock = if cx.reduce_motion() { art::LONG } else { self.clock + dt };
            moving = true;
        }
        self.drawn = moving.then(|| cx.background_executor().now());
        if moving {
            window.request_animation_frame();
        }
        if self.closing && self.shown.get() <= 0.001 {
            cx.emit(Event::Gone);
        }
    }

    /// A value the list shows beside a page's name.
    fn value(&self, page: Page, cx: &App) -> SharedString {
        let Some(facts) = &self.facts else { return SharedString::default() };
        match page {
            Devices if facts.devices.len() > 1 => facts.devices.len().to_string().into(),
            Recovery => {
                let backups = Backups::get(cx).read(cx);
                let wrong = backups.file.is_some() && !backups.is_busy() && (backups.trouble.is_some() || backups.size.is_none());
                if wrong { "Check it" } else { "" }.into()
            },
            Connection => match facts.relays.first().filter(|relay| relay.is_connected) {
                Some(relay) => relay.last_latency.map_or(SharedString::default(), |ms| format!("{ms} ms").into()),
                None => "Offline".into(),
            },
            Notifications => if facts.notices[0] { "On" } else { "Off" }.into(),
            Appearance => match ui::Look::get().dark {
                Some(true) => "Dark",
                Some(false) => "Light",
                None => "System",
            }
            .into(),
            Storage => self.stored.as_ref().map_or(SharedString::default(), |all| {
                let stickers = self.stickers.unwrap_or(0);
                ui::amount(storage::total(all).saturating_add(stickers)).into()
            }),
            _ => SharedString::default(),
        }
    }

    fn line(&self, page: Page, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let (path, label) = page.look();
        let chosen = self.page.parent().unwrap_or(self.page) == page;
        let update = (page == About && session::update::Update::get(cx).read(cx).version.is_some()).then(|| {
            let fill = theme.accent_fill;
            let pill = div().relative().flex_none().h(px(21.)).px(px(8.)).flex().items_center().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD);
            pill.text_color(gpui::rgb(0xFFFFFF)).child(surface(8., move |_, _| (fill, clear(fill)))).child(div().relative().child("Update"))
        });
        // A page may have a control of the same name.
        let ring = focus(&format!("{label} page"), window, cx);
        let (over, accent, edge) = (theme.card_high, theme.accent, ring.clone());
        div()
            .id(label)
            .role(Role::Tab)
            .aria_label(label)
            .aria_selected(chosen)
            .track_focus(&ring)
            .relative()
            .h(px(ROW))
            .mb(px(1.))
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(11.))
            .cursor_pointer()
            .hover(|style| style)
            .child(surface(12., move |hovered, window| {
                let fill = Rgba { a: if hovered { 0.5 } else { 0. }, ..over };
                (fill, mix(clear(accent), accent, focused(&edge, window)))
            }))
            .child(symbol(path, 18., if chosen { theme.text } else { theme.muted }))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(theme.text)
                    .when(chosen, |it| it.font_weight(FontWeight::MEDIUM))
                    .child(label),
            )
            .child(div().relative().flex_none().text_size(px(13.)).text_color(theme.muted).child(self.value(page, cx)))
            .children(update)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.go(page, cx);
                if is_narrow(window) {
                    this.focus(window, cx);
                }
            }))
    }

    fn own_row(&self, flying: bool, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let facts = self.facts.as_ref()?;
        let ring = focus("Your profile page", window, cx);
        let (accent, edge) = (theme.accent, ring.clone());
        let words = div()
            .relative()
            .flex_1()
            .min_w_0()
            .child(div().truncate().text_size(px(14.5)).font_weight(FontWeight::MEDIUM).text_color(theme.text).child(facts.name.clone()))
            .child(div().text_size(px(12.5)).line_height(px(17.)).text_color(theme.muted).child(match facts.main {
                _ if self.unsaved(cx) => "Not saved",
                true => "Main device",
                false => "Linked device",
            }));
        let picture = avatar(&facts.name, &facts.key, px(OWN_PICTURE)).when(flying, |it| it.opacity(0.));
        Some(
            div()
                .id("Your profile page")
                .role(Role::Tab)
                .aria_label(format!("Your profile, {}", facts.name))
                .aria_selected(self.page == Profile)
                .track_focus(&ring)
                .relative()
                .h(px(OWN_ROW))
                .px(px(10.))
                .flex()
                .items_center()
                .gap(px(11.))
                .cursor_pointer()
                .child(surface(16., move |_, window| (clear(accent), mix(clear(accent), accent, focused(&edge, window)))))
                .child(picture)
                .child(words)
                .on_click(cx.listener(|this, _, _, cx| this.go(Profile, cx))),
        )
    }

    fn results(&self, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let found = self.found(cx);
        if found.is_empty() {
            return div().pt(px(40.)).text_center().text_color(theme.muted).child("Nothing found");
        }
        let rows = found.into_iter().enumerate().map(|(i, (title, page, _))| {
            let (path, label) = page.look();
            let ring = focus(&format!("{title} found"), window, cx);
            let (over, accent, edge) = (theme.card_high, theme.accent, ring.clone());
            // The first is where Enter goes.
            let first = i == 0;
            div()
                .id(SharedString::from(format!("{title} found")))
                .role(Role::Button)
                .aria_label(format!("{title}, {label}"))
                .track_focus(&ring)
                .relative()
                .h(px(48.))
                .px(px(12.))
                .flex()
                .items_center()
                .gap(px(11.))
                .cursor_pointer()
                .hover(|style| style)
                .child(surface(14., move |hovered, window| {
                    (if first || hovered { over } else { clear(over) }, mix(clear(accent), accent, focused(&edge, window)))
                }))
                .child(symbol(path, 18., theme.muted))
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().text_color(theme.text).child(title))
                        .child(div().text_size(px(12.5)).line_height(px(17.)).text_color(theme.muted).child(label)),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.go(page, cx);
                    this.end_search(window, cx);
                }))
        });
        let rows: Vec<_> = rows.collect();
        div().children(rows)
    }

    fn sidebar(&self, wide: f32, flying: bool, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let handle = self.field.focus_handle(cx);
        let (page, accent) = (if theme.card == theme.page { theme.grouped_page } else { theme.page }, theme.accent);
        let search = {
            let handle = handle.clone();
            div()
                .id("search settings")
                .role(Role::Search)
                .absolute()
                .top(px(54.))
                .left(px(12.))
                .right(px(12.))
                .h(px(36.))
                .px(px(11.))
                .flex()
                .items_center()
                .gap(px(8.))
                .cursor_text()
                .child(surface(14., move |_, window| (page, mix(clear(accent), accent, focused(&handle, window)))))
                .child(symbol(icon::actions::outlined::SEARCH, 18., theme.muted))
                .child(div().relative().flex_1().min_w_0().text_color(theme.text).child(self.field.clone()))
                .on_click(cx.listener(|this, _, window, cx| this.field.focus_handle(cx).focus(window, cx)))
        };
        let ring = focus("Done", window, cx);
        let done = div()
            .id("Done")
            .role(Role::Button)
            .aria_label("Done")
            .track_focus(&ring)
            .absolute()
            .top(px(11.))
            .right(px(8.))
            .h(px(30.))
            .px(px(9.))
            .flex()
            .items_center()
            .cursor_pointer()
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.accent)
            .child(surface(11., move |_, window| (clear(accent), mix(clear(accent), accent, focused(&ring, window)))))
            .child(div().relative().child("Done"))
            .on_click(cx.listener(|this, _, window, cx| this.close(window, cx)));
        let list = match self.query.is_empty() {
            true => {
                let fill = theme.card_high;
                let [top, tall] = [0, 1].map(|i| self.mark[i].get());
                let mark = div().absolute().top(px(top)).left_0().right_0().h(px(tall));
                let mark = mark.child(surface(12. + 4. * (tall - ROW) / (OWN_ROW - ROW), move |_, _| (fill, clear(fill))));
                let mut list = div().relative().child(mark).children(self.own_row(flying, theme, window, cx));
                for pages in GROUPS {
                    list = list.child(div().h(px(GAP))).children(pages.iter().map(|&page| self.line(page, theme, window, cx)).collect::<Vec<_>>());
                }
                list
            },
            false => self.results(theme, window, cx),
        };
        let rows = div()
            .id("settings list")
            .role(Role::TabList)
            .aria_label("Settings")
            .absolute()
            .top(px(TOP))
            .left_0()
            .right_0()
            .bottom_0()
            .px(px(12.))
            .pb(px(12.))
            .overflow_y_scroll()
            .track_scroll(&self.list)
            .child(list);
        let bar = div().absolute().top(px(TOP)).left_0().right(px(4.)).bottom_0().child(scrollbar("settings list bar", &self.list, window, cx));
        div().relative().w(px(wide)).h_full().child(rows).child(bar).child(search).child(done)
    }

    /// The page, and the one it replaces.
    fn pane(&mut self, wide: f32, narrow: bool, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let turn = self.turn.get().clamp(0., 1.);
        let column = COLUMN.min(wide - if narrow { 24. } else { 48. });
        let mut pages = vec![];
        // A page behind another comes from the right and goes back there.
        let deep = |page: Page| page.parent().is_some() as i32 + (page.is_tool() && page != Developer) as i32;
        let side = self.last.map_or(0, |last| deep(self.page) - deep(last)) as f32;
        let last = self.last.filter(|_| turn < 0.5).map(|page| (page, 1, 1. - turn * 2., 0.));
        for (page, i, shown, down) in last.into_iter().chain([(self.page, 0, ((turn - 0.25) / 0.75).max(0.), (1. - turn) * 14.)]) {
            let content = div().w(px(column)).pt(px(if narrow { 60. } else { 44. })).pb(px(40.)).relative().top(px(if side == 0. { down } else { 0. })).left(px(side * down * 2.));
            let content = content.child(self.page(page, column, theme, window, cx));
            pages.push(
                div()
                    .id(page.look().1)
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .overflow_y_scroll()
                    .track_scroll(&self.scrolls[i])
                    .opacity(shown)
                    .child(content.flex_none()),
            );
        }
        let bar = scrollbar("page bar", &self.scrolls[0], window, cx);
        let pane = div().relative().size_full().children(pages);
        let pane = pane.child(div().absolute().top_0().left_0().right(px(4.)).bottom_0().child(bar));
        let back = focus("Back to settings", window, cx);
        let (accent, over) = (theme.accent, theme.card_high);
        let back = div()
            .id("Back")
            .role(Role::Button)
            .aria_label("Back")
            .track_focus(&back)
            .relative()
            .size(px(32.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|style| style)
            .child(surface(11., move |hovered, window| {
                (if hovered { over } else { clear(over) }, mix(clear(accent), accent, focused(&back, window)))
            }))
            .child(symbol(icon::morph::outlined::CHEVRON_LEFT, 20., theme.text))
            .on_click(cx.listener(|this, _, window, cx| this.back(window, cx)));
        if !narrow {
            let out = glide("back arrow", deep(self.page) as f32, Motion::smooth, 0.3, window, cx).clamp(0., 1.);
            let shown = (out > 0.01).then(|| div().absolute().top(px(10.)).left(px(6. + 6. * out)).opacity(out).child(back));
            return pane.children(shown);
        }
        let left = if cfg!(target_os = "macos") && !window.is_fullscreen() { 84. } else { 8. };
        let bar = div().absolute().top_0().left_0().right_0().h(px(52.)).pl(px(left)).flex().items_center();
        pane.child(bar.bg(theme.grouped_page).child(back))
    }
}

fn is_narrow(window: &Window) -> bool {
    f32::from(window.viewport_size().width) < NARROW
}

impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (width, narrow) = (f32::from(window.viewport_size().width), is_narrow(window));
        self.step(narrow, window, cx);
        let theme = Theme::of(window);
        let t = self.shown.get().clamp(0., 1.);
        // What was there goes before this comes, or both would be read at once.
        let (back, front) = ((t * 2.5).min(1.), ((t - 0.4) / 0.6).max(0.));
        let wide = if narrow { width } else { SIDE };
        let side = self.from.0 + (wide - self.from.0) * t;
        let slide = if narrow { self.slide.get().clamp(0., 1.) } else { 1. };
        let list = div()
            .absolute()
            .top_0()
            .left(px(if narrow { -slide * width * 0.25 } else { 0. }))
            .w(px(side))
            .h_full()
            .overflow_hidden()
            .bg(theme.card)
            .border_r_1()
            .border_color(theme.divider)
            .opacity(back);
        let flying = t < 1. && self.from.1.is_some();
        let list = list.when(!narrow || slide < 1., |list| list.child(self.sidebar(wide - 1., flying, theme, window, cx).opacity(front)));
        let pane = (!narrow || slide > 0.).then(|| {
            let left = if narrow { (1. - slide) * width } else { side };
            let pane = div().absolute().top_0().left(px(left)).w(px(width - if narrow { 0. } else { side })).h_full();
            pane.overflow_hidden().bg(theme.grouped_page).opacity(back).child(self.pane(width - if narrow { 0. } else { SIDE }, narrow, theme, window, cx).opacity(front))
        });
        let picture = self.from.1.filter(|_| flying && (!narrow || slide <= 0.)).zip(self.facts.as_ref()).map(|(from, facts)| {
            let at = |from: Pixels, to: f32| from + (px(to) - from) * t;
            let to = (22., TOP + (OWN_ROW - OWN_PICTURE) / 2.);
            let picture = avatar(&facts.name, &facts.key, at(from.size.width, OWN_PICTURE));
            div().absolute().left(at(from.left(), to.0)).top(at(from.top(), to.1)).child(picture)
        });
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .text_size(px(14.))
            .line_height(px(20.))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .when(!self.covers() || self.closing, |it| {
                it.on_action(|_: &ui::FocusNext, _, _| ()).on_action(|_: &ui::FocusPrevious, _, _| ())
            })
            .child(list)
            .children(pane)
            .children(picture)
            .when(self.closing, |it| it.child(div().absolute().inset_0().occlude()))
    }
}
