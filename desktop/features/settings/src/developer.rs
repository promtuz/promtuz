//! Advanced, and what developer mode adds below it.

use std::sync::atomic::Ordering;

use gpui::AnyElement;
use gpui::Context;
use gpui::Entity;
use gpui::SharedString;
use gpui::Task;
use gpui::Window;
use gpui::div;
use gpui::prelude::*;
use gpui::px;
use session::Session;
use session::developer;
use session::developer::Waiting;
use session::kept;
use session::kept::DEVELOPER;
use session::kept::SHOW_IDS;
use session::settings::Facts;
use session::settings::connect_relay;
use session::settings::set_notice;
use ui::Choice;
use ui::FieldEvent;
use ui::Look;
use ui::TextField;
use ui::Theme;
use ui::field;

use crate::Page;
use crate::Page::*;
use crate::SOON;
use crate::Settings;
use crate::inspect;
use crate::inspect::Inspect;
use crate::inspect::What;
use crate::kit;
use crate::kit::row;
use crate::kit::section;
use crate::kit::small;
use crate::kit::switch;
use crate::kit::way;
use crate::look;
use crate::pages::kept_switch;

#[derive(Clone, Copy)]
enum Try {
    Connect,
    Send,
    Check,
}

pub(crate) struct Tools {
    id:      Entity<TextField>,
    /// What came of looking an id up.
    sought:  SharedString,
    looking: Task<()>,
    /// What came of each `Try`, and whether it is still going.
    tried:   [(SharedString, bool); 3],
    /// How many there are, and the oldest of them.
    waiting: Option<(usize, Vec<Waiting>)>,
    reading: Option<Task<()>>,
}

impl Tools {
    pub fn new(window: &mut Window, cx: &mut Context<Settings>) -> Self {
        let id = cx.new(|cx| TextField::new("Paste a message, chat or device ID", 80, window, cx));
        cx.subscribe_in(&id, window, |this, id, event, window, cx| {
            if matches!(event, FieldEvent::Submit) && gpui::Focusable::focus_handle(id.read(cx), cx).is_focused(window) {
                this.look_up(window, cx);
            }
        })
        .detach();
        Self { id, sought: "".into(), looking: Task::ready(()), tried: Default::default(), waiting: None, reading: None }
    }
}

/// Without the tools there is no way to turn these off.
fn still() {
    for on in [&ui::METER, &ui::SLOW] {
        on.store(false, Ordering::Relaxed);
    }
}

impl Page {
    /// Behind the switch, and nothing to be found while that is off.
    pub(crate) fn is_tool(self) -> bool {
        matches!(self, Developer | Logs | Queue | Sync | Soon)
    }
}

