//! What each page says and does.

use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use gpui::AnyElement;
use gpui::ClickEvent;
use gpui::App;
use gpui::Bounds;
use gpui::Context;
use gpui::Div;
use gpui::FontWeight;
use gpui::Pixels;
use gpui::Rgba;
use gpui::Role;
use gpui::SharedString;
use gpui::Window;
use gpui::canvas;
use gpui::div;
use gpui::point;
use gpui::prelude::*;
use gpui::px;
use gpui::size;
use session::backup::Backups;
use session::outbox::Quality;
use session::settings::Facts;
use session::settings::OwnDevice;
use session::settings::ProfileField;
use session::settings::ProfileSharing;
use session::settings::RelayCircuit;
use session::settings::RelayStat;
use session::settings::forget_relay;
use session::settings::prefer_relay;
use session::settings::retry_relay;
use session::settings::device_removal;
use session::settings::leave_account;
use session::settings::remove_device;
use session::settings::rename_device;
use session::settings::set_automatic_backup;
use session::settings::set_message_requests_enabled;
use session::settings::set_notice;
use session::settings::update_profile_sharing;
use session::settings::set_relay_only;
use session::settings::set_presence_visible;
use session::settings::set_read_receipts;
use session::settings::set_link_previews;
use session::settings::set_typing_visible;
use session::settings::unblock;
use session::update::Update;
use ui::Answer;
use ui::Ask;
use ui::Choice;
use ui::Look;
use ui::Motion;
use ui::Popup;
use ui::Squircle;
use ui::Theme;
use ui::avatar;
use ui::avatar_radius;
use ui::clear;
use ui::focused;
use ui::icon;
use ui::mix;
use ui::surface;

use crate::Event;
use crate::Page;
use crate::Page::*;
use crate::Settings;
use crate::art;
use crate::except::Except;
use crate::except::Out;
use ui::focus;
use ui::glide;
use crate::kit::pick;
use crate::kit::row;
use crate::kit::section;
use ui::segments;
use crate::kit::slider;
use crate::kit::small;
use crate::kit::tool;
use crate::kit::switch;
use crate::kit::symbol;
use crate::look;

const SOURCE: &str = env!("CARGO_PKG_REPOSITORY");
/// Of the text in chats, the least and the most, and the steps between them.
const SCALE: (f32, f32, f32) = (0.85, 1.5, 13.);

/// What each notification switch says.
const NOTICES: [(&str, &str); 5] = [
    ("Notifications", "Nothing pops up while this is off."),
    ("Chats", ""),
    ("Groups", ""),
    ("Message requests", "When someone you haven't added writes to you."),
    ("Names and messages", "Without it, a notification only says that something came."),
];

/// The app's own colour, between its light and its dark one.
const BLUE: Rgba = Rgba { r: 0.07, g: 0.55, b: 0.92, a: 1. };

const SHARED: [(&str, ProfileField); 3] = [("Name", ProfileField::Name), ("Photo", ProfileField::Avatar), ("About you", ProfileField::Bio)];
const LEFT_OUT: [&str; 3] = ["Who can't see your name", "Who can't see your photo", "Who can't see what's about you"];

fn this_computer() -> &'static str {
    if cfg!(target_os = "macos") { "this Mac" } else { "this computer" }
}

fn device_icon(device: &OwnDevice) -> &'static str {
    let (laptop, system) = (device.system.contains("laptop"), device.system.as_str());
    match (device.platform.as_str(), device.kind) {
        ("iOS", 1) => icon::devices::filled::IPAD,
        ("iOS", _) => icon::devices::filled::IPHONE,
        ("Android", 1) => icon::devices::filled::ANDROID_TABLET,
        ("Android", _) => icon::devices::filled::ANDROID_PHONE,
        ("macOS", _) if system.contains("MacBook") => icon::devices::filled::MACBOOK,
        ("macOS", _) if system.contains("iMac") => icon::devices::filled::IMAC,
        ("Windows", _) => if laptop { icon::devices::filled::WINDOWS_LAPTOP } else { icon::devices::filled::WINDOWS_PC },
        ("Linux", _) => if laptop { icon::devices::filled::LINUX_LAPTOP } else { icon::devices::filled::LINUX_PC },
        (_, 0 | 1) => icon::devices::filled::SMARTPHONE,
        _ => icon::devices::filled::DESKTOP,
    }
}

fn many(count: usize, one: &str) -> String {
    format!("{count} {one}{}", if count == 1 { "" } else { "s" })
}

fn connected(facts: &Facts) -> Option<&RelayStat> {
    facts.relays.first().filter(|relay| relay.is_connected)
}

impl Settings {
    pub(crate) fn page(&self, page: Page, wide: f32, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let text = match page {
            Overview => "No phone number, no email. Your account is a key that lives on your devices.",
            Profile => "How the people you talk to see you.",
            Devices => "Each device has its own keys. Removals take effect as contacts receive the updated list.",
            Recovery => "Two ways to never lose your account or your chats.",
            Reaching => "Who can start a chat with you.",
            Others => "Each one can be different, and you can leave people out.",
            Encryption => "Only you and the people in a chat can read it.",
            Connections => "How your messages, files and calls get to people.",
            General => "How Promtuz behaves on this computer.",
            Notifications => "What Promtuz tells you about while you do something else.",
            Appearance => "Only on this computer.",
            Storage => "What your chats keep on this computer.",
            Logs => "What Promtuz did lately, to find out what went wrong. Names only show here: what you copy, save or share has no messages, names or internet addresses.",
            About => "Free, open and without anyone in the middle.",
        };
        let title = div().text_size(px(22.)).line_height(px(30.)).font_weight(FontWeight::MEDIUM).text_color(theme.text).child(page.look().1);
        let head = div().flex_1().min_w_0().child(title).child(div().mt(px(3.)).text_color(theme.muted).child(text));
        let head = div().px(px(16.)).flex().items_center().gap(px(12.)).child(head);
        let edit = (page == Overview).then(|| {
            small("Edit profile", "Edit profile", false, theme, window, cx)
                .on_click(cx.listener(|this, _, _, cx| this.go(Profile, cx)))
        });
        let head = div().child(head.children(edit));
        if page == Logs {
            return head.child(self.logs.clone());
        }
        let Some(facts) = &self.facts else { return head };
        let parts = match page {
            Overview => self.overview(facts, wide, theme, window, cx),
            Profile => self.me(facts, wide, theme, window, cx),
            Devices => self.devices(facts, wide, theme, window, cx),
            Recovery => self.recovery(facts, theme, window, cx),
            Reaching => self.reaching(facts, theme, window, cx),
            Others => self.others(facts, wide, theme, window, cx),
            Encryption => self.encryption(wide, theme),
            Connections => self.connections(facts, wide, theme, window, cx),
            General => self.general(facts, wide, theme, window, cx),
            Notifications => self.notifications(facts, theme, window, cx),
            Appearance => self.appearance(wide, theme, window, cx),
            Storage => self.storage(wide, theme, window, cx),
            About => self.about(theme, window, cx),
            Logs => vec![],
        };
        head.children(parts)
    }

