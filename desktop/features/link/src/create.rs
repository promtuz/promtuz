//! The page for someone without an account: their name, which the code's blocks spell.

use std::path::PathBuf;

use gpui::KeyDownEvent;

use super::*;
use crate::phrase::Unseen;

#[cfg(target_os = "macos")]
const LINK: &str = "Link this Mac";
pub const TITLE: &str = "Create your account";
#[cfg(not(target_os = "macos"))]
const LINK: &str = "Link this computer";
#[cfg(target_os = "macos")]
pub const LINE: &str = "It lives on this Mac. No phone number needed.";
#[cfg(not(target_os = "macos"))]
pub const LINE: &str = "It lives on this computer. No phone number needed.";
#[cfg(target_os = "macos")]
const SAVE: &str = "Save your recovery phrase now. It's the only way back in if you lose this Mac.";
#[cfg(not(target_os = "macos"))]
const SAVE: &str = "Save your recovery phrase now. It's the only way back in if you lose this computer.";

/// The page's own state.
pub struct Create {
    pub name:    Entity<TextField>,
    /// The way here, the button, and the way back.
    pub focus:   [FocusHandle; 3],
    /// The way to the recovery phrase.
    pub restore: FocusHandle,
    /// 0 is the code's page, 1 this one, 2 the recovery phrase's.
    pub shown:   Motion,
    /// Said when the button is pressed without a name.
    pub empty:   bool,
    /// Initials, in blocks.
    pub sign:    Option<Vec<f32>>,
    initials:    Option<String>,
    drawing:     Task<()>,

    /// The recovery phrase's page, which has the name in common.
    pub restoring: bool,
    pub phrase:    Entity<TextField>,
    /// How many of its words are recovery words.
    pub known:     usize,
    pub whole:     bool,
    pub wrong:     SharedString,
    pub read:      SharedString,
    pub unseen:    Option<Unseen>,
    pub popup:     Option<Entity<Popup>>,
    /// A backup file dropped on the window.
    pub dropped:   Option<PathBuf>,
    /// While a backup is being chosen or read.
    pub opening:   Option<Task<()>>,
}

impl Create {
    pub fn new(window: &mut Window, cx: &mut Context<LinkScreen>) -> Self {
        let name = cx.new(|cx| TextField::new("Your name", NAME_CHARS, window, cx));
        cx.observe(&name, |this, _, cx| this.spell(cx)).detach();
        cx.subscribe_in(&name, window, |this, name, event, window, cx| match event {
            FieldEvent::Submit if name.focus_handle(cx).is_focused(window) => this.create(window, cx),
            FieldEvent::Cancel => this.go_back(window, cx),
            FieldEvent::Submit | FieldEvent::Paste(_) => {},
        })
        .detach();
        let phrase = phrase::field(window, cx);
        Self {
            name,
            focus: [0; 3].map(|_| cx.focus_handle().tab_stop(true)),
            restore: cx.focus_handle().tab_stop(true),
            shown: Motion::new(0., 220., 27.),
            empty: false,
            sign: None,
            initials: None,
            drawing: Task::ready(()),
            restoring: false,
            phrase,
            known: 0,
            whole: false,
            wrong: SharedString::default(),
            read: SharedString::default(),
            unseen: None,
            popup: None,
            dropped: None,
            opening: None,
        }
    }
}

