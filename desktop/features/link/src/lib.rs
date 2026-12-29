//! The first screen on a computer without an account: a code for the phone to scan, then who
//! scanned it.

mod create;
mod linking;
mod loose;
mod phrase;
mod removed;

use std::time::Duration;
use std::time::Instant;

use gpui::Bounds;
use gpui::Context;
use gpui::Div;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::ExternalPaths;
use gpui::Focusable as _;
use gpui::FocusHandle;
use gpui::FontWeight;
use gpui::Pixels;
use gpui::Point;
use gpui::Render;
use gpui::Rgba;
use gpui::Role;
use gpui::SharedString;
use gpui::Size;
use gpui::Stateful;
use gpui::Task;
use gpui::Window;
use gpui::canvas;
use gpui::div;
use gpui::img;
use gpui::point;
use gpui::prelude::*;
use gpui::px;
use gpui::rgb;
use gpui::size;
use gpui::svg;
use ui::Face;
use ui::FieldEvent;
use ui::Motion;
use ui::Popup;
use ui::Portrait;
use ui::Qr;
use ui::Squircle;
use ui::TextField;
use ui::Theme;
use ui::avatar;
use ui::avatar_color;
use ui::avatar_radius;
use ui::button;
use ui::clear;
use ui::focused;
use ui::icon;
use ui::initials;
use ui::mix;
use ui::sign;
use ui::surface;

pub use crate::linking::Linked;
pub use crate::removed::Look;
pub use crate::removed::Removed;
use crate::create::Create;
use crate::linking::Account;
use crate::linking::Linking;
use crate::linking::Stage;
use crate::loose::Loose;

const AVATAR: f32 = 104.;
const COLUMN: f32 = 320.;
const GAP: f32 = 72.;
/// From here up the steps fit beside the code.
const WIDE: f32 = 760.;
const NAME_CHARS: usize = 32;
/// Replaces the steps when there is no room for them.
const HINT: &str = "On your phone, go to\nSettings › Devices › Link a device.";

/// After a scan: how long the tick stays, and when the picture leaves for its place.
const TICK: f32 = 0.85;
const LEAVE: f32 = TICK + 0.32;

pub struct LinkScreen {
    linking: Entity<Linking>,
    field:   Entity<TextField>,
    /// The name when it isn't being edited.
    rename:  FocusHandle,
    cancel:  FocusHandle,
    editing: bool,

    qr:      Qr,
    clock:   f32,
    drawn:   Option<Instant>,
    /// Who scanned the code and when. Kept while the screen goes back to a code.
    account: Option<(Account, f32)>,
    line:    Line,
    /// 0 is the code, 1 the account.
    page:    Motion,
    /// Blocks growing over the plate's empty border.
    cover:   Motion,
    picture: Motion,
    chats:   Motion,
    loose:   Loose,
    /// When the chats arrived.
    landed:  Option<f32>,
    gone:    Motion,
    edit:    Motion,
    chip:    Option<Motion>,
    create:  Create,
}

/// The sentence under the title, and the one it is replacing.
struct Line {
    now:  (SharedString, bool),
    was:  (SharedString, bool),
    turn: Motion,
}

impl EventEmitter<Linked> for LinkScreen {}

/// The screen fades out from here on. The account's picture and the chats' are the next one's.
pub struct HandOver(pub Portrait, pub Vec<Portrait>);

impl EventEmitter<HandOver> for LinkScreen {}

