//! Comparing keys with someone: a picture and digits that are the same on both sides, if nobody is in between.

use std::f32::consts::TAU;
use std::time::Instant;

use gpui::App;
use gpui::Bounds;
use gpui::ClickEvent;
use gpui::Context;
use gpui::DismissEvent;
use gpui::Div;
use gpui::EventEmitter;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::FontWeight;
use gpui::Pixels;
use gpui::Render;
use gpui::Rgba;
use gpui::Role;
use gpui::SharedString;
use gpui::Window;
use gpui::canvas;
use gpui::div;
use gpui::fill;
use gpui::point;
use gpui::prelude::*;
use gpui::px;
use gpui::size;
use pz::api::profile;
use pz::api::profile::KeyDot;
use pz::api::profile::KeyPicture;
use ui::FocusNext;
use ui::FocusPrevious;
use ui::Popup;
use ui::Theme;
use ui::button;
use ui::frame_time;
use ui::mix;
use ui::noise;

use crate::ChatsScreen;
use crate::chat::Id;

/// From one dot to the next, and of the whole picture.
const PITCH: f32 = 11.;
const SIDE: f32 = 214.;
/// Seconds until every dot is in place, and until the wave has left.
const COMES: f32 = 1.8;
const WAVE: f32 = 1.2;

struct Compare {
    who:     Id,
    name:    SharedString,
    picture: Option<KeyPicture>,
    checked: bool,
    failed:  Option<String>,
    /// Seconds since the dots set off, and since they were found to match.
    clock:   f32,
    wave:    f32,
    drawn:   Option<Instant>,
    focus:   FocusHandle,
    buttons: [FocusHandle; 2],
}

impl EventEmitter<DismissEvent> for Compare {}