impl LinkScreen {
    fn start_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.linking.read(cx).stage, Stage::GettingCode | Stage::Offline | Stage::Code(_)) {
            return;
        }
        self.finish_editing(false, window, cx);
        self.linking.update(cx, Linking::start_new);
        self.create.name.focus_handle(cx).focus(window, cx);
        self.spell(cx);
    }

    fn back_to_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.linking.read(cx).stage != Stage::Naming {
            return;
        }
        self.linking.update(cx, Linking::back_to_code);
        self.create.focus[0].focus(window, cx);
        self.create.empty = false;
    }

    /// One page back.
    fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.create.restoring {
            true => self.back_to_new(window, cx),
            false => self.back_to_code(window, cx),
        }
    }

    pub(crate) fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.linking.read(cx).stage != Stage::Naming || self.create.opening.is_some() {
            return;
        }
        if self.create.restoring && !self.is_whole(window, cx) {
            return;
        }
        // What was wrong with the last try.
        self.create.wrong = SharedString::default();
        self.linking.update(cx, |linking, _| linking.failed = false);
        let Some(name) = self.typed_name(window, cx) else { return };
        if self.create.restoring {
            return self.ask_backup(window, cx);
        }
        // What is typed from here on wouldn't count.
        window.blur(cx);
        self.linking.update(cx, |linking, cx| linking.create(name, None, cx));
    }

    pub(crate) fn typed_name(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<String> {
        let name = self.create.name.read(cx).text().trim().to_string();
        self.create.empty = name.is_empty();
        if name.is_empty() {
            self.create.name.focus_handle(cx).focus(window, cx);
        }
        cx.notify();
        (!name.is_empty()).then_some(name)
    }

    /// Draws the initials when they changed, or how much of the phrase is there.
    pub(crate) fn spell(&mut self, cx: &mut Context<Self>) {
        let initials = initials(self.create.name.read(cx).text());
        self.create.empty &= initials.is_empty();
        let initials = if self.create.restoring && !self.create.whole { self.create.known.to_string() } else { initials };
        if self.create.initials.as_ref() == Some(&initials) {
            return;
        }
        self.create.initials = Some(initials.clone());
        let svg = cx.svg_renderer();
        let sign = cx.background_spawn(async move { sign(&initials, &svg) });
        self.create.drawing = cx.spawn(async move |this, cx| {
            // Some characters have no picture. The last one stays then.
            if let Some(sign) = sign.await {
                this.update(cx, |this, cx| {
                    this.create.sign = Some(sign);
                    cx.notify();
                })
                .ok();
            }
        });
    }

    pub(crate) fn way_here(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let link = text_button("Create an account", &self.create.focus[0], theme);
        beside("New to Promtuz?", theme).child(link.on_click(cx.listener(|this, _, window, cx| this.start_new(window, cx))))
    }

    fn form(&self, restoring: bool, page: Leaving, centred: bool, theme: &'static Theme, cx: &mut Context<Self>) -> Div {
        let field = self.create.name.clone();
        let focus = field.focus_handle(cx);
        let hint = field.read(cx).text().is_empty().then(|| div().absolute().left(px(15.)).text_color(theme.muted).child("Your name"));
        let name = div()
            .id("your-name")
            .relative()
            .h(px(44.))
            .px(px(15.))
            .flex()
            .items_center()
            .child(surface(16., move |_, window| {
                let edge = if focus.is_focused(window) { theme.accent } else { theme.divider };
                (theme.card, edge)
            }))
            .children(hint)
            .child(div().relative().flex_1().min_w_0().child(field.clone()))
            .on_click(move |_, window, cx| field.focus_handle(cx).focus(window, cx));
        let create = button(if restoring { "Continue" } else { "Create account" }, true, &self.create.focus[1], theme);
        let create = create.on_click(cx.listener(|this, _, window, cx| this.create(window, cx)));
        let line = || div().flex().when(centred, |line| line.justify_center());
        let ways = match restoring {
            true => {
                let new = text_button("Create an account", &self.create.focus[2], theme);
                line().child(beside("New to Promtuz?", theme).child(new.on_click(cx.listener(|this, _, window, cx| this.back_to_new(window, cx)))))
            },
            false => {
                let back = text_button(LINK, &self.create.focus[2], theme);
                let back = back.on_click(cx.listener(|this, _, window, cx| this.back_to_code(window, cx)));
                let restore = text_button("Restore it", &self.create.restore, theme);
                let restore = restore.on_click(cx.listener(|this, _, window, cx| this.start_restoring(window, cx)));
                div()
                    .child(line().child(beside("Already on your phone?", theme).child(back)))
                    .child(line().mt(px(8.)).child(beside("Have a recovery phrase?", theme).child(restore)))
            },
        };
        div()
            .w(px(COLUMN))
            .flex()
            .flex_col()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.go_back(window, cx);
                }
            }))
            .when(restoring, |form| form.child(page.part(2, div().mb(px(12.)).child(self.phrase(theme, cx)))))
            .child(page.part(2, div().child(name)))
            .child(page.part(3, div().mt(px(12.)).child(create)))
            .child(page.part(4, div().mt(px(24.)).child(ways)))
    }

    pub(crate) fn form_beside(&self, left: f32, restoring: bool, page: Leaving, theme: &'static Theme, cx: &mut Context<Self>) -> Div {
        div()
            .absolute()
            .left(px(left))
            .top_0()
            .bottom(px(20.))
            .flex()
            .flex_col()
            .justify_center()
            .child(page.part(0, div().child(title(if restoring { phrase::TITLE } else { TITLE }, 28.))))
            .child(page.part(1, div().mt(px(6.)).child(self.line(theme, None))))
            .child(div().mt(px(22.)).child(self.form(restoring, page, false, theme, cx)))
    }

    pub(crate) fn form_below(&self, top: f32, restoring: bool, page: Leaving, theme: &'static Theme, cx: &mut Context<Self>) -> Div {
        div().absolute().left_0().right_0().top(px(top + 16.)).flex().justify_center().child(self.form(restoring, page, true, theme, cx))
    }
}