impl LinkScreen {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = platform::device_name().unwrap_or_default();
        let name = name.trim().chars().take(NAME_CHARS).collect::<String>();
        let name = if name.is_empty() { "Computer".into() } else { name.into() };
        let linking = cx.new(|cx| Linking::new(name, cx));
        cx.observe_in(&linking, window, |this, linking, window, cx| {
            if matches!(linking.read(cx).stage, Stage::Approve(_)) {
                this.finish_editing(true, window, cx);
            }
            if linking.read(cx).stage == Stage::Naming && window.focused(cx).is_none() {
                this.create.name.focus_handle(cx).focus(window, cx);
            }
            if matches!(linking.read(cx).stage, Stage::Made(_)) && linking.read(cx).failed && window.focused(cx).is_none() {
                this.create.focus[1].focus(window, cx);
            }
            if linking.read(cx).leaving {
                this.hand_over(window.viewport_size(), cx);
            }
            cx.notify();
        })
        .detach();
        cx.subscribe(&linking, |_, _, linked: &Linked, cx| cx.emit(*linked)).detach();
        let field = cx.new(|cx| TextField::new("Name of this computer", NAME_CHARS, window, cx));
        cx.subscribe_in(&field, window, |this, _, event, window, cx| {
            this.finish_editing(matches!(event, FieldEvent::Submit), window, cx);
        })
        .detach();
        let line = (SharedString::default(), false);
        Self {
            linking,
            field,
            rename: cx.focus_handle().tab_stop(true),
            cancel: cx.focus_handle().tab_stop(true),
            editing: false,
            qr: Qr::default(),
            clock: 0.,
            drawn: None,
            account: None,
            line: Line { now: line.clone(), was: line, turn: Motion::smooth(1., 0.5) },
            page: Motion::smooth(0., 0.55),
            cover: Motion::smooth(0., 0.55),
            picture: Motion::smooth(0., 0.3),
            chats: Motion::smooth(0., 0.8),
            loose: Loose::default(),
            landed: None,
            gone: Motion::smooth(0., 0.35),
            edit: Motion::snappy(0., 0.35),
            chip: None,
            create: Create::new(window, cx),
        }
    }

    fn start_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let linking = self.linking.read(cx);
        if !matches!(linking.stage, Stage::GettingCode | Stage::Offline | Stage::Code(_)) {
            return;
        }
        let name = linking.name.clone();
        self.field.update(cx, |field, cx| field.set_text(name, cx));
        self.field.focus_handle(cx).focus(window, cx);
        self.editing = true;
        cx.notify();
    }

    fn finish_editing(&mut self, save: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.editing) {
            return;
        }
        self.rename.focus(window, cx);
        let name = self.field.read(cx).text().trim().to_string();
        if save && !name.is_empty() {
            self.linking.update(cx, |linking, cx| linking.rename(name.into(), cx));
        }
        cx.notify();
    }

    fn hand_over(&self, window: Size<Pixels>, cx: &mut Context<Self>) {
        let Some((account, _)) = &self.account else { return };
        let middle = account_place(window, self.chats.get().round());
        let portrait = |name: &SharedString, key: &[u8], at: Point<f32>, side: f32| Portrait {
            name: name.clone(),
            key: key.to_vec(),
            bounds: Bounds::centered_at(at.map(px), size(px(side), px(side))),
        };
        let chats = &self.linking.read(cx).chats;
        let places = (0..chats.len()).map(|i| middle + chat_place(i, chats.len(), window.width.into()));
        let chats = chats.iter().zip(places).map(|(chat, at)| portrait(&chat.name, &chat.key, at, loose::CHAT));
        cx.emit(HandOver(portrait(&account.name, &account.ipk, middle, AVATAR), chats.collect()));
    }

    /// Moves everything on to this frame. `true` while something still moves.
    fn step(&mut self, width: f32, chip_width: f32, still: bool, cx: &mut Context<Self>) -> bool {
        let now = cx.background_executor().now();
        let dt = self.drawn.map_or(0., |drawn| (now - drawn).min(Duration::from_millis(50)).as_secs_f32());
        self.clock += dt;
        let dt = if still { f32::INFINITY } else { dt };

        let linking = self.linking.read(cx);
        let scanned = match &linking.stage {
            Stage::Approve(account) | Stage::GettingChats(account) | Stage::Made(account) => Some(account),
            _ => None,
        };
        if let Some(account) = scanned
            && self.account.as_ref().is_none_or(|(shown, _)| shown != account)
        {
            // Nobody scanned a new one, so there is nothing to tick.
            let ahead = if matches!(linking.stage, Stage::Made(_)) { TICK } else { 0. };
            self.account = Some((account.clone(), self.clock - ahead));
            // Not still focused from an earlier cancel, where Enter would cancel this one.
            self.cancel = cx.focus_handle().tab_stop(true);
        }
        let age = match (&self.account, scanned) {
            (Some(_), Some(_)) if still => LEAVE,
            (Some((_, at)), Some(_)) => self.clock - at,
            _ => 0.,
        };
        let filled = age >= TICK;
        let leaving = age >= LEAVE;
        let chats = matches!(linking.stage, Stage::GettingChats(_));
        let gone = linking.leaving && !still;
        if !linking.chats.is_empty() && self.page.get() > 0.9 {
            self.landed.get_or_insert(self.clock);
        }
        let count = linking.chats.len();
        self.qr.show(match (&linking.stage, &self.account) {
            (Stage::GettingCode, _) => Face::Shuffle,
            (Stage::Offline, _) => Face::Offline,
            (Stage::Making, _) if linking.bringing => Face::Shuffle,
            (Stage::Naming | Stage::Making, _) => self.create.sign.clone().map_or(Face::Shuffle, Face::Sign),
            (Stage::Code(blocks), _) => Face::Code(blocks.clone()),
            (_, Some((account, _))) if filled => Face::Filled(avatar_color(&account.ipk)),
            _ => Face::Tick,
        });
        let new = matches!(linking.stage, Stage::Naming | Stage::Making | Stage::Made(_)) || self.create.restoring;
        let (words, warn) = match (&linking.stage, linking.failed) {
            (Stage::Naming, _) if self.create.restoring && !self.create.wrong.is_empty() => (self.create.wrong.clone(), true),
            (Stage::Naming, _) if self.create.empty => ("Enter your name first.".into(), true),
            (Stage::Naming, true) if self.create.restoring => ("That failed. Try again or change the name.".into(), true),
            (Stage::Naming, true) => ("That didn't work. Try another name.".into(), true),
            _ if new && self.create.restoring => (self.restoring_line(linking).into(), false),
            _ if new => (create::LINE.into(), false),
            (Stage::Offline, _) => ("Can't reach the network. Trying again…".into(), true),
            (_, true) => ("That didn't finish. Scan the new code.".into(), true),
            _ => ("Your chats show up here within seconds.".into(), false),
        };
        let line: (SharedString, bool) = (words, warn);
        if self.line.now != line {
            self.line.was = std::mem::replace(&mut self.line.now, line);
            self.line.turn.jump(if self.line.was.0.is_empty() { 1. } else { 0. });
        }

        let on = |on: bool| on as u8 as f32;
        let mut moving = self.qr.step(if still { 0. } else { dt }, still);
        moving |= self.page.step(on(leaving), dt);
        moving |= self.cover.step(on(filled), dt);
        moving |= self.picture.step(on(self.qr.is_filled()), dt);
        moving |= self.chats.step(on(chats), dt);
        moving |= self.edit.step(on(self.editing), dt);
        moving |= self.create.shown.step(if new { 1. + on(self.create.restoring) } else { 0. }, dt);
        moving |= self.line.turn.step(1., dt);
        moving |= self.chip.get_or_insert_with(|| Motion::snappy(chip_width, 0.35)).step(chip_width, dt);
        moving |= self.gone.step(on(gone), dt);
        let shown = if gone { 0. } else { ((self.page.get() - 0.6) / 0.35).clamp(0., 1.) };
        let around: Vec<_> = (0..count).map(|i| (chat_place(i, count, width), self.chat_age(i, still))).collect();
        self.loose.step(if still { 0. } else { dt }, still, shown, self.chats.get().clamp(0., 1.), &around);
        // The blocks move for as long as something is awaited.
        moving |= !still && scanned.is_some();
        if scanned.is_none() && !moving {
            self.account = None;
        }
        if self.page.get() > 0.98 {
            self.create.forget(cx);
        }
        self.drawn = moving.then_some(now);
        moving
    }

    /// Seconds since a chat showed, negative before.
    fn chat_age(&self, index: usize, still: bool) -> f32 {
        match self.landed {
            Some(_) if still => 9.,
            Some(at) => self.clock - at - loose::delay(index),
            None => -9.,
        }
    }
}

