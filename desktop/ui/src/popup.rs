//! What opens above a screen and takes the keyboard until it closes: a menu, a dialog.

use std::time::Instant;

use gpui::AnyElement;
use gpui::App;
use gpui::Context;
use gpui::DismissEvent;
use gpui::Div;
use gpui::EventEmitter;
use gpui::FocusHandle;
use gpui::FontWeight;
use gpui::KeyDownEvent;
use gpui::Pixels;
use gpui::Point;
use gpui::Render;
use gpui::Role;
use gpui::SharedString;
use gpui::Stateful;
use gpui::Window;
use gpui::anchored;
use gpui::black;
use gpui::deferred;
use gpui::div;
use gpui::prelude::*;
use gpui::px;
use gpui::svg;

use crate::FocusNext;
use crate::FocusPrevious;
use crate::Motion;
use crate::Theme;
use crate::clear;
use crate::focused;
use crate::frame_time;
use crate::mix;
use crate::surface;

type Run = Box<dyn FnOnce(&mut Window, &mut App)>;

pub struct Choice {
    /// Menus only.
    icon:   Option<&'static str>,
    label:  &'static str,
    danger: bool,
    /// An emoji, in the row above a menu's items. `Some(true)` for one that is already given.
    emoji:  Option<bool>,
    /// How big an emoji is under the pointer.
    grown:  Motion,
    run:    Option<Run>,
}

impl Choice {
    pub fn new(label: &'static str, run: impl FnOnce(&mut Window, &mut App) + 'static) -> Self {
        Self { icon: None, label, danger: false, emoji: None, grown: Motion::new(0., 600., 22.), run: Some(Box::new(run)) }
    }

    pub fn icon(self, path: &'static str) -> Self {
        Self { icon: Some(path), ..self }
    }

    /// Before all that aren't.
    pub fn emoji(self, given: bool) -> Self {
        Self { emoji: Some(given), ..self }
    }

    pub fn danger(self) -> Self {
        Self { danger: true, ..self }
    }
}

enum Kind {
    Menu(Point<Pixels>),
    /// `focus` is the buttons', in the order of the choices.
    Dialog { title: SharedString, text: SharedString, focus: Vec<FocusHandle> },
}

/// Emits `DismissEvent` once it has faded out; drop it then.
pub struct Popup {
    kind:    Kind,
    choices: Vec<Choice>,
    /// The menu item under the pointer or the arrow keys.
    picked:  Option<usize>,
    focus:   FocusHandle,
    /// Gets the keyboard back.
    before:  Option<FocusHandle>,
    closing: bool,
    shown:   Motion,
    drawn:   Option<Instant>,
}

impl EventEmitter<DismissEvent> for Popup {}

impl Popup {
    pub fn menu(at: Point<Pixels>, choices: Vec<Choice>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new(Kind::Menu(at), choices, window, cx)
    }

    /// The first choice is the safe one: Enter takes it, and Escape only closes.
    pub fn dialog(
        title: impl Into<SharedString>, text: impl Into<SharedString>, choices: Vec<Choice>, window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = choices.iter().map(|_| cx.focus_handle()).collect();
        Self::new(Kind::Dialog { title: title.into(), text: text.into(), focus }, choices, window, cx)
    }

    fn new(kind: Kind, choices: Vec<Choice>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let before = window.focused(cx);
        let focus = cx.focus_handle();
        match &kind {
            Kind::Dialog { focus, .. } if !focus.is_empty() => focus[0].focus(window, cx),
            _ => focus.focus(window, cx),
        }
        Self { kind, choices, picked: None, focus, before, closing: false, shown: Motion::new(0., 700., 48.), drawn: None }
    }