    fn travel(&self, facts: &Facts, wide: f32, theme: Theme) -> AnyElement {
        let this = facts.devices.iter().find(|device| device.this).map_or(icon::devices::filled::DESKTOP, device_icon);
        art::travel(wide, self.detour.get().clamp(0., 1.), connected(facts).is_some(), self.clock, this, theme).into_any_element()
    }

    fn overview(&self, facts: &Facts, wide: f32, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let relay = match connected(facts) {
            Some(relay) => {
                let speed = relay.last_latency.map_or(String::new(), |ms| format!(", {ms} ms"));
                let ready = facts.relays[1..].iter().filter(|relay| is_ready(relay)).count();
                let ready = if ready > 0 { format!(" {ready} more ready.") } else { String::new() };
                ("Connected".into(), format!("Through a relay{speed}.{ready}"))
            },
            None => ("Not connected".into(), "Looking for a relay.".into()),
        };
        let active = facts.devices.iter().filter(|device| device.active || device.this).count();
        let devices = match facts.devices.len() {
            0 | 1 => ("1 device".into(), format!("Only {}", this_computer())),
            all => (many(all, "device"), if active == all { "All active now".into() } else { format!("{active} active now") }),
        };
        let backups = Backups::get(cx).read(cx);
        let backup = match (&backups.file, backups.made) {
            _ if backups.is_busy() => ("Backing up…".into(), "Making a fresh copy".into()),
            _ if backups.trouble.is_some() => ("Couldn't back up".into(), "See what's wrong".into()),
            (Some(_), _) if backups.size.is_none() => ("Can't find your backup".into(), "Check the file location".into()),
            (Some(_), Some(made)) => ("Backed up".to_string(), format!("Last copy: {}", session::when(seconds(made)))),
            (Some(_), None) => ("Can't find your backup".into(), "See what's wrong".into()),
            (None, _) => ("No backup".into(), "Keep a sealed copy of your chats".into()),
        };
        let reach = match facts.strangers {
            true => ("Open to requests", "Anyone with your code can ask to write to you"),
            false => ("Contacts only", "Nobody else can ask to write to you"),
        };
        let phrase = if facts.main { "The only way back in if you lose every device" } else { "Kept on your main device" };
        let cards: [(&str, String, String, Page); 6] = [
            (icon::privacy::filled::ENCRYPTED, "Quantum-safe encryption".into(), "On for every chat. It can't be turned off.".into(), Encryption),
            (icon::settings::filled::CONNECTIONS, relay.0, relay.1, Connections),
            (icon::devices::filled::DEVICES, devices.0, devices.1, Devices),
            (icon::settings::filled::REACH, reach.0.into(), reach.1.into(), Reaching),
            (icon::privacy::filled::KEY, "Recovery phrase".into(), phrase.into(), Recovery),
            (icon::settings::filled::BACKUP, backup.0, backup.1, Recovery),
        ];
        let two = wide > 560.;
        let each = if two { (wide - 12.) / 2. } else { wide };
        let cards = cards.into_iter().map(|(path, title, note, page)| {
            let id = format!("{title} card");
            let ring = focus(&id, window, cx);
            let (fill, over, accent, edge) = (theme.card, theme.card_high, theme.accent, ring.clone());
            div()
                .id(SharedString::from(id))
                .role(Role::Button)
                .aria_label(format!("{title}, {note}"))
                .track_focus(&ring)
                .relative()
                .w(px(each))
                .h(px(67.))
                .px(px(16.))
                .flex()
                .items_center()
                .gap(px(14.))
                .cursor_pointer()
                .hover(|style| style)
                .child(surface(20., move |hovered, window| {
                    (if hovered { over } else { fill }, mix(clear(accent), accent, focused(&edge, window)))
                }))
                .child(symbol(path, 22., theme.text))
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().font_weight(FontWeight::MEDIUM).text_color(theme.text).child(title))
                        .child(div().truncate().text_size(px(13.)).line_height(px(18.)).text_color(theme.muted).child(note)),
                )
                .child(symbol(icon::morph::outlined::CHEVRON_RIGHT, 16., theme.muted))
                .on_click(cx.listener(move |this, _, _, cx| this.go(page, cx)))
        });
        let cards: Vec<_> = cards.collect();
        vec![self.travel(facts, wide, theme), div().mt(px(20.)).flex().flex_wrap().gap(px(12.)).children(cards).into_any_element()]
    }

    fn view<V: gpui::Render + gpui::Focusable + gpui::EventEmitter<gpui::DismissEvent>>(
        &self, view: gpui::Entity<V>, window: &mut Window, cx: &mut Context<Self>,
    ) {
        let popup = cx.new(|cx| Popup::view(None, view, window, cx));
        cx.emit(Event::Open(popup));
    }

    fn devices(&self, facts: &Facts, wide: f32, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let (this, mut others): (Vec<_>, Vec<_>) = facts.devices.iter().partition(|device| device.this);
        others.sort_by_key(|device| (!device.main, std::cmp::Reverse(device.last_seen_ms)));
        let mut line = |device: &OwnDevice| {
            let place = if device.main { "Main device" } else { "Linked device" };
            let seen = match (device.link, device.last_seen_ms) {
                _ if device.this => place.to_string(),
                _ if let Some(copy) = &device.history => {
                    format!("Copying your chats, {}%", u64::from(copy.done) * 100 / u64::from(copy.total.max(1)))
                },
                (Some(_), _) => "Active now".into(),
                _ if device.active => "Active now".into(),
                (_, 0) => "Not seen yet".into(),
                (_, at) => format!("Last active {}", session::ago(at, seconds(SystemTime::now()) * 1000)),
            };
            // "Linux, laptop" is for the picture.
            let system = device.system.trim_end_matches(", laptop");
            let system = if system.is_empty() { device.platform.as_str() } else { system };
            let note = if system.is_empty() { seen } else { format!("{seen} · {system}") };
            let (id, name) = (device.id, device.name.clone());
            let words = row(device.name.clone(), note, theme).min_h(px(57.));
            let picture = div().size_full().flex().items_center().gap(px(14.)).child(symbol(device_icon(device), 24., theme.text));
            let rename = {
                let name = name.clone();
                small(format!("Rename {name} {id}"), "Rename", false, theme, window, cx)
                    .on_click(cx.listener(move |this, _, window, cx| this.ask_name(id, name.clone(), window, cx)))
            };
            let remove = (!device.main && !device.this).then(|| {
                small(format!("Remove {name} {id}"), "Remove", true, theme, window, cx)
                    .on_click(cx.listener(move |this, _, window, cx| this.ask_to_remove(id, &name, window, cx)))
            });
            let words = if facts.main { words.child(rename).children(remove) } else { words };
            picture.child(words.flex_1().min_w_0()).into_any_element()
        };
        let mut this: Vec<_> = this.into_iter().map(&mut line).collect();
        let others: Vec<_> = others.into_iter().map(&mut line).collect();
        if !facts.main && !facts.devices.is_empty() {
            let action = if self.logging_out {
                row("Logging out…", "", theme)
            } else {
                let out = small("Log out", "Log out", true, theme, window, cx)
                    .on_click(cx.listener(|this, _, window, cx| this.ask_to_leave(window, cx)));
                row("Log out", "Deletes the account and its chats from this computer.", theme).child(out)
            };
            this.push(action.into_any_element());
        }
        let note = if facts.main { "" } else { "Link, rename and remove devices from your main device." };
        let mut parts = vec![];
        if facts.main {
            parts.push(self.link_row(facts, wide, theme, window, cx));
        }
        parts.push(section("This device", this, if others.is_empty() { note } else { "" }, theme).into_any_element());
        if !others.is_empty() {
            let mut rows = others;
            if facts.main && rows.len() > 1 && !self.linking.busy() {
                let remove_all = small("Remove all other devices", "Remove all", true, theme, window, cx)
                    .on_click(cx.listener(|this, _, window, cx| this.ask_to_remove_others(window, cx)));
                let note = "They'll be signed out once the updated list reaches them.";
                let line = match wide < 520. {
                    true => div().py(px(10.)).flex().flex_col().items_start().gap(px(8.))
                        .child(row("Remove all other devices", note, theme)).child(remove_all).into_any_element(),
                    false => row("Remove all other devices", note, theme).child(remove_all).into_any_element(),
                };
                rows.push(line);
            }
            parts.push(section(if facts.main { "Linked devices" } else { "Other devices" }, rows, note, theme).into_any_element());
        }
        parts
    }

    fn ask_name(&mut self, id: u32, old: String, window: &mut Window, cx: &mut Context<Self>) {
        let blanks = vec![("Name", old.into(), 32)];
        let ask = cx.new(|cx| Ask::new("Name this device", "Only you see it.", false, blanks, window, cx));
        cx.subscribe_in(&ask, window, move |this, _, Answer(words), window, cx| {
            let name = words.concat();
            let new = name.clone();
            let show = |facts: &mut Facts| facts.devices.iter_mut().filter(|it| it.id == id).for_each(|it| it.name.clone_from(&new));
            this.change(show, rename_device(id, name), window, cx);
        })
        .detach();
        self.view(ask, window, cx);
    }

    fn relay_menu(
        &mut self, event: &ClickEvent, id: String, host: String, [connected, failing, preferred]: [bool; 3], window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.weak_entity();
        let retry = failing.then(|| {
            let (this, id) = (this.clone(), id.clone());
            Choice::new("Try it now", move |window, cx| {
                this.update(cx, |this, cx| this.change(|_| (), async move { retry_relay(id) }, window, cx)).ok();
            })
            .icon(icon::actions::outlined::REFRESH)
        });
        let next = (!preferred).then(|| id.clone());
        let label = if preferred { "Choose automatically" } else { "Always try this first" };
        let prefer = {
            let this = this.clone();
            Choice::new(label, move |window, cx| {
                let shown = next.clone();
                this.update(cx, |this, cx| {
                    this.change(|facts| facts.preferred = shown, async move { prefer_relay(next) }, window, cx);
                })
                .ok();
            })
            .icon(if preferred { icon::chat::outlined::UNPIN } else { icon::chat::outlined::PIN })
        };
        let forget = Choice::new("Forget", move |window, cx| {
            this.update(cx, |this, cx| this.ask_to_forget_relay(id, host, connected, window, cx)).ok();
        });
        let choices = retry.into_iter().chain([prefer, forget.icon(icon::actions::outlined::TRASH).danger()]).collect();
        self.menu(event, choices, window, cx);
    }

    fn ask_to_forget_relay(&mut self, id: String, host: String, connected: bool, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let forget = Choice::new("Forget", move |window, cx| {
            this.update(cx, |this, cx| {
                let (remove, forget) = (id.clone(), id.clone());
                this.change(move |facts| facts.relays.retain(|it| it.id != remove), async move { forget_relay(forget) }, window, cx);
            }).ok();
        });
        let text = if connected {
            "You're connected through it now, so you will be connected through another. It may come back to the list later."
        } else {
            "It may come back to the list later."
        };
        self.dialog(format!("Forget {host}?"), text, vec![Choice::new("Cancel", |_, _| ()), forget.danger()], window, cx);
    }

    fn ask_to_leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let leave = Choice::new("Log out", move |window, cx| {
            this.update(cx, |this, cx| this.log_out(true, window, cx)).ok();
        });
        let text = "Your chats stay on your main device. Photos and files that are only on this computer are deleted.";
        let kept = "An older backup on this computer stays. It opens only with its recovery phrase.";
        let text = if session::erase::kept().is_some() { format!("{text} {kept}") } else { text.into() };
        self.dialog("Log out of this computer?", text, vec![Choice::new("Cancel", |_, _| ()), leave.danger()], window, cx);
    }

    fn ask_to_leave_anyway(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let leave = Choice::new("Log out anyway", move |window, cx| {
            this.update(cx, |this, cx| this.log_out(false, window, cx)).ok();
        });
        let text = "It keeps listing this computer until you remove it there. Messages that weren't sent yet are lost.";
        self.dialog("Couldn't reach your main device", text, vec![Choice::new("Cancel", |_, _| ()), leave.danger()], window, cx);
    }

    fn log_out(&mut self, notify: bool, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.logging_out, true) {
            return;
        }
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            if notify && cx.background_spawn(async { device_removal().is_none() }).await && leave_account().await.is_err() {
                this.update_in(cx, |this, window, cx| {
                    this.logging_out = false;
                    this.ask_to_leave_anyway(window, cx);
                    cx.notify();
                }).ok();
                return;
            }
            // Removal can close Settings before the acknowledgement reaches us.
            if cx.background_spawn(async { session::erase::start_over(false) }).await.is_ok() {
                gpui::AsyncApp::update(cx, |cx| cx.restart());
            } else {
                session::logs::note("logging out failed");
                this.update_in(cx, |this, window, cx| {
                    this.logging_out = false;
                    this.dialog("Couldn't clear this computer", "Check that your disk isn't full and try again.", vec![Choice::new("OK", |_, _| ())], window, cx);
                    cx.notify();
                }).ok();
            }
        })
        .detach();
    }

    fn ask_to_remove_others(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let remove = Choice::new("Remove all", move |window, cx| {
            this.update(cx, |this, cx| {
                this.verify_device(true, window, cx);
            })
            .ok();
        });
        let text = "They may still receive messages until you reconnect and your contacts get the updated device list. Removing them won't erase their history.";
        self.dialog("Remove all other devices?", text, vec![Choice::new("Cancel", |_, _| ()), remove.danger()], window, cx);
    }

    fn ask_to_remove(&mut self, id: u32, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let remove = Choice::new("Remove", move |window, cx| {
            this.update(cx, |this, cx| {
                this.change(|_| (), remove_device(id), window, cx);
            })
            .ok();
        });
        let text = "This device may still receive messages until you reconnect and your contacts get the updated device list. Removing it won't erase its history.";
        self.dialog(format!("Remove {name}?"), text, vec![Choice::new("Cancel", |_, _| ()), remove.danger()], window, cx);
    }

    fn recovery(&self, facts: &Facts, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let phrase = match facts.main {
            true => "24 words that open your account on any device. Anyone who has them can too.",
            false => "Your main device keeps it. Open Settings there to see it.",
        };
        let show = facts.main.then(|| {
            small("Show the recovery phrase", "Show", false, theme, window, cx).on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Phrase)))
        });
        let (has_file, made, size, busy, trouble) = {
            let backups = Backups::get(cx).read(cx);
            (backups.file.is_some(), backups.made, backups.size, backups.is_busy(), backups.trouble)
        };
        let (note, label) = match (has_file, made) {
            _ if busy => ("Backing up…".into(), "Manage"),
            _ if trouble.is_some() => ("Couldn't back up. Check your backup location.".into(), "Manage"),
            (true, _) if size.is_none() => ("Can't find your backup.".into(), "Manage"),
            (true, Some(made)) => {
                let up = if facts.auto_backup { " Kept up to date while Promtuz is open." } else { "" };
                (format!("Last copy: {}.{up}", session::when(seconds(made))), "Manage")
            },
            (true, None) => ("The last copy can't be found.".into(), "See"),
            (false, _) => ("Your messages and contacts, sealed before they leave this computer.".into(), "Set up"),
        };
        let manage = small("Manage the backup", label, false, theme, window, cx).on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Backup)));
        let phrase = row("Recovery phrase", phrase, theme).children(show).into_any_element();
        let backup = row("Backup", note, theme).child(manage).into_any_element();
        let mut rows = vec![phrase, backup];
        if has_file {
            let auto = facts.auto_backup;
            let automatic = switch("Automatic backups", "Keeps the backup file up to date while Promtuz is open.", auto, theme, window, cx)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.change(|facts| facts.auto_backup = !auto, async move { set_automatic_backup(!auto) }, window, cx);
                }));
            rows.push(automatic.into_any_element());
        }
        let note = "You need the phrase to open a backup. Nobody can restore either of them for you.";
        vec![section("", rows, note, theme).into_any_element()]
    }

    fn reaching(&self, facts: &Facts, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut choice = |title, note, strangers: bool| {
            pick(title, note, facts.strangers == strangers, theme, window, cx)
                .on_click(cx.listener(move |this, _, window, cx| {
                    let act = async move { set_message_requests_enabled(strangers) };
                    this.change(|facts| facts.strangers = strangers, act, window, cx);
                }))
                .into_any_element()
        };
        let who = vec![
            choice("Everyone", "People you haven't added can send a request. You decide whether to answer.", true),
            choice("My contacts", "Requests from anyone else are turned away.", false),
        ];
        let blocked = facts.blocked.iter().enumerate().map(|(i, person)| {
            let key = person.ipk.clone();
            let free = small(format!("Unblock {} {i}", person.name), "Unblock", false, theme, window, cx);
            let free = free.on_click(cx.listener(move |this, _, window, cx| {
                let (gone, key) = (key.clone(), key.clone());
                this.change(|facts| facts.blocked.retain(|it| it.ipk != gone), async move { unblock(key) }, window, cx);
            }));
            let line = div().h(px(54.)).flex().items_center().gap(px(12.)).child(avatar(&person.name, &person.ipk, px(32.)));
            line.child(div().flex_1().min_w_0().truncate().text_color(theme.text).child(person.name.clone())).child(free).into_any_element()
        });
        let blocked: Vec<_> = blocked.collect();
        let mut parts = vec![section("Who can write to you", who, "", theme).into_any_element()];
        let reset = small("Forgot a chat code", "Review", false, theme, window, cx)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(Event::ResetLocks)));
        let row = row("Forgot a chat code?", "See which chats you can reset.", theme).child(reset);
        parts.push(section("Locked chats", vec![row.into_any_element()], "", theme).into_any_element());
        if !blocked.is_empty() {
            parts.push(section("Blocked people", blocked, "They aren't told that you blocked them.", theme).into_any_element());
        }
        parts
    }

    fn others(&self, facts: &Facts, wide: f32, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let this = cx.weak_entity();
        let rows = SHARED.into_iter().enumerate().map(|(i, (title, _))| {
            let sharing = &facts.sharing[i];
            let left = facts.contacts.iter().filter(|person| sharing.excluded.contains(&person.key)).count();
            let note = match (sharing.accepted_contacts, left) {
                (false, _) => "",
                (true, 0) => "Everyone you add",
                (true, 1) => "Everyone but 1 person",
                (true, _) => "",
            };
            let note = if sharing.accepted_contacts && left > 1 { format!("Everyone but {left} people").into() } else { SharedString::from(note) };
            let but = (sharing.accepted_contacts && !facts.contacts.is_empty()).then(|| {
                small(format!("Leave people out: {title}"), "Except…", false, theme, window, cx)
                    .on_click(cx.listener(move |this, _, window, cx| this.leave_out(i, window, cx)))
            });
            let this = this.clone();
            let who = segments(title, &["My contacts", "Nobody"], !sharing.accepted_contacts as usize, 92., window, cx, move |at, window, cx| {
                this.update(cx, |this, cx| {
                    let excluded = this.facts.as_ref().map_or(vec![], |facts| facts.sharing[i].excluded.clone());
                    this.share(i, ProfileSharing { accepted_contacts: at == 0, excluded }, window, cx);
                })
                .ok();
            });
            let line = row(title, note, theme).min_h(px(57.));
            match wide < 480. {
                true => div().pb(px(12.)).child(line.children(but)).child(who.w(px(188.))).into_any_element(),
                false => line.children(but).child(who).into_any_element(),
            }
        });
        let rows = rows.collect();
        let mut parts = vec![section("Your profile", rows, "People who already saw something may remember it.", theme).into_any_element()];
        let activity = vec![
            switch("Last seen and online", "Contacts can see when you're online and when you were last active.", facts.last_seen, theme, window, cx)
                .on_click(cx.listener(|this, _, window, cx| {
                    let on = !this.facts.as_ref().is_some_and(|facts| facts.last_seen);
                    this.change(|facts| facts.last_seen = on, async move { set_presence_visible(on) }, window, cx);
                })).into_any_element(),
            switch("Typing indicators", "Contacts can see that you're typing to them.", facts.typing, theme, window, cx)
                .on_click(cx.listener(|this, _, window, cx| {
                    let on = !this.facts.as_ref().is_some_and(|facts| facts.typing);
                    this.change(|facts| facts.typing = on, async move { set_typing_visible(on) }, window, cx);
                })).into_any_element(),
            switch("Read receipts", "Others can see when you've read their messages. Your chats still track what you haven't read.", facts.receipts, theme, window, cx)
                .on_click(cx.listener(|this, _, window, cx| {
                    let on = !this.facts.as_ref().is_some_and(|facts| facts.receipts);
                    this.change(|facts| facts.receipts = on, async move { set_read_receipts(on) }, window, cx);
                })).into_any_element(),
            switch("Link previews", "Links you send show their title and picture. This computer looks them up, so the website sees your internet address.", facts.previews, theme, window, cx)
                .on_click(cx.listener(|this, _, window, cx| {
                    let on = !this.facts.as_ref().is_some_and(|facts| facts.previews);
                    this.change(|facts| facts.previews = on, async move { set_link_previews(on) }, window, cx);
                })).into_any_element(),
        ];
        parts.push(section("Activity", activity, "", theme).into_any_element());
        if cfg!(not(target_os = "linux")) {
            let hidden = look::is_hidden(cx);
            let hide = switch("Limit screen capture", "Ask the system to hide Promtuz. Some screenshots and recordings can still show it.", hidden, theme, window, cx)
                .on_click(cx.listener(move |_, _, _, cx| {
                    look::set_hidden(!hidden, cx);
                    cx.notify();
                }));
            parts.push(section("On this computer", vec![hide.into_any_element()], "", theme).into_any_element());
        }
        parts
    }

    fn share(&mut self, which: usize, mut sharing: ProfileSharing, window: &mut Window, cx: &mut Context<Self>) {
        let Some(expected) = self.facts.as_ref().map(|facts| facts.sharing[which].clone()) else { return };
        sharing.excluded.sort();
        let shown = sharing.clone();
        let act = async move { update_profile_sharing(SHARED[which].1, Some(expected), sharing) };
        self.change(|facts| facts.sharing[which] = shown, act, window, cx);
    }

    fn leave_out(&mut self, which: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(facts) = &self.facts else { return };
        let (people, out) = (facts.contacts.clone(), &facts.sharing[which].excluded);
        let view = cx.new(|cx| Except::new(LEFT_OUT[which], people, out, cx));
        let original = out.clone();
        cx.subscribe_in(&view, window, move |this, _, Out(excluded), window, cx| {
            let Some(current) = this.facts.as_ref().map(|facts| &facts.sharing[which]) else { return };
            if !current.accepted_contacts || current.excluded != original {
                this.dialog("Privacy changed", "Reopen the list to review the latest changes.", vec![Choice::new("OK", |_, _| ())], window, cx);
                return;
            }
            this.share(which, ProfileSharing { accepted_contacts: true, excluded: excluded.clone() }, window, cx);
        })
        .detach();
        self.view(view, window, cx);
    }

    fn encryption(&self, wide: f32, theme: Theme) -> Vec<AnyElement> {
        let how = [
            ("Agreeing on keys", "X25519 and ML-KEM together. Both would have to be broken, by any kind of computer.", "X-Wing"),
            ("Sealing messages", "", "ChaCha20-Poly1305"),
            ("Group and chat keys", "They change as people and devices come and go.", "MLS"),
            ("Signing", "Proves who sent it. This part isn't quantum-safe yet.", "Ed25519"),
        ];
        let rows = how.map(|(title, note, name)| row(title, note, theme).child(div().flex_none().text_color(theme.muted).child(name)).into_any_element());
        vec![
            art::sealed(wide, self.clock, theme).into_any_element(),
            section("How it works", rows.into(), "Your keys are made on your devices. No server ever has them.", theme).into_any_element(),
        ]
    }

    fn connections(&self, facts: &Facts, wide: f32, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut choice = |title, note, only: bool| {
            pick(title, note, facts.relay_only == only, theme, window, cx)
                .on_click(cx.listener(move |this, _, window, cx| {
                    if this.facts.as_ref().is_some_and(|facts| facts.relay_only != only) {
                        this.clock = 0.;
                        this.change(|facts| facts.relay_only = only, async move { set_relay_only(only) }, window, cx);
                    }
                }))
                .into_any_element()
        };
        let ways = vec![
            choice("Connect directly when possible", "Fastest for files and calls. Your contacts can see your internet address.", false),
            choice("Always go through a relay", "Contacts never see your address. Files and calls can be slower.", true),
        ];
        let relays = facts.relays.iter().map(|relay| {
            let preferred = facts.preferred.as_ref() == Some(&relay.id);
            let state = match relay.circuit_state {
                _ if relay.is_connected => "Connected",
                RelayCircuit::Open => "Doesn't answer. Trying again later.",
                RelayCircuit::HalfOpen => "Checking whether it answers…",
                RelayCircuit::Closed if relay.consecutive_failures > 0 => "Didn't answer last time.",
                RelayCircuit::Closed if relay.last_connect.is_none() => "Not used yet",
                RelayCircuit::Closed if preferred => "It is tried first.",
                RelayCircuit::Closed => "Ready if the first one fails",
            };
            let state = if preferred { format!("Your choice. {state}") } else { state.into() };
            let same = facts.relays.iter().filter(|other| other.host == relay.host).count() > 1;
            let shown = if same { format!("{}:{}", relay.host, relay.port) } else { relay.host.clone() };
            let speed = relay.last_latency.map(|ms| div().flex_none().min_w(px(52.)).text_right().text_color(theme.muted).child(format!("{ms} ms")));
            let failing = !matches!(relay.circuit_state, RelayCircuit::Closed | RelayCircuit::HalfOpen) || relay.consecutive_failures > 0;
            let (id, host, connected) = (relay.id.clone(), shown.clone(), relay.is_connected);
            let more = tool(format!("More for {shown}"), icon::actions::outlined::MORE, theme, window, cx).on_click(cx.listener(move |this, event, window, cx| {
                this.relay_menu(event, id.clone(), host.clone(), [connected, failing && !connected, preferred], window, cx);
            }));
            match wide < 520. {
                true => div().py(px(10.)).child(row(shown, state, theme))
                    .child(div().flex().items_center().gap(px(10.)).child(bars(relay, theme)).children(speed).child(more))
                    .into_any_element(),
                false => row(shown, state, theme).child(bars(relay, theme)).children(speed).child(more).into_any_element(),
            }
        });
        let relays: Vec<_> = relays.collect();
        let mut parts = vec![
            self.travel(facts, wide, theme),
            section("Your internet address", ways, "People you only share a group with never connect to you directly.", theme).into_any_element(),
        ];
        if !relays.is_empty() {
            parts.push(section("Relays", relays, "Relays pass along sealed messages. They can't open them.", theme).into_any_element());
        }
        parts
    }

    fn general(&self, facts: &Facts, wide: f32, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut rows = vec![];
        if let Some(this) = facts.devices.iter().find(|device| device.this) {
            let (id, name) = (this.id, this.name.clone());
            let rename = facts.main.then(|| {
                small("Rename this computer", "Rename", false, theme, window, cx)
                    .on_click(cx.listener(move |this, _, window, cx| this.ask_name(id, name.clone(), window, cx)))
            });
            let note = if facts.main { "Your other devices show it by this name." } else { "Your main device can change this name." };
            rows.push(row(this.name.clone(), note, theme).children(rename).into_any_element());
        }
        if let Some(on) = crate::AtLogin::get(cx) {
            let login = switch("Open at login", "In the background, so that messages keep coming.", on, theme, window, cx);
            rows.push(login.on_click(|_, window, cx| window.dispatch_action(Box::new(crate::OpenAtLogin), cx)).into_any_element());
        }
        let this = cx.weak_entity();
        let at = facts.quality as usize;
        let note = "Until you pick another in a chat.";
        let quality = segments("Default send quality", &["Standard", "High", "Files"], at, 84., window, cx, move |at, window, cx| {
            let quality = [Quality::Standard, Quality::High, Quality::File][at.min(2)];
            this.update(cx, |this, cx| this.change(|facts| facts.quality = quality, async move { quality.remember() }, window, cx)).ok();
        });
        let quality = match wide < 520. {
            true => div().py(px(10.)).child(row("Default send quality", note, theme)).child(quality).into_any_element(),
            false => row("Default send quality", note, theme).child(quality).into_any_element(),
        };
        vec![
            section("", rows, "", theme).into_any_element(),
            section("Photos and files", vec![quality], "", theme).into_any_element(),
        ]
    }

    fn notifications(&self, facts: &Facts, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let all = facts.notices[0];
        let mut line = |i: usize| {
            let ((title, note), on) = (NOTICES[i], facts.notices[i]);
            let line = switch(title, note, on, theme, window, cx).on_click(cx.listener(move |this, _, window, cx| {
                this.change(|facts| facts.notices[i] = !on, async move { set_notice(i, !on) }, window, cx);
            }));
            line.into_any_element()
        };
        let first = vec![line(0)];
        let about = vec![line(1), line(2), line(3)];
        let words = vec![line(4)];
        let shown = glide("notices", if all { 1. } else { 0.45 }, Motion::smooth, 0.3, window, cx);
        vec![
            section("", first, "", theme).into_any_element(),
            section("Tell me about", about, "", theme).opacity(shown).into_any_element(),
            section("What it shows", words, "Muted chats stay quiet either way.", theme).opacity(shown).into_any_element(),
        ]
    }

    fn appearance(&self, wide: f32, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let look = Look::get();
        let [light, dark] = Theme::both();
        let each = (((wide - 32.) - 24.) / 3.).min(200.);
        let themes = [("System", None, [light, dark]), ("Light", Some(false), [light; 2]), ("Dark", Some(true), [dark; 2])];
        let themes = themes.map(|(title, dark, halves)| {
            let (ring, on) = (focus(title, window, cx), look.dark == dark);
            let near = glide(title, on as u8 as f32, Motion::smooth, 0.3, window, cx).clamp(0., 1.);
            let (accent, quiet, edge) = (theme.accent_fill, theme.divider, ring.clone());
            let frame = surface(18., move |_, window| (clear(accent), mix(mix(quiet, accent, near), theme.text, focused(&edge, window))));
            let inner = div().absolute().top(px(4.)).left(px(4.)).right(px(4.)).bottom(px(4.)).child(small_window(halves).size_full());
            div()
                .id(title)
                .role(Role::RadioButton)
                .aria_label(format!("{title} theme"))
                .aria_selected(on)
                .aria_toggled(on.into())
                .track_focus(&ring)
                .w(px(each))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.))
                .cursor_pointer()
                .child(div().relative().w_full().h(px(88.)).child(frame).child(inner))
                .child(div().text_size(px(13.)).text_color(mix(theme.muted, theme.text, near)).child(title))
                .on_click(cx.listener(move |_, _, window, cx| look::set(Look { dark, ..Look::get() }, window, cx)))
        });
        let themes = div().py(px(16.)).flex().gap(px(12.)).children(themes).into_any_element();
        vec![
            section("Theme", vec![themes], "", theme).into_any_element(),
            section("Color", self.colors(wide, theme, window, cx), "", theme).into_any_element(),
            section("Text size in chats", vec![text_size(theme, window, cx)], "", theme).into_any_element(),
        ]
    }

    fn colors(&self, wide: f32, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        const NAMES: [&str; 8] = ["Blue", "Teal", "Green", "Yellow", "Orange", "Red", "Pink", "Purple"];
        let (look, colors) = (Look::get(), look::colors());
        let own = !colors.contains(&look.color);
        let mut swatch = |name: &'static str, color: Rgba, on: bool| {
            let ring = focus(name, window, cx);
            let near = glide(name, on as u8 as f32, Motion::bouncy, 0.35, window, cx);
            let (edge, text) = (ring.clone(), theme.text);
            let inner = 30. - 8. * near;
            div()
                .id(name)
                .role(Role::RadioButton)
                .aria_label(name)
                .aria_selected(on)
                .aria_toggled(on.into())
                .track_focus(&ring)
                .relative()
                .size(px(34.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .child(surface(f32::from(avatar_radius(px(34.))), move |_, window| {
                    (clear(text), mix(clear(text), text, near.clamp(0., 1.).max(focused(&edge, window) * 0.5)))
                }))
                .child(div().relative().size(px(inner)).child(surface(f32::from(avatar_radius(px(inner))), move |_, _| (color, clear(color)))))
        };
        let given: Vec<_> = colors.into_iter().zip(NAMES).map(|(color, name)| swatch(name, color.unwrap_or(BLUE), look.color == color)).collect();
        let shown = look.color.filter(|_| own).unwrap_or(theme.card_high);
        let ink = if own { gpui::rgb(0xFFFFFF) } else { theme.text };
        let pen = div().absolute().size_full().flex().items_center().justify_center().child(symbol(icon::actions::outlined::EDIT, 15., ink));
        let pen = swatch("Your own color", shown, own).child(pen).on_click(cx.listener(|this, _, _, cx| {
            this.mixing = !this.mixing;
            cx.notify();
        }));
        let given = given.into_iter().zip(colors).map(|(swatch, color)| {
            swatch.on_click(cx.listener(move |this, _, window, cx| {
                this.mixing = false;
                look::set(Look { color, ..Look::get() }, window, cx);
            }))
        });
        let all: Vec<_> = given.chain([pen]).collect();
        let mut rows = vec![div().py(px(14.)).flex().flex_wrap().gap(px(if wide < 440. { 7. } else { 12. })).children(all).into_any_element()];
        if self.mixing || own {
            let at = look.color.map_or(0.72, ui::hue_of);
            let hue = slider("Hue", at, 120., Some(ui::hue), window, cx, |at, done, _, cx| {
                // Both ends are the same red, and the knob would jump between them.
                look::try_out(Look { color: Some(ui::hue(at.clamp(0.005, 0.995))), ..Look::get() }, cx);
                if done {
                    look::keep(cx);
                }
            });
            rows.push(div().py(px(12.)).child(hue).into_any_element());
        }
        rows
    }

    fn about(&self, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut link = |title: &'static str, note: &'static str, label: &'static str, url: String| {
            let open = small(format!("{label}: {title}"), label, false, theme, window, cx).on_click(move |_, _, cx: &mut App| cx.open_url(&url));
            row(title, note, theme).child(open).into_any_element()
        };
        let source = link("Source code", "Everything that runs here can be read and checked.", "Open", SOURCE.into());
        let license = link("License", "AGPL-3.0. Anyone can use it, change it and pass it on.", "Read", format!("{SOURCE}/blob/main/LICENSE"));
        let version = concat!("Version ", env!("CARGO_PKG_VERSION"), ". Looks for a newer one every half hour.");
        let update = Update::get(cx).read(cx);
        let (newer, ready, early) = (update.version.clone(), update.page.is_none(), update.early);
        let newer = newer.map(|newer| match ready {
            true => {
                let restart = small("Restart to use the new version", "Restart", false, theme, window, cx).on_click(|_, _, cx: &mut App| cx.restart());
                row(format!("Version {newer} is ready"), "It also starts by itself the next time you open Promtuz.", theme).child(restart).into_any_element()
            },
            false => {
                let get = small("Download the new version", "Download", false, theme, window, cx).on_click(|_, _, cx: &mut App| Update::open_page(cx));
                row(format!("Version {newer} is out"), "Your chats stay when you install it.", theme).child(get).into_any_element()
            },
        });
        let early = cfg!(target_os = "macos").then(|| {
            let line = switch("Get new versions early", "Before everyone else, to try them out. They can have more bugs.", early, theme, window, cx);
            line.on_click(move |_, _, cx| Update::set_early(!early, cx)).into_any_element()
        });
        let others = session::update::licenses().map(|file| {
            let read = small("Read: Open source licenses", "Read", false, theme, window, cx).on_click(move |_, _, cx: &mut App| cx.open_with_system(&file));
            row("Open source licenses", "The work of others that Promtuz is built with.", theme).child(read).into_any_element()
        });
        let head = div().py(px(16.)).flex().items_center().gap(px(16.)).child(gpui::img(ui::LOGO).w(px(40.)).h(px(42.)));
        let head = head.child(row("Promtuz", version, theme).flex_1());
        vec![section("", [Some(head.into_any_element()), newer, early, Some(source), Some(license), others].into_iter().flatten().collect(), "", theme).into_any_element()]
    }
}