/// How long the chats stay up.
fn show_time(count: usize) -> Duration {
    Duration::from_secs_f32(count.checked_sub(1).map_or(0.8, |last| loose::delay(last) + 1.3))
}

/// Where a chat goes, from the middle of the account's picture. A narrow window pulls them in.
fn chat_place(index: usize, count: usize, width: f32) -> Point<f32> {
    let (x, y) = loose::places(count)[index];
    point(x * ((width / 2. - 40.) / 172.).min(1.), y)
}

/// The middle of the account's picture. The chats go above it, where the button below leaves them room.
fn account_place(window: Size<Pixels>, chats: f32) -> Point<f32> {
    point(f32::from(window.width) / 2., f32::from(window.height) / 2. - 93. + 40. * chats)
}

/// Where the plate is and how big, on the code's page.
fn code_place(window: Size<Pixels>) -> (Point<f32>, f32) {
    let (w, h) = (f32::from(window.width), f32::from(window.height));
    if w >= WIDE {
        return (point((w - COLUMN - GAP) / 2., h / 2. - 10.), 304.);
    }
    let side = 280_f32.min(w - 100.).min(h - 290.).max(160.);
    (point(w / 2., h / 2. - 10.), side)
}

impl Render for LinkScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(window);
        let name = self.linking.read(cx).name.clone();
        let chip_width = if self.editing { COLUMN } else { chip_width(&name, window) };
        let viewport = window.viewport_size();
        let (w, h) = (f32::from(viewport.width), f32::from(viewport.height));
        if self.step(w, chip_width.min(COLUMN), cx.reduce_motion(), cx) {
            window.request_animation_frame();
        }
        let wide = w >= WIDE;
        let (mut from, side) = code_place(viewport);
        let at_page = self.create.shown.get().clamp(0., 2.);
        let new = at_page.min(1.);
        let mut shown = side;
        if !wide {
            let (to, small) = create::place(viewport, at_page - new);
            let at = |a: f32, b: f32| a + (b - a) * new;
            (from, shown) = (point(at(from.x, to.x), at(from.y, to.y)), at(side, small));
        }
        let to = account_place(viewport, self.chats.get());
        let page = self.page.get();
        let handed = self.linking.read(cx).leaving;
        let at = |a: f32, b: f32| a + (b - a) * page;
        let center = point(at(from.x, to.x), at(from.y, to.y));
        let width = px(at(shown, AVATAR));
        let corner = px(shown * 0.12);
        let plate = Plate {
            bounds: Bounds::centered_at(
                point(px(center.x), px(center.y)),
                size(width, width),
            ),
            radius: corner + (avatar_radius(width) - corner) * self.picture.get().clamp(0., 1.),
            side,
        };

        div()
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(theme.grouped_page)
            .text_color(theme.text)
            .text_size(px(15.))
            .line_height(px(22.))
            .opacity(1. - self.gone.get().clamp(0., 1.))
            .child(self.loose(center, cx))
            .when(!handed, |root| root.child(self.plate(plate, cx)))
            .when(page < 0.98, |root| {
                let page = Leaving(page);
                // One goes before the other comes.
                let turned = 1. - (at_page - at_page.round()).abs() * 2.;
                let words = div().absolute().size_full().left(px((1. - turned) * 14.)).opacity(turned);
                let (left, top, bottom) = (from.x + side / 2. + GAP, from.y - shown / 2., from.y + shown / 2.);
                root.child(match (wide, at_page < 0.5) {
                    (true, true) => words.child(self.steps(left, &name, page, theme, cx)),
                    (true, false) => words.child(self.form_beside(left, at_page > 1.5, page, theme, cx)),
                    (false, true) => words
                        .child(self.heading("Link to your phone", HINT, (top, h), page, theme, cx))
                        .child(self.name_below(bottom, h, &name, page, theme, cx)),
                    (false, false) => words
                        .child(match at_page > 1.5 {
                            true => self.heading(phrase::TITLE, self.restoring_line(self.linking.read(cx)), (top, h), page, theme, cx),
                            false => self.heading(create::TITLE, create::LINE, (top, h), page, theme, cx),
                        })
                        .child(self.form_below(bottom, at_page > 1.5, page, theme, cx)),
                })
            })
            .when(!handed, |root| root.children(self.recent_chats(center, w, cx)))
            .when(page > 0.5, |root| root.children(self.approve(to.y + loose::NEAR.1 + 14., page, theme, cx)))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| this.drop_backup(paths.paths(), window, cx)))
            .children(self.create.popup.clone())
    }
}