    /// Gives the keyboard back at once and fades out. Do this before opening another.
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::replace(&mut self.closing, true) {
            if let Some(before) = self.before.take() {
                before.focus(window, cx);
            }
            cx.notify();
        }
    }

    fn choose(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.closing {
            return;
        }
        let Some(run) = self.choices[index].run.take() else { return };
        self.close(window, cx);
        // Later, so that what it opens finds the keyboard already given back.
        window.defer(cx, move |window, cx| run(window, cx));
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.choices.len();
        let menu = matches!(self.kind, Kind::Menu(_));
        let emoji = self.choices.iter().filter(|it| it.emoji.is_some()).count();
        match event.keystroke.key.as_str() {
            "escape" => self.close(window, cx),
            "right" | "left" if menu => {
                if self.picked.map_or(emoji > 0, |at| at < emoji) {
                    let by = if event.keystroke.key == "right" { 1 } else { emoji - 1 };
                    self.picked = Some(self.picked.map_or(0, |at| (at + by) % emoji));
                }
            },
            // The row of emoji counts as one item.
            "down" if menu => self.picked = Some(self.picked.map_or(0, |at| if at < emoji { emoji } else { (at + 1) % count })),
            "up" if menu => self.picked = Some(self.picked.map_or(count - 1, |at| match at {
                at if at < emoji || at == 0 => count - 1,
                at if at == emoji => 0,
                at => at - 1,
            })),
            "enter" | "space" if menu => {
                if let Some(at) = self.picked {
                    self.choose(at, window, cx);
                }
            },
            "left" => self.next_button(count - 1, window, cx),
            "right" => self.next_button(1, window, cx),
            _ => {},
        }
        // The screen behind has keys of its own.
        cx.stop_propagation();
        cx.notify();
    }

    fn next_button(&self, by: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Kind::Dialog { focus, .. } = &self.kind {
            let at = focus.iter().position(|focus| focus.is_focused(window));
            focus[at.map_or(0, |at| (at + by) % focus.len())].focus(window, cx);
        }
    }

    /// A row of emoji, if there are any, above the items.
    fn items(&self, shown: f32, theme: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let item = |(i, choice): (usize, &Choice)| {
            let (over, picked) = (theme.card_high, self.picked == Some(i));
            let color = if choice.danger { theme.danger } else { theme.text };
            let item = div().id(choice.label).role(Role::MenuItem).aria_label(choice.label).aria_selected(picked).relative();
            let item = match choice.emoji {
                Some(given) => {
                    let (grown, side) = (choice.grown.get(), px(38.));
                    // One after another they jump up into their places.
                    let late = (1. - shown) * (i as f32 + 1.) * 5.;
                    let back = surface(12., move |_, _| (if given { over } else { clear(over) }, clear(over)));
                    let face = div().relative().top(px(late - grown * 3.)).text_size(crate::half(22. + grown * 7.)).line_height(side);
                    item.size(side).flex().justify_center().child(back).child(face.child(choice.label))
                },
                None => item
                    .h(px(34.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .text_color(color)
                    .child(surface(10., move |_, _| (if picked { over } else { clear(over) }, clear(over))))
                    .children(choice.icon.map(|path| svg().path(path).size(px(18.)).flex_none().text_color(color)))
                    .child(div().relative().child(choice.label)),
            };
            item
                .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                    if *over {
                        this.picked = Some(i);
                    } else if this.picked == Some(i) {
                        this.picked = None;
                    }
                    cx.notify();
                }))
                .on_click(cx.listener(move |this, _, window, cx| this.choose(i, window, cx)))
        };
        let (emoji, rest): (Vec<_>, Vec<_>) = self.choices.iter().enumerate().partition(|(_, choice)| choice.emoji.is_some());
        let row = (!emoji.is_empty()).then(|| div().relative().flex().gap(px(2.)).mb(px(4.)).children(emoji.into_iter().map(item)));
        row.map(IntoElement::into_any_element).into_iter().chain(rest.into_iter().map(|it| item(it).into_any_element())).collect()
    }

    fn buttons(&self, focus: &[FocusHandle], theme: &Theme, cx: &mut Context<Self>) -> Vec<Stateful<Div>> {
        let button = |((i, choice), focus): ((usize, &Choice), &FocusHandle)| {
            let (fill, over, accent) = (theme.card_high, theme.divider, theme.accent);
            let ring = focus.clone();
            div()
                .id(choice.label)
                .role(Role::Button)
                .aria_label(choice.label)
                .track_focus(focus)
                .relative()
                .h(px(36.))
                .px(px(16.))
                .flex()
                .items_center()
                .font_weight(FontWeight::MEDIUM)
                .text_color(if choice.danger { theme.danger } else { theme.text })
                .cursor_pointer()
                .hover(|style| style)
                .child(surface(14., move |hovered, window| {
                    (if hovered { over } else { fill }, mix(clear(accent), accent, focused(&ring, window)))
                }))
                .child(div().relative().child(choice.label))
                .on_click(cx.listener(move |this, _, window, cx| this.choose(i, window, cx)))
        };
        self.choices.iter().enumerate().zip(focus).map(button).collect()
    }
}

