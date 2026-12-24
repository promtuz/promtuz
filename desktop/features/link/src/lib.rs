//! The first screen on a computer without an account: a code for the phone to scan, then who
//! scanned it.

mod linking;

use std::time::Duration;
use std::time::Instant;

use gpui::Bounds;
use gpui::Context;
use gpui::Div;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::Focusable as _;
use gpui::FocusHandle;
use gpui::FontWeight;
use gpui::PathBuilder;
use gpui::Pixels;
use gpui::Point;
use gpui::Render;
use gpui::Rgba;
use gpui::Role;
use gpui::SharedString;
use gpui::Size;
use gpui::Window;
use gpui::canvas;
use gpui::div;
use gpui::fill;
use gpui::img;
use gpui::linear_color_stop;
use gpui::linear_gradient;
use gpui::point;
use gpui::prelude::*;
use gpui::px;
use gpui::rgb;
use gpui::size;
use gpui::svg;
use ui::Face;
use ui::FieldEvent;
use ui::Motion;
use ui::Qr;
use ui::TextField;
use ui::Theme;
use ui::icon;
use ui::mix;

pub use crate::linking::Linked;
use crate::linking::Account;
use crate::linking::Linking;
use crate::linking::Stage;

const AVATAR: f32 = 104.;
const RING: f32 = 124.;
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
    edit:    Motion,
    chip:    Option<Motion>,
}

/// The sentence under the title, and the one it is replacing.
struct Line {
    now:  (&'static str, bool),
    was:  (&'static str, bool),
    turn: Motion,
}

impl EventEmitter<Linked> for LinkScreen {}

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
            cx.notify();
        })
        .detach();
        cx.subscribe(&linking, |_, _, _: &Linked, cx| cx.emit(Linked)).detach();
        let field = cx.new(|cx| TextField::new("Name of this computer", NAME_CHARS, window, cx));
        cx.subscribe_in(&field, window, |this, _, event, window, cx| {
            this.finish_editing(matches!(event, FieldEvent::Submit), window, cx);
        })
        .detach();
        let line = ("", false);
        Self {
            linking,
            field,
            rename: cx.focus_handle().tab_stop(true),
            editing: false,
            qr: Qr::default(),
            clock: 0.,
            drawn: None,
            account: None,
            line: Line { now: line, was: line, turn: Motion::new(1., 160., 25.) },
            page: Motion::new(0., 130., 20.),
            cover: Motion::new(0., 120., 22.),
            picture: Motion::new(0., 420., 41.),
            chats: Motion::new(0., 160., 25.),
            edit: Motion::new(0., 300., 30.),
            chip: None,
        }
    }

    fn start_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let linking = self.linking.read(cx);
        if matches!(linking.stage, Stage::Approve(_) | Stage::GettingChats(_)) {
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

    /// Moves everything on to this frame. `true` while something still moves.
    fn step(&mut self, chip_width: f32, still: bool, cx: &mut Context<Self>) -> bool {
        let now = cx.background_executor().now();
        let dt = self.drawn.map_or(0., |drawn| (now - drawn).min(Duration::from_millis(50)).as_secs_f32());
        self.clock += dt;
        let dt = if still { f32::INFINITY } else { dt };

        let linking = self.linking.read(cx);
        let scanned = match &linking.stage {
            Stage::Approve(account) | Stage::GettingChats(account) => Some(account),
            _ => None,
        };
        if let Some(account) = scanned
            && self.account.as_ref().is_none_or(|(shown, _)| shown != account)
        {
            self.account = Some((account.clone(), self.clock));
        }
        let age = match (&self.account, scanned) {
            (Some(_), Some(_)) if still => LEAVE,
            (Some((_, at)), Some(_)) => self.clock - at,
            _ => 0.,
        };
        let filled = age >= TICK;
        let leaving = age >= LEAVE;
        let chats = matches!(linking.stage, Stage::GettingChats(_));
        self.qr.show(match (&linking.stage, &self.account) {
            (Stage::GettingCode, _) => Face::Shuffle,
            (Stage::Offline, _) => Face::Offline,
            (Stage::Code(blocks), _) => Face::Code(blocks.clone()),
            (_, Some((account, _))) if filled => Face::Filled(avatar_color(&account.ipk)),
            _ => Face::Tick,
        });
        let line = match (&linking.stage, linking.failed) {
            (Stage::Offline, _) => ("Can't reach the network. Trying again…", true),
            (_, true) => ("That didn't finish. Scan the new code.", true),
            _ => ("Your chats show up here within seconds.", false),
        };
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
        moving |= self.line.turn.step(1., dt);
        moving |= self.chip.get_or_insert_with(|| Motion::new(chip_width, 300., 30.)).step(chip_width, dt);
        // The ring turns for as long as someone is expected to act.
        moving |= !still && scanned.is_some();
        if scanned.is_none() && !moving {
            self.account = None;
        }
        self.drawn = moving.then_some(now);
        moving
    }
}