struct Plate {
    bounds: Bounds<Pixels>,
    radius: Pixels,
    /// Its size on the code's page.
    side:   f32,
}

/// Fades one part of the code's page after another as the account takes over.
#[derive(Clone, Copy)]
struct Leaving(f32);

impl Leaving {
    fn part(self, index: usize, element: Div) -> Div {
        let gone = (self.0 * 2.6 - index as f32 * 0.09).clamp(0., 1.);
        element.relative().left(px(gone * 18.)).opacity(1. - gone)
    }
}

impl LinkScreen {
    /// The code. On a scan its blocks grow into the account's picture.
    fn plate(&self, plate: Plate, cx: &mut Context<Self>) -> impl IntoElement {
        let screen = cx.entity();
        let bounds = plate.bounds;
        let label: SharedString = match &self.linking.read(cx).stage {
            Stage::GettingCode => "Getting a code".into(),
            Stage::Offline => "No code, the network can't be reached".into(),
            Stage::Code(_) => "Code to scan with your phone".into(),
            Stage::GettingChats(_) if self.create.restoring => "Your picture".into(),
            Stage::Approve(_) | Stage::GettingChats(_) => "Picture of the account that scanned the code".into(),
            Stage::Naming if self.create.restoring => format!("{} of {} words", self.create.known, phrase::WORDS).into(),
            Stage::Naming | Stage::Making | Stage::Made(_) => "Your picture".into(),
        };
        let picture = self.account.as_ref().filter(|_| self.picture.get() > 0.002).map(|(account, _)| {
            let side = bounds.size.width;
            let whole = div().absolute().top_0().left_0().opacity(self.picture.get().clamp(0., 1.));
            whole.child(avatar(&account.name, &account.ipk, side))
        });
        div()
            .id("code")
            .role(Role::Image)
            .aria_label(label)
            .absolute()
            .left(bounds.left())
            .top(bounds.top())
            .size(bounds.size.width)
            .child(
                canvas(|_, _, _| (), move |bounds, _, window, cx| {
                    screen.read(cx).paint_code(bounds, &plate, window);
                })
                .absolute()
                .size_full(),
            )
            .children(picture)
    }

