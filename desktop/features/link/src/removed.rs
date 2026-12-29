//! Covers the app once this computer is off its account, and when the app can't open its data.

use gpui::App;
use gpui::Context;
use gpui::DismissEvent;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FocusHandle;
use gpui::SharedString;
use gpui::Task;
use gpui::Window;
use gpui::div;
use gpui::img;
use gpui::prelude::*;
use gpui::px;
use pz::data::device;
use session::erase;
use ui::Choice;
use ui::FocusNext;
use ui::FocusPrevious;
use ui::LOGO;
use ui::Popup;
use ui::Theme;
use ui::button;

#[derive(Clone, PartialEq)]
enum Why {
    /// By the main device, with its name.
    Removed(String),
    /// Restored somewhere else, and whether this was the main device.
    Replaced(bool),
    Broken(SharedString),
}

pub struct Removed {
    why:   Why,
    focus: [FocusHandle; 2],
    popup: Option<Entity<Popup>>,
    busy:  Option<Task<()>>,
}

/// To the chats, which can still be read.
pub struct Look;

impl EventEmitter<Look> for Removed {}

impl Removed {
    /// `None` while this computer is on the account.
    pub fn check(window: &mut Window, cx: &mut App) -> Option<Entity<Self>> {
        let why = match device::removal()?.by {
            Some(name) => Why::Removed(name),
            None => Why::Replaced(device::is_main()),
        };
        Some(cx.new(|cx| Self::with(why, window, cx)))
    }

    pub fn broken(reason: SharedString, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with(Why::Broken(reason), window, cx)
    }

    fn with(why: Why, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = [cx.focus_handle(), cx.focus_handle()];
        focus[0].focus(window, cx);
        Self { why, focus, popup: None, busy: None }
    }

    fn words(&self) -> (&'static str, String, &'static str, Option<&'static str>) {
        match &self.why {
            Why::Removed(name) => {
                let name = if name.trim().is_empty() { "Your main device" } else { name.trim() };
                let text = format!("{name} removed it from your account. Delete its local chats to link it again.");
                ("This computer was removed", text, "Delete local chats", None)
            },
            Why::Replaced(true) => {
                let text = "Your chats are still here, and you can read them. If that wasn't you, take your account back with your recovery phrase.";
                ("Your account was restored on another device", text.into(), "Take it back", Some("View chats"))
            },
            Why::Replaced(false) => {
                let text = "Your chats are still here, and you can read them. Link this computer again to keep using it.";
                ("Your account was restored on another device", text.into(), "Link again", Some("View chats"))
            },
            Why::Broken(reason) => ("Promtuz couldn't start", reason.to_string(), "Try again", Some("Start over")),
        }
    }

    fn first(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        match self.why {
            Why::Removed(_) => {
                let text = "Chats, photos and files stored only on this computer will be lost.";
                self.ask("Delete local chats and files?", text, "Delete", false, window, cx);
            },
            Why::Broken(_) => cx.restart(),
            Why::Replaced(true) => {
                let text = "Promtuz starts over. Restore your account there with your recovery phrase, and your chats and contacts come back. Photos and files that are only on this computer don't.";
                self.ask("Take your account back?", text, "Continue", true, window, cx);
            },
            Why::Replaced(false) => {
                let text = "Promtuz starts over on this computer. Chats that are only here can't be brought back.";
                self.ask("Delete the chats from here?", text, "Delete", false, window, cx);
            },
        }
    }

    fn second(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        if !matches!(self.why, Why::Broken(_)) {
            return cx.emit(Look);
        }
        let text = "This deletes the account and its chats from this computer. To get them back you need another device, or a backup and your recovery phrase.";
        self.ask("Start over?", text, "Delete", false, window, cx);
    }

    fn ask(&mut self, title: &'static str, text: &'static str, label: &'static str, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let go = Choice::new(label, move |window, cx| {
            this.update(cx, |this, cx| this.erase(keep, window, cx)).ok();
        });
        let go = if keep { go } else { go.danger() };
        self.open(title, text.into(), vec![Choice::new("Cancel", |_, _| ()), go], window, cx);
    }

    fn open(&mut self, title: &'static str, text: String, choices: Vec<Choice>, window: &mut Window, cx: &mut Context<Self>) {
        let popup = cx.new(|cx| Popup::dialog(title, text, choices, window, cx));
        cx.subscribe_in(&popup, window, |this, popup, _: &DismissEvent, window, cx| {
            if this.popup.as_ref() == Some(popup) {
                this.popup = None;
                this.focus[0].focus(window, cx);
                cx.notify();
            }
        })
        .detach();
        self.popup = Some(popup);
        cx.notify();
    }

    fn erase(&mut self, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let broken = matches!(self.why, Why::Broken(_));
        let erase = cx.background_spawn(async move { if broken { erase::mark() } else { erase::start_over(keep) } });
        self.busy = Some(cx.spawn_in(window, async move |this, cx| {
            let done = erase.await;
            this.update_in(cx, |this, window, cx| match done {
                Ok(()) => cx.restart(),
                Err(_) => {
                    session::logs::note("starting over failed");
                    this.busy = None;
                    let text = if keep { "Your chats couldn't be saved first, so nothing was deleted." } else { "Nothing was deleted. Check that your disk isn't full." };
                    this.open("That didn't work", text.into(), vec![Choice::new("OK", |_, _| ())], window, cx);
                },
            })
            .ok();
        }));
        cx.notify();
    }

    fn turn(&self, window: &mut Window, cx: &mut App) {
        let next = self.words().3.is_some() && self.focus[0].is_focused(window);
        self.focus[next as usize].focus(window, cx);
    }
}

impl Render for Removed {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(window);
        let (title, text, first, second) = self.words();
        let first = button(first, true, &self.focus[0], theme).on_click(cx.listener(|this, _, window, cx| this.first(window, cx)));
        let second = second.map(|label| {
            button(label, false, &self.focus[1], theme).on_click(cx.listener(|this, _, window, cx| this.second(window, cx)))
        });
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(theme.grouped_page)
            .text_color(theme.text)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .on_action(cx.listener(|this, _: &FocusNext, window, cx| this.turn(window, cx)))
            .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| this.turn(window, cx)))
            .child(
                div()
                    .w_full()
                    .max_w(px(420.))
                    .px(px(24.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(img(LOGO).w(px(72.)).h(px(76.)))
                    .child(div().mt(px(28.)).text_size(px(26.)).line_height(px(32.)).text_center().child(title))
                    .child(div().mt(px(10.)).text_size(px(15.)).line_height(px(22.)).text_center().text_color(theme.muted).child(text))
                    .child(div().mt(px(28.)).w_full().max_w(px(320.)).flex().flex_col().gap(px(10.)).child(first).children(second)),
            )
            .children(self.popup.clone())
    }
}