/// Where the plate is and how big, on the code's page.
fn code_place(window: Size<Pixels>) -> (Point<f32>, f32) {
    let (w, h) = (f32::from(window.width), f32::from(window.height));
    if w >= WIDE {
        return (point((w - COLUMN - GAP) / 2., h / 2. - 10.), 304.);
    }
    let low = h < 560.;
    let side = 280_f32.min(w - 100.).min(h - 256.).max(160.);
    (point(w / 2., h / 2. + if low { 30. } else { 14. }), side)
}

impl Render for LinkScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(window);
        let name = self.linking.read(cx).name.clone();
        let chip_width = if self.editing { COLUMN } else { chip_width(&name, window) };
        if self.step(chip_width.min(COLUMN), cx.reduce_motion(), cx) {
            window.request_animation_frame();
        }

        let viewport = window.viewport_size();
        let (w, h) = (f32::from(viewport.width), f32::from(viewport.height));
        let wide = w >= WIDE;
        let (from, side) = code_place(viewport);
        let to = point(w / 2., h / 2. - 93.);
        let page = self.page.get();
        let at = |a: f32, b: f32| a + (b - a) * page;
        let center = point(at(from.x, to.x), at(from.y, to.y));
        let plate = Plate {
            bounds: Bounds::centered_at(
                point(px(center.x), px(center.y)),
                size(px(at(side, AVATAR)), px(at(side, AVATAR))),
            ),
            radius: px(at(side * 0.12, AVATAR / 2.875)),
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
            .children(self.ring(center, page, theme, cx))
            .child(self.plate(plate, cx))
            .when(page < 0.98, |root| {
                let page = Leaving(page);
                if wide {
                    root.child(self.steps(from.x + side / 2. + GAP, &name, page, theme, cx))
                } else {
                    root.child(self.heading(from.y - side / 2., h, page, theme))
                        .child(self.name_below(from.y + side / 2., h, &name, page, theme, cx))
                }
            })
            .when(page > 0.5, |root| root.children(self.approve(to.y + RING / 2. + 14., page, theme, cx)))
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
        let label = match &self.linking.read(cx).stage {
            Stage::GettingCode => "Getting a code",
            Stage::Offline => "No code, the network can't be reached",
            Stage::Code(_) => "Code to scan with your phone",
            Stage::Approve(_) | Stage::GettingChats(_) => "Picture of the account that scanned the code",
        };
        let picture = self.account.as_ref().filter(|_| self.picture.get() > 0.002).map(|(account, _)| {
            let color = avatar_color(&account.ipk);
            let light = mix(color, rgb(0xFFFFFF), 0.12);
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .rounded(plate.radius)
                .bg(linear_gradient(135., linear_color_stop(light, 0.), linear_color_stop(color, 1.)))
                .opacity(self.picture.get().clamp(0., 1.))
                .text_color(rgb(0xFFFFFF))
                .font_weight(FontWeight::BOLD)
                .text_size(bounds.size.width / 2.6)
                .line_height(bounds.size.width)
                .child(initials(&account.name))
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
        let white = 1. - ((self.page.get() - 0.6) / 0.3).clamp(0., 1.);
        if white > 0. {
            window.paint_quad(fill(bounds, Rgba { a: white, ..rgb(0xFFFFFF) }).corner_radii(plate.radius));
        }
        if self.picture.get() < 0.999 {
            // Whole screen pixels per block keep a resting code sharp.
            let scale = window.scale_factor();
            let module = (plate.side / Qr::PLATE * scale).floor() / scale;
            let cover = (plate.side + 4.) / (module * Qr::SIZE as f32);
            let grown = 1. + (cover - 1.) * self.cover.get();
            let module = module * grown * (f32::from(bounds.size.width) / plate.side);
            self.qr.paint(bounds, plate.radius, px(module), window);
        }
    }

    fn ring(
        &self, center: Point<f32>, page: f32, theme: &'static Theme, cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let shown = ((page - 0.55) / 0.45).clamp(0., 1.);
        let turn = if cx.reduce_motion() { 0.75 } else { (self.clock / 1.6).fract() };
        let side = RING - (1. - shown) * 24.;
        (shown > 0.).then(|| {
            canvas(|_, _, _| (), move |bounds, _, window, _| {
                let fade = |color: Rgba| Rgba { a: color.a * shown, ..color };
                for (from, length, color) in [(0., 1., theme.divider), (turn, 0.24 * shown, theme.accent)] {
                    let mut path = PathBuilder::stroke(px(3.));
                    for i in 0..=96 {
                        let at = bounds.origin + around(side, side * 0.355, from + length * i as f32 / 96.);
                        if i == 0 { path.move_to(at) } else { path.line_to(at) }
                    }
                    if let Ok(path) = path.build() {
                        window.paint_path(path, fade(color));
                    }
                }
            })
            .absolute()
            .left(px(center.x - side / 2.))
            .top(px(center.y - side / 2.))
            .size(px(side))
        })
    }

    fn line(&self, theme: &Theme, narrow: bool) -> impl IntoElement {
        let turn = self.line.turn.get();
        let text = |(text, warn): (&'static str, bool)| if narrow && !warn { HINT } else { text };
        let line = |now: (&'static str, bool), opacity: f32, down: f32| {
            div()
                .absolute()
                .w_full()
                .top(px(down))
                .when(narrow, |line| line.text_center())
                .text_color(if now.1 { theme.warn } else { theme.muted })
                .opacity(opacity.clamp(0., 1.))
                .child(text(now))
        };
        let status = div().id("status").role(Role::Status).aria_label(text(self.line.now));
        status
            .relative()
            .w_full()
            .h(px(if narrow { 40. } else { 22. }))
            .when(turn < 1., |status| status.child(line(self.line.was, 1. - turn * 2.2, turn * -8.)))
            .child(line(self.line.now, turn * 1.6 - 0.6, (1. - turn) * 8.))
    }

    fn steps(
        &self, left: f32, name: &SharedString, page: Leaving, theme: &Theme, cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let step = |number: &'static str| {
            let badge = div()
                .size(px(28.))
                .rounded(px(10.))
                .bg(theme.card_high)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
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
            .child(page.part(2, div().mt(px(6.)).child(self.line(theme, false))))
            .child(div().mt(px(26.)).child(steps))
            .child(page.part(6, div().mt(px(28.)).child(self.chip(name, theme, cx))))
    }

    /// Above the code when nothing fits beside it.
    fn heading(&self, bottom: f32, height: f32, page: Leaving, theme: &Theme) -> impl IntoElement {
        let low = height < 560.;
        let below = div().mt(px(6.)).w_full().text_size(px(14.)).line_height(px(20.)).child(self.line(theme, true));
        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(px(height - bottom + if low { 16. } else { 24. }))
            .flex()
            .flex_col()
            .items_center()
            .child(page.part(0, div().child(title("Link to your phone", if low { 22. } else { 28. }))))
            .child(page.part(1, below))
    }

    fn name_below(
        &self, top: f32, height: f32, name: &SharedString, page: Leaving, theme: &Theme, cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .absolute()
            .left_0()
            .right_0()
            .top(px(top + if height < 560. { 16. } else { 24. }))
            .flex()
            .justify_center()
            .child(page.part(2, div().child(self.chip(name, theme, cx))))
    }

    /// "Shows up as", which turns into a field where it stands.
    fn chip(&self, name: &SharedString, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let edit = self.edit.get().clamp(0., 1.);
        let glyph = |path, color| svg().path(path).size(px(18.)).flex_none().text_color(color);
        let clear = Rgba { a: 0., ..theme.accent };
        let row = div()
            .id("name")
            .w(px(self.chip.as_ref().map_or(COLUMN, Motion::get)))
            .h(px(40.))
            .px(px(14.))
            .flex()
            .items_center()
            .gap(px(10.))
            .rounded(px(16.))
            .border(px(1.5))
            .border_color(mix(clear, theme.accent, edit))
            .bg(theme.card)
            .text_size(px(14.))
            .line_height(px(20.))
            .overflow_hidden()
            .child(glyph(icon::LAPTOP, theme.muted).size(px(20.)))
            .child(div().flex_none().text_color(theme.muted).child("Shows up as"));
        let name_style = div().flex_1().min_w_0().font_weight(FontWeight::MEDIUM);
        let end = div()
            .id("save")
            .relative()
            .flex_none()
            .size(px(18.))
            .child(glyph(icon::EDIT, theme.muted).absolute().opacity(1. - edit))
            .child(glyph(icon::CHECK, theme.text).absolute().opacity(edit));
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
            .hover(|style| style.bg(theme.card_high))
            .focus_visible(|style| style.border_color(theme.accent))
            .on_click(cx.listener(|this, _, window, cx| this.start_editing(window, cx)))
            .child(name_style.truncate().child(name.clone()))
            .child(end)
    }

    fn approve(
        &self, top: f32, page: f32, theme: &Theme, cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let (account, _) = self.account.as_ref()?;
        let chats = self.chats.get().clamp(0., 1.);
        // Nothing comes in before the picture is out of its way.
        let part = |index: usize, element: Div| {
            let shown = ((page - 0.8 - index as f32 * 0.03) / 0.1).clamp(0., 1.);
            element.relative().top(px((1. - shown) * 10.)).opacity(shown)
        };
        // Left out once invisible: a screen reader would still read them.
        let heading = |text, opacity: f32| {
            (opacity > 0.).then(|| div().absolute().w_full().text_center().opacity(opacity).child(title(text, 28.)))
        };
        let titles = div()
            .relative()
            .w_full()
            .h(px(34.))
            .children(heading("Approve on your phone", 1. - chats * 2.))
            .children(heading("Getting your chats", chats * 2. - 1.));
        let cancel = div()
            .id("cancel")
            .role(Role::Button)
            .aria_label("Cancel")
            .w(px(180.))
            .h(px(44.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(20.))
            .border(px(1.5))
            .border_color(Rgba { a: 0., ..theme.accent })
            .bg(theme.card_high)
            .text_size(px(16.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.accent)
            .child("Cancel")
            .when(matches!(self.linking.read(cx).stage, Stage::Approve(_)), |button| {
                button
                    .tab_index(0)
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.divider))
                    .focus_visible(|style| style.border_color(theme.accent))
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
                .child(part(0, div().px(px(24.)).max_w_full().truncate().text_size(px(16.)).text_color(theme.muted).child(account.name.clone())))
                .child(part(1, div().mt(px(18.)).w_full().child(titles)))
                .when(chats < 1., |page| {
                    let hint = div().text_color(theme.muted).child("Tap Link there to finish.");
                    page.child(part(2, div().mt(px(6.)).child(hint.opacity(1. - chats))))
                        .child(part(3, div().mt(px(28.)).child(div().opacity(1. - chats).child(cancel))))
                }),
        )
    }
}

fn title(text: &'static str, height: f32) -> impl IntoElement {
    div()
        .id(text)
        .role(Role::Heading)
        .aria_label(text)
        .font_family(ui::DISPLAY)
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(height))
        .line_height(px(height + 6.))
        .child(text)
}

/// The chip's width at rest: icons, gaps and padding around its two texts.
fn chip_width(name: &SharedString, window: &Window) -> f32 {
    let width = |text: SharedString, weight| {
        let font = gpui::Font { weight, ..window.text_style().font() };
        let run = gpui::TextRun {
            len: text.len(),
            font,
            color: gpui::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        f32::from(window.text_system().shape_line(text, px(14.), &[run], None).width())
    };
    let texts = width("Shows up as".into(), FontWeight::NORMAL) + width(name.clone(), FontWeight::MEDIUM);
    (texts + 28. + 3. + 20. + 18. + 30.).ceil() + 1.
}

/// The point a share `t` of the way round a rounded square, from the middle of its top edge.
fn around(side: f32, radius: f32, t: f32) -> Point<Pixels> {
    let straight = side - 2. * radius;
    let bend = radius * std::f32::consts::FRAC_PI_2;
    let quarter = straight + bend;
    let along = t.rem_euclid(1.) * 4. * quarter + straight / 2.;
    let (edge, along) = ((along / quarter) as usize % 4, along % quarter);
    // Along the top edge, then round its right corner; the other edges are this one turned.
    let half = side / 2.;
    let (x, y) = if along <= straight {
        (along - straight / 2., -half)
    } else {
        let (sin, cos) = ((along - straight) / radius).sin_cos();
        (straight / 2. + radius * sin, -half + radius * (1. - cos))
    };
    let (x, y) = [(x, y), (-y, x), (-x, -y), (y, -x)][edge];
    point(px(half + x), px(half + y))
}

fn initials(name: &str) -> String {
    name.split_whitespace().take(2).filter_map(|word| word.chars().next()).flat_map(char::to_uppercase).collect()
}

/// The colour Android gives the same account.
// ponytail: letters only. The account's own picture is AVIF and shows once 3.1 can decode it.
fn avatar_color(ipk: &[u8]) -> Rgba {
    const PALETTE: [u32; 8] =
        [0xB74459, 0x9A5527, 0x387A51, 0x237A80, 0x376FB0, 0x7355AC, 0xA24882, 0x546A83];
    let hash = ipk
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 15])
        .fold(0i32, |hash, digit| hash.wrapping_mul(31).wrapping_add(b"0123456789abcdef"[digit as usize] as i32));
    rgb(PALETTE[hash.rem_euclid(8) as usize])
}