impl Render for Popup {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dt = frame_time(self.drawn, cx);
        let mut moving = self.shown.step(!self.closing as u8 as f32, dt);
        for (i, choice) in self.choices.iter_mut().enumerate() {
            moving |= choice.grown.step((self.picked == Some(i)) as u8 as f32, dt);
        }
        self.drawn = moving.then(|| cx.background_executor().now());
        if moving {
            window.request_animation_frame();
        } else if self.closing {
            cx.emit(DismissEvent);
        }
        let theme = Theme::of(window);
        let shown = self.shown.get().clamp(0., 1.);
        let (card, edge) = (theme.card, theme.divider);
        let viewport = window.viewport_size();
        let page = div()
            .id("popup")
            .track_focus(&self.focus)
            .w(viewport.width)
            .h(viewport.height)
            .text_size(px(14.))
            .line_height(px(20.))
            .text_color(theme.text)
            .on_key_down(cx.listener(Self::key))
            .on_action(cx.listener(|this, _: &FocusNext, window, cx| this.next_button(1, window, cx)))
            .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| {
                this.next_button(this.choices.len() - 1, window, cx);
            }));
        // Clicks go through one that is on its way out.
        let page = if self.closing { page } else { page.occlude() };
        let page = page.on_any_mouse_down(cx.listener(|this, _, window, cx| {
            // The page would take the keyboard that this gives back.
            window.prevent_default();
            this.close(window, cx);
        }));
        let content = match &self.kind {
            Kind::Menu(at) => {
                let card = div()
                    .id("menu")
                    .role(Role::Menu)
                    .relative()
                    .top(px((1. - shown) * -6.))
                    .opacity(shown)
                    .min_w(px(190.))
                    .p(px(6.))
                    .occlude()
                    .child(surface(18., move |_, _| (card, edge)))
                    .children(self.items(shown, theme, cx));
                page.child(anchored().position(*at).child(card))
            },
            Kind::Dialog { title, text, focus } => {
                let card = div()
                    .id("dialog")
                    .role(Role::AlertDialog)
                    .aria_label(title.clone())
                    .aria_description(text.clone())
                    .relative()
                    .top(px((1. - shown) * 10.))
                    .opacity(shown)
                    .w(px(340.))
                    .p(px(20.))
                    .occlude()
                    .child(surface(22., move |_, _| (card, edge)))
                    .child(div().relative().text_size(px(17.)).line_height(px(24.)).font_weight(FontWeight::SEMIBOLD).child(title.clone()))
                    .child(div().relative().mt(px(6.)).text_color(theme.muted).child(text.clone()))
                    .child(div().relative().mt(px(20.)).flex().flex_wrap().justify_end().gap(px(8.)).children(self.buttons(focus, theme, cx)));
                page.flex().items_center().justify_center().bg(black().opacity(0.36 * shown)).child(card)
            },
        };
        deferred(anchored().position(Point::default()).child(content)).with_priority(1)
    }
}

/// For `tooltip` on elements whose name doesn't show.
pub struct Tooltip(pub SharedString);

impl Render for Tooltip {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(window);
        let (card, edge) = (theme.card, theme.divider);
        div()
            .relative()
            .max_w(px(280.))
            .px(px(10.))
            .py(px(5.))
            .text_size(px(13.))
            .line_height(px(18.))
            .text_color(theme.text)
            .child(surface(10., move |_, _| (card, edge)))
            .child(div().relative().truncate().child(self.0.clone()))
    }
}