impl Focusable for Compare {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// How far a spring that never passes its target is.
fn spring(t: f32, seconds: f32) -> f32 {
    let at = TAU / seconds * t.max(0.);
    1. - (-at).exp() * (1. + at)
}

/// Each colour comes in from its own side.
fn place(i: usize, dot: &KeyDot, clock: f32) -> (f32, f32, f32) {
    let (x, y) = (dot.x as f32 * PITCH, dot.y as f32 * PITCH);
    let from = if dot.lit { -SIDE } else { SIDE } * 0.48;
    let come = spring(clock - 0.1 - 0.45 * (x - from).abs() / SIDE - 0.12 * noise(i, 0), 0.7);
    (from + (x - from) * come, y * (0.55 + 0.45 * come), come)
}

fn paint(dots: &[KeyDot], clock: f32, wave: f32, theme: Theme, bounds: Bounds<Pixels>, window: &mut Window) {
    for (i, dot) in dots.iter().enumerate() {
        let (x, y, come) = place(i, dot, clock);
        let ink = dot.ink as f32 / 255.;
        let far = (dot.x as f32).hypot(dot.y as f32);
        let lit = (-((wave - 0.15 - far * 0.055) / 0.12).powi(2)).exp();
        let side = (2. + 7.8 * ink) * come * (1. + 0.35 * lit);
        let color = mix(if dot.lit { theme.accent } else { theme.text }, theme.success, lit);
        let color = Rgba { a: color.a * (0.26 + 0.74 * (ink * 1.8).min(1.)), ..color };
        let shape = Bounds::centered_at(bounds.center() + point(px(x), px(y)), size(px(side), px(side)));
        window.paint_quad(fill(shape, color).corner_radii(px(side / 2.)));
    }
}

impl Compare {
    fn new(who: Id, name: SharedString, checked: bool, cx: &mut Context<Self>) -> Self {
        let of = who.clone();
        let picture = cx.background_spawn(async { profile::compare_keys(of) });
        cx.spawn(async move |this, cx| {
            let picture = picture.await;
            this.update(cx, |this, cx| {
                match picture {
                    Ok(picture) => this.picture = Some(picture),
                    Err(_) => this.failed = Some("The keys couldn't be read. Try again in a moment.".into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        let buttons = [0; 2].map(|_| cx.focus_handle().tab_stop(true));
        Self { who, name, picture: None, checked, failed: None, clock: 0., wave: WAVE, drawn: None, focus: cx.focus_handle(), buttons }
    }

    fn check(&mut self, checked: bool, cx: &mut Context<Self>) {
        let who = self.who.clone();
        let done = session::run(async move { profile::set_contact_checked(who, checked) });
        cx.spawn(async move |this, cx| {
            let failed = done.await;
            this.update(cx, |this, cx| {
                if failed.is_none() {
                    this.checked = checked;
                    this.wave = if checked { 0. } else { WAVE };
                }
                this.failed = failed;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn press(&mut self, main: bool, event: &ClickEvent, cx: &mut Context<Self>) {
        // The second click of two would press what the first put there.
        if event.click_count() > 1 {
            return;
        }
        match main == self.checked {
            true => cx.emit(DismissEvent),
            false if self.picture.is_some() => self.check(main, cx),
            false => {},
        }
    }

    fn turn(&self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.buttons.iter().position(|it| it.is_focused(window)).unwrap_or(if back { 0 } else { 1 });
        self.buttons[1 - at].focus(window, cx);
    }

    /// `true` while something moves.
    fn step(&mut self, cx: &App) -> bool {
        let dt = if cx.reduce_motion() { f32::INFINITY } else { frame_time(self.drawn, cx) };
        if self.picture.is_some() {
            self.clock = (self.clock + dt).min(COMES);
        }
        self.wave = (self.wave + dt).min(WAVE);
        let moving = self.picture.is_some() && self.clock < COMES || self.wave < WAVE;
        self.drawn = moving.then(|| cx.background_executor().now());
        moving
    }

    fn digits(&self) -> Div {
        let shown = spring(self.clock - 0.5, 0.5);
        let groups: &[String] = self.picture.as_ref().map_or(&[], |picture| &picture.digits);
        let row = |groups: &[String]| {
            let groups = groups.iter().map(|group| div().w(px(54.)).flex().justify_center().child(group.clone())).collect::<Vec<_>>();
            div().h(px(22.)).flex().justify_center().children(groups)
        };
        div().h(px(44.)).opacity(shown).text_size(px(15.)).font_weight(FontWeight::MEDIUM).children(groups.chunks(4).map(row))
    }
}

impl Render for Compare {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.step(cx) {
            window.request_animation_frame();
        }
        let theme = Theme::of(window);
        let (clock, wave, name) = (self.clock, self.wave, &self.name);
        let dots = self.picture.as_ref().map(|picture| picture.dots.clone()).unwrap_or_default();
        let (title, text) = match self.checked {
            true => (format!("Keys compared with {name}"), String::from("They matched, so nobody is in between. This stays true if they move their account to a new phone.")),
            false => (
                format!("Compare keys with {name}"),
                "Open this on both devices and compare every number, side by side or on a call. If anything differs, this may not be their account.".into(),
            ),
        };
        let (color, text) = self.failed.clone().map_or((theme.muted, text), |text| (theme.danger, text));
        let said = self.picture.as_ref().map(|picture| picture.digits.join(" ")).unwrap_or_default();
        let [first, main] = &self.buttons;
        let (first, main) = match self.checked {
            true => (button("Undo", false, first, theme), button("Done", true, main, theme)),
            false => (button("Not now", false, first, theme), button("They match", true, main, theme)),
        };
        let first = first.on_click(cx.listener(|this, event, _, cx| this.press(false, event, cx)));
        let main = main.on_click(cx.listener(|this, event, _, cx| this.press(true, event, cx)));
        div()
            .id("compare")
            .role(Role::Dialog)
            .aria_label(title.clone())
            .aria_description(text.clone())
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &FocusNext, window, cx| this.turn(false, window, cx)))
            .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| this.turn(true, window, cx)))
            .w(px(320.))
            .p(px(10.))
            .child(div().truncate().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(title))
            .child(
                canvas(|_, _, _| (), move |bounds, _, window, _| paint(&dots, clock, wave, theme, bounds, window))
                    .mt(px(12.))
                    .w_full()
                    .h(px(SIDE)),
            )
            .child(self.digits().mt(px(8.)).id("numbers").role(Role::Image).aria_label(said))
            .child(div().mt(px(8.)).h(px(60.)).text_size(px(13.)).line_height(px(18.)).text_color(color).child(text))
            .child(div().mt(px(12.)).flex().gap(px(8.)).child(first.flex_1()).child(main.flex_1()))
    }
}

impl ChatsScreen {
    pub(crate) fn compare(&mut self, who: Id, name: SharedString, checked: bool, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.new(|cx| Compare::new(who, name, checked, cx));
        self.make_room(window, cx);
        let popup = cx.new(|cx| Popup::view(None, view, window, cx));
        self.open(popup, cx);
    }
}