impl Settings {
    pub(crate) fn read_queue(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.page, Developer | Queue) || self.tools.reading.is_some() {
            return;
        }
        let read = cx.background_spawn(async { developer::waiting().ok() });
        self.tools.reading = Some(cx.spawn(async move |this, cx| {
            let waiting = read.await;
            this.update(cx, |this, cx| {
                (this.tools.waiting, this.tools.reading) = (waiting, None);
                cx.notify();
            })
            .ok();
        }));
    }

    fn look_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id: String = self.tools.id.read(cx).text().trim().into();
        if id.is_empty() {
            return;
        }
        let device = self.facts.iter().flat_map(|facts| &facts.devices).find(|device| device.id.to_string() == id);
        if let Some(device) = device {
            self.tools.sought = "".into();
            return self.inspect(What::Device(developer::about_device(device)), window, cx);
        }
        let found = cx.background_spawn({
            let id = id.clone();
            async move { developer::look_up(&id) }
        });
        self.tools.looking = cx.spawn_in(window, async move |this, cx| {
            let found = found.await;
            this.update_in(cx, |this, window, cx| {
                this.tools.sought = match found {
                    Ok(Some(_)) => "".into(),
                    Ok(None) if id.len() < 8 => "At least its first 8 characters are needed.".into(),
                    Ok(None) => "Nothing here has this ID. Chats that are locked aren't searched.".into(),
                    Err(_) => "This couldn't be looked up.".into(),
                };
                if this.tools.sought.is_empty() {
                    this.inspect(What::Id(id), window, cx);
                }
                cx.notify();
            })
            .ok();
        });
    }

    fn inspect(&mut self, what: What, window: &mut Window, cx: &mut Context<Self>) {
        let inspect = cx.new(|cx| Inspect::new(what, cx));
        self.view(inspect, window, cx);
    }

    fn attempt(&mut self, which: Try, cx: &mut Context<Self>) {
        let tried = &mut self.tools.tried[which as usize];
        if std::mem::replace(&mut tried.1, true) {
            return;
        }
        tried.0 = match which {
            Try::Connect => "Connecting…",
            Try::Send => "Sending…",
            Try::Check => "Reading…",
        }
        .into();
        cx.notify();
        let relay = self.facts.as_ref().and_then(|facts| facts.relays.first()).map(|relay| relay.id.clone());
        let act = cx.background_spawn(async move {
            match which {
                Try::Connect => match relay.map(connect_relay) {
                    Some(Ok(())) => "Connecting again.".into(),
                    Some(Err(_)) => "That didn't work.".into(),
                    None => "No relay is known yet.".into(),
                },
                Try::Send => match developer::send_now() {
                    Ok(true) => "On its way again, the oldest first.".into(),
                    Ok(false) => "There is no connection.".into(),
                    Err(_) => "That didn't work.".into(),
                },
                Try::Check => match developer::check() {
                    Ok(wrong) if wrong.is_empty() => "Nothing is wrong with it.".into(),
                    Ok(wrong) => wrong.join("\n"),
                    Err(_) => "It couldn't be read.".to_string(),
                },
            }
        });
        cx.spawn(async move |this, cx| {
            let said = act.await;
            this.update(cx, |this, cx| {
                this.tools.tried[which as usize] = (said.into(), false);
                this.read_queue(cx);
                cx.notify();
            })
        })
        .detach();
    }

    pub(crate) fn advanced(&self, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let note = "Adds the tools below, and \"Inspect\" to the menu of every message.";
        let on = DEVELOPER.is_on();
        let turn = switch("Developer mode", note, on, theme, window, cx).on_click(cx.listener(move |_, _, _, cx| {
            DEVELOPER.set(!on as usize);
            still();
            Session::changed(cx);
            cx.notify();
        }));
        let mut rows = vec![turn.into_any_element()];
        if on {
            let tools = way("Developer tools", "", self.warnings(cx), theme, window, cx);
            rows.push(tools.on_click(cx.listener(|this, _, window, cx| this.enter(Developer, window, cx))).into_any_element());
        }
        let reset = small("Reset settings", "Reset", false, theme, window, cx).on_click(cx.listener(|this, _, window, cx| this.ask_to_reset(window, cx)));
        let note = "How it looks, notifications, chats and this computer. Privacy, chats and keys stay.";
        vec![
            section("Developer", rows, "", theme).into_any_element(),
            section("", vec![row("Reset settings", note, theme).child(reset).into_any_element()], "", theme).into_any_element(),
        ]
    }

    fn ask_to_reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let reset = Choice::new("Reset", move |window, cx| {
            this.update(cx, |this, cx| {
                kept::reset_all();
                still();
                look::set(Look { dark: None, color: None, scale: 1. }, window, cx);
                Session::changed(cx);
                this.change(|facts| facts.notices[..4].fill(true), async { (0..4).try_for_each(|i| set_notice(i, true)) }, window, cx);
            })
            .ok();
        });
        let text = "Everything you chose under Appearance, Notifications, Chats and General goes back to how it was at first. What notifications show, where files are saved, muted chats, privacy, chats and keys stay as they are.";
        self.dialog("Reset settings?", text, vec![Choice::new("Cancel", |_, _| ()), reset.danger()], window, cx);
    }

    fn warnings(&self, cx: &gpui::App) -> String {
        match self.logs.read(cx).today() {
            0 => String::new(),
            1 => "1 warning today".into(),
            n => format!("{n} warnings today"),
        }
    }

    pub(crate) fn developer(&self, facts: &Facts, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let go = small("Look it up", "Look up", false, theme, window, cx).on_click(cx.listener(|this, _, window, cx| this.look_up(window, cx)));
        let sought = Some(self.tools.sought.clone()).filter(|it| !it.is_empty());
        let sought = sought.map(|it| div().mt(px(6.)).px(px(11.)).text_size(px(13.)).line_height(px(18.)).text_color(theme.muted).child(it));
        let id = div().flex().items_center().gap(px(10.)).child(field(&self.tools.id, theme, window, cx).flex_1()).child(go);
        let id = div().py(px(10.)).child(id).children(sought);
        let look = vec![id.into_any_element(), kept_switch("Show IDs in chats", "At the end of what is known about a person or group.", SHOW_IDS, theme, window, cx)];

        let waiting = match self.tools.waiting.as_ref().map(|it| it.0) {
            None => String::new(),
            Some(0) => "Nothing".into(),
            Some(1) => "1 thing".into(),
            Some(n) => format!("{n} things"),
        };
        let sync = match facts.devices.len() {
            _ if facts.devices.iter().any(|it| it.history.is_some()) => "Copying chats".into(),
            0 | 1 => "Only this device".into(),
            n => format!("{n} devices"),
        };
        let now = [("Logs", self.warnings(cx), Logs), ("Waiting to send", waiting, Queue), ("Devices", sync, Sync)].map(|(title, value, page)| {
            let line = way(title, "", value, theme, window, cx);
            line.on_click(cx.listener(move |this, _, window, cx| this.enter(page, window, cx))).into_any_element()
        });

        let again = [
            ("Connect again", "Reconnect", "", Try::Connect),
            ("Send everything that is waiting", "Send now", "", Try::Send),
            ("Check the database", "Check", "Reads every table. Changes nothing.", Try::Check),
        ]
        .map(|(title, label, note, which)| {
            let (said, going) = &self.tools.tried[which as usize];
            let button = small(title, label, false, theme, window, cx).on_click(cx.listener(move |this, _, _, cx| this.attempt(which, cx)));
            let note = if said.is_empty() { note.into() } else { said.clone() };
            row(title, note, theme).child(button.when(*going, |it| it.opacity(0.5))).into_any_element()
        });

        let drawing = [
            ("Show frame time", "How long each picture of the window took to draw.", &ui::METER),
            ("Slow animations down", "Five times. Both end when Promtuz quits.", &ui::SLOW),
        ]
        .map(|(title, note, on)| {
            let line = switch(title, note, on.load(Ordering::Relaxed), theme, window, cx);
            line.on_click(cx.listener(|_, _, _, cx| {
                on.fetch_xor(true, Ordering::Relaxed);
                cx.refresh_windows();
            }))
            .into_any_element()
        });
        let soon = way("Coming soon", "", format!("{} to build", SOON.len()), theme, window, cx).on_click(cx.listener(|this, _, window, cx| this.enter(Soon, window, cx)));
        vec![
            section("Look something up", look, "", theme).into_any_element(),
            section("Right now", now.into(), "", theme).into_any_element(),
            section("Try again", again.into(), "", theme).into_any_element(),
            section("Drawing", drawing.into(), "", theme).into_any_element(),
            section("", vec![soon.into_any_element()], "", theme).into_any_element(),
        ]
    }

    pub(crate) fn queue(&self, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some((count, waiting)) = &self.tools.waiting else { return vec![] };
        let rows: Vec<_> = waiting.iter().enumerate().map(|(i, it)| {
            let to = it.to.as_ref().map_or(String::new(), |to| format!("To {to} · "));
            let tried = match it.tried {
                0 => "Not tried yet".into(),
                1 => "Tried once".into(),
                n => format!("Tried {n} times"),
            };
            let note = format!("{to}{tried} · Since {}", inspect::when(it.since_ms));
            let id: String = it.id.iter().map(|byte| format!("{byte:02x}")).collect();
            let open = (it.kind == "Message").then(|| {
                small(format!("Inspect {i}"), "Inspect", false, theme, window, cx).on_click(cx.listener(move |this, _, window, cx| {
                    this.inspect(What::Id(id.clone()), window, cx);
                }))
            });
            row(it.kind, note, theme).children(open).into_any_element()
        }).collect();
        let rows = if rows.is_empty() { vec![row("Everything was sent", "", theme).into_any_element()] } else { rows };
        let note = if *count > waiting.len() { format!("The oldest {} of {count}.", waiting.len()) } else { String::new() };
        vec![section("", rows, note, theme).into_any_element()]
    }

    pub(crate) fn sync(&self, facts: &Facts, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        facts.devices.iter().map(|device| {
            let (title, known) = developer::about_device(device);
            let lines = inspect::facts(&title, &known, theme, window, cx);
            section(device.name.clone(), vec![div().py(px(8.)).children(lines).into_any_element()], "", theme).into_any_element()
        }).collect()
    }

    pub(crate) fn soon(&self, theme: Theme) -> Vec<AnyElement> {
        let pages = Page::all().filter(|page| SOON.iter().any(|it| it.0 == *page));
        pages.map(|page| {
            let rows = SOON.iter().filter(|it| it.0 == page).map(|it| kit::soon(it.2, it.3, theme).into_any_element());
            section(page.look().1, rows.collect(), "", theme).into_any_element()
        }).collect()
    }
}