    fn paint_code(&self, bounds: Bounds<Pixels>, plate: &Plate, window: &mut Window) {
        let shape = Squircle::new(bounds, plate.radius);
        let white = 1. - ((self.page.get() - 0.6) / 0.3).clamp(0., 1.);
        if white > 0. {
            shape.fill(Rgba { a: white, ..rgb(0xFFFFFF) }, window);
        }
        if self.picture.get() < 0.999 {
            // Whole screen pixels per block keep a resting code sharp.
            let scale = window.scale_factor();
            let module = (plate.side / Qr::PLATE * scale).floor() / scale;
            let cover = (plate.side + 4.) / (module * Qr::SIZE as f32);
            let grown = 1. + (cover - 1.) * self.cover.get();
            let module = module * grown * (f32::from(bounds.size.width) / plate.side);
            self.qr.paint(&shape, px(module), window);
        }
    }

    fn loose(&self, center: Point<f32>, cx: &mut Context<Self>) -> impl IntoElement {
        let screen = cx.entity();
        canvas(|_, _, _| (), move |bounds, _, window, cx| {
            let color = mix(rgb(0x3370B0), Theme::of(window).text, 0.12);
            screen.read(cx).loose.paint(bounds.origin + center.map(px), color, window);
        })
        .absolute()
        .size_full()
    }