fn is_ready(relay: &RelayStat) -> bool {
    !relay.is_connected && relay.last_connect.is_some() && relay.consecutive_failures == 0
        && matches!(relay.circuit_state, RelayCircuit::Closed)
}

fn seconds(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// How long the last messages took to get there and back, the newest on the right.
fn bars(relay: &RelayStat, theme: Theme) -> Div {
    let samples = &relay.latency_samples[relay.latency_samples.len().saturating_sub(8)..];
    let most = samples.iter().copied().max().unwrap_or(1).max(1) as f32;
    let color = if relay.is_connected { theme.accent_fill } else { theme.muted };
    let bars = samples.iter().map(|&ms| div().w(px(4.)).h(px(5. + 15. * ms as f32 / most)).rounded(px(2.)).bg(color));
    div().h(px(20.)).flex().flex_none().items_end().gap(px(3.)).children(bars)
}

/// The app in small, its left half in one theme and its right in the other.
fn small_window(themes: [Theme; 2]) -> gpui::Canvas<()> {
    canvas(|_, _, _| (), move |bounds, _, window, _| {
        let whole = themes[0].text == themes[1].text;
        let halves = if whole { &themes[..1] } else { &themes[..] };
        let wide = bounds.size.width / halves.len() as f32;
        let mut paint = |x: Pixels, y: f32, w: Pixels, h: Pixels, radii: [f32; 4], color: Rgba| {
            let shape = Bounds::new(bounds.origin + point(x, px(y)), size(w, h));
            Squircle::uneven(shape, radii).fill(color, window);
        };
        for (i, theme) in halves.iter().enumerate() {
            let (left, tall) = (wide * i as f32, bounds.size.height);
            let [first, last] = [i == 0, i + 1 == halves.len()].map(|at| if at { 14. } else { 0. });
            let list = (wide * 0.26).round();
            paint(left, 0., list, tall, [0., 0., first, first], theme.card);
            paint(left + list, 0., wide - list, tall, [last, last, 0., 0.], theme.wallpaper);
            paint(left + list + px(9.), 17., wide * 0.34, px(15.), [6.; 4], theme.bubble_in);
            paint(left + wide * 0.64 - px(9.), 42., wide * 0.36, px(15.), [6.; 4], theme.bubble_out);
        }
    })
}

fn text_size(theme: Theme, window: &mut Window, cx: &mut App) -> AnyElement {
    let scale = ui::text_scale();
    let (font, line) = ((28. * scale).round() / 2., (20. * scale).round());
    let bubble = |text: &'static str, fill: Rgba, ink: Rgba| {
        let back = surface(16., move |_, _| (fill, clear(fill)));
        div().relative().px(px(12.)).py(px(7.)).child(back).child(div().relative().text_size(px(font)).line_height(px(line)).text_color(ink).child(text))
    };
    let wall = theme.wallpaper;
    let chat = div()
        .relative()
        .h(px(140.))
        .p(px(12.))
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(8.))
        .overflow_hidden()
        .child(surface(14., move |_, _| (wall, clear(wall))))
        .child(div().flex().child(bubble("Should we bring anything?", theme.bubble_in, theme.text)))
        .child(div().flex().justify_end().child(bubble("I'll get bread and coffee", theme.bubble_out, theme.on_bubble_out)));
    let at = (scale - SCALE.0) / (SCALE.1 - SCALE.0);
    let size = slider("Text size", at, SCALE.2, None, window, cx, |at, done, _, cx| {
        look::try_out(Look { scale: ((SCALE.0 + at * (SCALE.1 - SCALE.0)) * 20.).round() / 20., ..Look::get() }, cx);
        if done {
            look::keep(cx);
        }
    });
    let letter = |side: f32| div().flex_none().text_size(px(side)).text_color(theme.muted).child("A");
    let bar = div().mt(px(10.)).flex().items_center().gap(px(10.));
    let bar = bar.child(letter(12.)).child(size.flex_1()).child(letter(19.));
    let bar = bar.child(div().flex_none().w(px(42.)).text_right().text_color(theme.muted).child(format!("{:.0}%", scale * 100.)));
    div().py(px(14.)).child(chat).child(bar).into_any_element()
}