impl LinkScreen {
    /// What a new account's owner should do first. Nothing for one who came back.
    pub(crate) fn welcome(&self, theme: &'static Theme, cx: &mut Context<Self>) -> (Div, Option<Div>) {
        let words = div().w(px(COLUMN)).text_center().text_color(theme.muted);
        if self.create.restoring {
            if !self.linking.read(cx).failed {
                return (words.child(phrase::BACK), None);
            }
            let open = button("Open Promtuz", true, &self.create.focus[1], theme);
            let open = open.on_click(cx.listener(|this, _, _, cx| this.linking.update(cx, |linking, cx| linking.go_on(false, cx))));
            return (words.child(phrase::LOST), Some(div().w(px(COLUMN)).child(open)));
        }
        let go = |phrase: bool| {
            cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, _, cx| this.linking.update(cx, |linking, cx| linking.go_on(phrase, cx)))
        };
        let later = button("Later", false, &self.create.focus[2], theme).on_click(go(false));
        let show = button("Show the phrase", true, &self.create.focus[1], theme).on_click(go(true));
        (words.child(SAVE), Some(div().w(px(COLUMN)).flex().gap(px(8.)).child(later.flex_1()).child(show.flex_1())))
    }
}

/// Where the blocks are and how big, when nothing fits beside them. `phrase` is 1 on its page.
pub fn place(window: Size<Pixels>, phrase: f32) -> (Point<f32>, f32) {
    let (w, h) = (f32::from(window.width), f32::from(window.height));
    let side = (h - 322. - 62. * phrase).clamp(80., 200.);
    // The heading above takes 96, the form below 188 or 268.
    (point(w / 2., h / 2. - 46. - 40. * phrase), side)
}

pub(crate) fn beside(words: &'static str, theme: &Theme) -> Div {
    div().flex().gap(px(5.)).text_size(px(14.)).line_height(px(20.)).text_color(theme.muted).child(words)
}

fn text_button(words: &'static str, focus: &FocusHandle, theme: &Theme) -> Stateful<Div> {
    let (ring, accent) = (focus.clone(), theme.accent);
    div()
        .id(words)
        .role(Role::Button)
        .aria_label(words)
        .track_focus(focus)
        .relative()
        .cursor_pointer()
        .font_weight(FontWeight::MEDIUM)
        .text_color(accent)
        .hover(|style| style.opacity(0.75))
        .child(words)
        .child(
            canvas(|_, _, _| (), move |bounds, _, window, _| {
                let shape = Squircle::new(bounds.extend(gpui::Edges::all(px(4.))), px(8.));
                shape.stroke(px(2.), mix(clear(accent), accent, focused(&ring, window)), window);
            })
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
}