    fn recent_chats(&self, center: Point<f32>, width: f32, cx: &mut Context<Self>) -> Vec<impl IntoElement + use<>> {
        let chats = &self.linking.read(cx).chats;
        let still = cx.reduce_motion();
        let shown = chats.iter().enumerate().filter_map(|(i, chat)| {
            let age = self.chat_age(i, still);
            let side = px(loose::CHAT * (1. - (-7. * age).exp() * (9. * age).cos()));
            let at = (center + chat_place(i, chats.len(), width)).map(px);
            (age > 0.).then(|| {
                div()
                    .id(("chat", i))
                    .role(Role::Image)
                    .aria_label(chat.name.clone())
                    .absolute()
                    .left(at.x - side / 2.)
                    .top(at.y - side / 2.)
                    .child(avatar(&chat.name, &chat.key, side))
            })
        });
        shown.collect()
    }

    /// `hint` stands in for a sentence that isn't a warning, in the middle of a narrow window.
    fn line(&self, theme: Theme, hint: Option<&'static str>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let turn = self.line.turn.get();
        let text = |(text, warn): &(SharedString, bool)| hint.filter(|_| !warn).map_or(text.clone(), Into::into);
        let line = |now: &(SharedString, bool), opacity: f32, down: f32| {
            div()
                .absolute()
                .w_full()
                .top(px(down))
                .flex()
                .gap(px(6.))
                .when(hint.is_some(), |line| line.justify_center().text_center())
                .text_color(if now.1 { theme.warn } else { theme.muted })
                .opacity(opacity.clamp(0., 1.))
                .child(text(now))
        };
        let linking = self.linking.read(cx);
        let failed = self.line.now.1 && (linking.failed || linking.stage == Stage::Offline) && !self.create.restoring;
        let why = failed.then(|| create::text_button("Why?", &self.create.why, theme).on_click(cx.listener(|this, _, window, cx| this.show_logs(window, cx))));
        let status = div().id("status").role(Role::Status).aria_label(text(&self.line.now));
        status
            .relative()
            .w_full()
            .h(px(if hint.is_some() { 40. } else { 22. }))
            .when(turn < 1., |status| status.child(line(&self.line.was, 1. - turn * 2.2, turn * -8.)))
            .child(line(&self.line.now, turn * 1.6 - 0.6, (1. - turn) * 8.).children(why))
    }

    fn steps(
        &self, left: f32, name: &SharedString, page: Leaving, theme: Theme, cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tile = theme.card_high;
        let step = |number: &'static str| {
            let badge = div()
                .size(px(28.))
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .child(surface(10., move |_, _| (tile, clear(tile))))
                .child(number);
            div().flex().items_center().gap(px(14.)).child(badge)
        };
        let dim = if matches!(self.linking.read(cx).stage, Stage::Offline) { 0.38 } else { 1. };
        let steps = div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .opacity(dim)
            .child(page.part(3, step("1").child("Open Promtuz on your phone")))
            .child(page.part(4, step("2").child(
                div().flex().child("Go to").child(
                    div().ml(px(4.)).font_weight(FontWeight::MEDIUM).child("Settings › Devices › Link a device"),
                ),
            )))
            .child(page.part(5, step("3").child("Point the phone at this code")));
        div()
            .absolute()
            .left(px(left))
            .top_0()
            .bottom(px(20.))
            .w(px(COLUMN))
            .flex()
            .flex_col()
            .justify_center()
            .child(page.part(0, div().child(img(ui::LOGO).h(px(44.)).w(px(42.)))))
            .child(page.part(1, div().mt(px(20.)).child(title("Link to your phone", 28.))))
            .child(page.part(2, div().mt(px(6.)).child(self.line(theme, None, cx))))
            .child(div().mt(px(26.)).child(steps))
            .child(page.part(6, div().mt(px(28.)).child(shows_up_as(theme)).child(self.chip(name, theme, cx))))
            .child(page.part(7, div().mt(px(24.)).child(self.way_here(theme, cx))))
    }

    /// Above the code when nothing fits beside it.
    fn heading(
        &self, words: &'static str, hint: &'static str, (bottom, height): (f32, f32), page: Leaving, theme: Theme, cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let low = height < 620.;
        let below = div().mt(px(6.)).w_full().text_size(px(14.)).line_height(px(20.)).child(self.line(theme, Some(hint), cx));
        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(px(height - bottom + if low { 16. } else { 24. }))
            .flex()
            .flex_col()
            .items_center()
            .child(page.part(0, div().child(title(words, if low { 22. } else { 28. }))))
            .child(page.part(1, below))
    }

    fn name_below(
        &self, top: f32, height: f32, name: &SharedString, page: Leaving, theme: Theme, cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .absolute()
            .left_0()
            .right_0()
            .top(px(top + if height < 560. { 16. } else { 24. }))
            .flex()
            .justify_center()
            .child(page.part(2, div().flex().flex_col().items_center().child(shows_up_as(theme)).child(self.chip(name, theme, cx)).child(div().mt(px(14.)).child(self.way_here(theme, cx)))))
    }

    /// The name, which turns into a field where it stands.
    fn chip(&self, name: &SharedString, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let edit = self.edit.get().clamp(0., 1.);
        let glyph = |path, color| svg().path(path).size(px(18.)).flex_none().text_color(color);
        let (card, over, accent) = (theme.card, theme.card_high, theme.accent);
        let (editing, focus) = (self.editing, self.rename.clone());
        let back = surface(16., move |hovered, window| {
            let fill = if hovered && !editing { over } else { card };
            (fill, mix(clear(accent), accent, edit.max(focused(&focus, window))))
        });
        let row = div()
            .id("name")
            .w(px(self.chip.as_ref().map_or(COLUMN, Motion::get)))
            .h(px(40.))
            .relative()
            .px(px(15.5))
            .flex()
            .items_center()
            .gap(px(10.))
            .text_size(px(14.))
            .line_height(px(20.))
            .overflow_hidden()
            .child(back)
            .child(glyph(icon::devices::outlined::LAPTOP, theme.muted).size(px(20.)));
        let name_style = div().flex_1().min_w_0().font_weight(FontWeight::MEDIUM);
        let end = div()
            .id("save")
            .relative()
            .flex_none()
            .size(px(18.))
            .child(glyph(icon::actions::outlined::EDIT, theme.muted).absolute().opacity(1. - edit))
            .child(glyph(icon::actions::outlined::CHECK, theme.text).absolute().opacity(edit));
        if self.editing {
            return row
                .on_mouse_down_out(cx.listener(|this, _, window, cx| this.finish_editing(true, window, cx)))
                .child(name_style.child(self.field.clone()))
                .child(
                    end.role(Role::Button)
                        .aria_label("Save")
                        .cursor_pointer()
                        .tab_index(0)
                        .on_click(cx.listener(|this, _, window, cx| this.finish_editing(true, window, cx))),
                );
        }
        row.role(Role::Button)
            .aria_label(format!("Shows up as {name}. Rename"))
            .track_focus(&self.rename)
            .cursor_pointer()
            .hover(|style| style)
            .on_click(cx.listener(|this, _, window, cx| this.start_editing(window, cx)))
            .child(name_style.truncate().child(name.clone()))
            .child(end)
    }

    fn approve(
        &self, top: f32, page: f32, theme: Theme, cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let (account, _) = self.account.as_ref()?;
        let chats = self.chats.get().clamp(0., 1.);
        let made = matches!(self.linking.read(cx).stage, Stage::Made(_));
        // Nothing comes in before the picture is out of its way.
        let part = |index: usize, element: Div| {
            let shown = ((page - 0.8 - index as f32 * 0.03) / 0.1).clamp(0., 1.);
            element.relative().top(px((1. - shown) * 10.)).opacity(shown)
        };
        // Left out once invisible: a screen reader would still read them.
        let heading = |text: SharedString, opacity: f32| {
            (opacity > 0.).then(|| div().absolute().w_full().px(px(24.)).truncate().text_center().opacity(opacity).child(title(text, 28.)))
        };
        let titles = div()
            .relative()
            .w_full()
            .h(px(34.))
            .children(heading(if made { format!("{}, {}", if self.create.restoring { "Welcome back" } else { "Welcome" }, account.name.split_whitespace().next().unwrap_or_default()).into() } else { "Approve on your phone".into() }, 1. - chats * 2.))
            .children(heading(if self.create.restoring { "Your chats are back" } else { "Getting your chats" }.into(), chats * 2. - 1.));
        let approving = matches!(self.linking.read(cx).stage, Stage::Approve(_));
        let (button, over, accent, focus) = (theme.card_high, theme.divider, theme.accent, self.cancel.clone());
        let cancel = div()
            .id("cancel")
            .role(Role::Button)
            .aria_label("Cancel")
            .w(px(180.))
            .h(px(44.))
            .flex()
            .items_center()
            .justify_center()
            .relative()
            .child(surface(20., move |hovered, window| {
                if !approving {
                    return (button, clear(accent));
                }
                (if hovered { over } else { button }, mix(clear(accent), accent, focused(&focus, window)))
            }))
            .text_size(px(16.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.accent)
            .child("Cancel")
            .when(approving, |button| {
                button
                    .track_focus(&self.cancel)
                    .cursor_pointer()
                    .hover(|style| style)
                    .on_click(cx.listener(|this, _, _, cx| this.linking.update(cx, Linking::cancel)))
            });
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(px(top))
                .flex()
                .flex_col()
                .items_center()
                .when(!made, |page| page.child(part(0, div().px(px(24.)).max_w_full().truncate().text_size(px(16.)).text_color(theme.muted).child(account.name.clone()))))
                .child(part(1, div().mt(px(18.)).w_full().child(titles)))
                .when(!made && chats < 0.5, |page| {
                    let left = 1. - chats * 2.;
                    let hint = div().text_color(theme.muted).child("Tap Link there to finish.");
                    page.child(part(2, div().mt(px(6.)).child(hint.opacity(left))))
                        .child(part(3, div().mt(px(28.)).child(div().opacity(left).child(cancel))))
                })
                .when(made, |page| {
                    let (words, buttons) = self.welcome(theme, cx);
                    page.child(part(2, div().mt(px(6.)).child(words))).children(buttons.map(|it| part(3, div().mt(px(24.)).child(it))))
                }),
        )
    }
}

fn title(text: impl Into<SharedString>, height: f32) -> impl IntoElement {
    let text = text.into();
    div()
        .id(text.clone())
        .role(Role::Heading)
        .aria_label(text.clone())
        .font_family(ui::DISPLAY)
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(height))
        .line_height(px(height + 6.))
        .child(text)
}

fn shows_up_as(theme: Theme) -> Div {
    div().mb(px(6.)).text_size(px(13.)).line_height(px(18.)).text_color(theme.muted).child("Shows up as")
}

/// The chip's width at rest: icons, gaps and padding around the name.
fn chip_width(name: &SharedString, window: &Window) -> f32 {
    let run = gpui::TextRun {
        len: name.len(),
        font: gpui::Font { weight: FontWeight::MEDIUM, ..window.text_style().font() },
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let name = window.text_system().shape_line(name.clone(), px(14.), &[run], None).width();
    (f32::from(name) + 28. + 3. + 20. + 18. + 20.).ceil() + 1.
}
