//! Chooses which part of an attached video goes.

use std::fs::File;
use std::io::Read as _;
use std::io::Seek as _;
use std::io::SeekFrom;
use std::path::Path;

use gpui::App;
use gpui::Corners;
use gpui::DismissEvent;
use gpui::Focusable;
use gpui::FontWeight;
use gpui::Hsla;
use gpui::RenderImage;
use gpui::fill;
use gpui::rgb;
use gpui::size;
use gpui::svg;
use platform::Film;
use session::outbox::Item;
use session::outbox::Source;
use ui::FocusNext;
use ui::FocusPrevious;
use ui::Squircle;
use ui::button;
use ui::clear;
use ui::focused;
use ui::icon;
use ui::next_within;

use super::*;
use crate::composer::stay;
use crate::media::clock;
use crate::viewer::cover;

const WIDE: f32 = 560.;
pub const STRIP: f32 = 52.;
/// The handles are as wide, beside the part they hold.
const GRIP: f32 = 12.;
pub const FRAMES: usize = 10;
/// The shortest part that can be sent.
const LEAST: f32 = 1.;

/// Whether anything could be cut off.
pub fn can_trim(item: &Item) -> bool {
    item.ms as f32 / 1000. > LEAST * 2. && matches!(item.source, Source::Path(_))
}

pub struct Trim {
    chat:   Entity<Conversation>,
    /// The attached one.
    id:     Id,
    long:   f32,
    shape:  (f32, f32),
    part:   [f32; 2],
    at:     f32,
    on:     bool,
    film:   Option<Film>,
    frames: Vec<Arc<RenderImage>>,
    /// The handle that is held, and how far beside it the pointer took it.
    held:   Option<(usize, f32)>,
    line:   Rc<std::cell::Cell<Bounds<Pixels>>>,
    ends:   [FocusHandle; 2],
    all:    FocusHandle,
    does:   [FocusHandle; 2],
    _work:  [Task<()>; 2],
}

impl EventEmitter<DismissEvent> for Trim {}

impl Focusable for Trim {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.all.clone()
    }
}

fn open(path: &Path, mime: &str) -> Option<Film> {
    let mut file = File::open(path).ok()?;
    Film::open(file.metadata().ok()?.len(), mime, move |at, out| {
        file.seek(SeekFrom::Start(at)).ok()?;
        file.read(out).ok()
    })
}

impl Conversation {
    pub(crate) fn trim(&mut self, id: &Id, window: &mut Frame, cx: &mut Context<Self>) {
        let Some(item) = self.composer.chosen(id).filter(|it| can_trim(it)).cloned() else { return };
        let (Source::Path(path), Some((wide, tall)), chat) = (item.source, item.size, cx.entity()) else { return };
        let (id, scale) = (id.clone(), window.scale_factor());
        let trim = cx.new(|cx| {
            let long = item.ms as f32 / 1000.;
            let part = item.cut.map_or([0., long], |(from, to)| [from as f32 / 1000., to as f32 / 1000.]);
            let film = cx.background_spawn({
                let path = path.clone();
                async move { open(&path, &item.mime) }
            });
            let film = cx.spawn(async move |this: WeakEntity<Trim>, cx| {
                let film = film.await;
                this.update(cx, |this, cx| {
                    this.film = film;
                    this.seek(this.part[0]);
                    cx.notify();
                })
                .ok();
            });
            let frames = cx.spawn(async move |this: WeakEntity<Trim>, cx| {
                for i in 0..FRAMES {
                    let (path, at) = (path.clone(), long as f64 * (i as f64 + 0.5) / FRAMES as f64);
                    let frame = cx.background_spawn(async move {
                        let (rgba, wide, tall) = platform::video_pixels(&path, at, 256)?;
                        let side = [WIDE / FRAMES as f32, STRIP].map(|side| (side * scale) as u32);
                        ui::cut(image::RgbaImage::from_raw(wide, tall, rgba)?, (side[0], side[1]), [0.; 4])
                    });
                    let Some(frame) = frame.await else { continue };
                    let put = |this: &mut Trim, cx: &mut Context<Trim>| {
                        this.frames.push(Arc::new(frame));
                        cx.notify();
                    };
                    if this.update(cx, put).is_err() {
                        return;
                    }
                }
            });
            cx.on_release(|this: &mut Trim, cx| this.frames.drain(..).for_each(|frame| cx.drop_image(frame, None))).detach();
            let handle = |cx: &mut Context<Trim>| cx.focus_handle().tab_stop(true);
            Trim {
                chat,
                id,
                long,
                shape: (wide as f32, tall as f32),
                at: part[0],
                part,
                on: false,
                film: None,
                frames: vec![],
                held: None,
                line: Rc::default(),
                ends: [handle(cx), handle(cx)],
                all: cx.focus_handle(),
                does: [handle(cx), handle(cx)],
                _work: [film, frames],
            }
        });
        let popup = cx.new(|cx| Popup::view(None, trim, window, cx));
        cx.emit(Event::Open(popup));
    }

    fn set_cut(&mut self, id: &Id, cut: Option<(u32, u32)>, cx: &mut Context<Self>) {
        let Some(mut item) = self.composer.chosen(id).filter(|it| it.cut != cut).cloned() else { return };
        // It may be sent before its picture is there.
        item.cut = cut;
        self.composer.replace(id, item.clone());
        cx.notify();
        let (id, made) = (id.clone(), cx.background_spawn(async move {
            item.cut(cut);
            item
        }));
        cx.spawn(async move |this, cx| {
            let item = made.await;
            this.update(cx, |this, cx| {
                if this.composer.chosen(&id).is_some_and(|it| it.cut == cut) {
                    this.composer.replace(&id, item);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }
}

impl Trim {
    fn seek(&mut self, to: f32) {
        self.at = to;
        if let Some(film) = &mut self.film {
            film.seek(to);
        }
    }

    fn play(&mut self, on: bool, cx: &mut Context<Self>) {
        self.on = on && self.film.is_some();
        if self.on {
            voice::Voice::get(cx).update(cx, |voice, cx| voice.pause(cx));
            if self.at >= self.part[1] - 0.05 || self.at < self.part[0] {
                self.seek(self.part[0]);
            }
        }
        if let Some(film) = &mut self.film {
            film.play(self.on);
        }
        cx.notify();
    }

    /// Moves one end, and shows the picture there.
    fn set(&mut self, end: usize, to: f32, cx: &mut Context<Self>) {
        self.play(false, cx);
        self.part = moved(self.part, end, to, self.long, LEAST);
        self.seek(self.part[end]);
    }

    fn done(&mut self, cx: &mut Context<Self>) {
        let [from, to] = self.part.map(|at| (at * 1000.).round() as u32);
        let whole = from == 0 && self.part[1] >= self.long;
        let id = self.id.clone();
        self.chat.update(cx, |chat, cx| chat.set_cut(&id, (!whole).then_some((from, to)), cx));
        cx.emit(DismissEvent);
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Frame, cx: &mut Context<Self>) {
        let end = self.ends.iter().position(|it| it.is_focused(window));
        let by = if event.keystroke.modifiers.shift { 1. } else { 0.1 };
        match (event.keystroke.key.as_str(), end) {
            ("left", Some(end)) => self.set(end, self.part[end] - by, cx),
            ("right", Some(end)) => self.set(end, self.part[end] + by, cx),
            ("space", _) if !self.does.iter().any(|it| it.is_focused(window)) => self.play(!self.on, cx),
            ("enter", _) if !self.does.iter().any(|it| it.is_focused(window)) => self.done(cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn drag(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let Some((end, beside)) = self.held else { return };
        let line = self.line.get();
        let to = f32::from(x - line.left()) - beside;
        self.set(end, to / f32::from(line.size.width).max(1.) * self.long, cx);
    }

    /// Takes the end that is nearer.
    fn grab(&mut self, x: Pixels, window: &mut Frame, cx: &mut Context<Self>) {
        let line = self.line.get();
        let ends = self.part.map(|at| at / self.long * f32::from(line.size.width));
        let x_in = f32::from(x - line.left());
        let end = (x_in > (ends[0] + ends[1]) / 2.) as usize;
        let near = (x_in - ends[end]).abs() <= GRIP * 1.5;
        self.held = Some((end, if near { x_in - ends[end] } else { 0. }));
        self.ends[end].focus(window, cx);
        self.drag(x, cx);
    }
}

/// One end moved, no further than the other one lets it.
pub fn moved([from, to]: [f32; 2], end: usize, at: f32, long: f32, least: f32) -> [f32; 2] {
    match end {
        0 => [at.clamp(0., (to - least).max(0.)), to],
        _ => [from, at.clamp((from + least).min(long), long)],
    }
}

impl Render for Trim {
    fn render(&mut self, window: &mut Frame, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(window);
        if let Some(film) = &mut self.film {
            film.step();
            if let Some((at, _, runs)) = film.at().filter(|_| self.on) {
                self.at = at.max(self.part[0]);
                self.on = runs;
            }
            if self.on && self.at >= self.part[1] {
                self.play(false, cx);
                self.seek(self.part[1]);
            }
            // The picture of a new place comes a little later.
            window.request_animation_frame();
        }
        let room = window.viewport_size();
        let wide = WIDE.min(f32::from(room.width) - 40.);
        let tall = ((wide - 12.) * self.shape.1 / self.shape.0).min(f32::from(room.height) - 250.).clamp(120., 380.);
        let film = self.film.as_ref().and_then(Film::paint).map(|film| film.size_full());
        let away = self.film.is_some() && !self.on;
        let disc = away.then(|| {
            let shade = bubble::SHADE;
            let disc = div().relative().size(px(48.)).flex().items_center().justify_center().child(surface(48. / 2.875, move |_, _| (shade, clear(shade))));
            let disc = disc.child(div().relative().child(svg().path(icon::media::filled::PLAY).size(px(24.)).text_color(rgb(0xFFFFFF))));
            div().absolute().top_0().size_full().flex().items_center().justify_center().child(disc)
        });
        let corners = canvas(|_, _, _| (), move |bounds, _, window, _| Squircle::new(bounds, px(16.)).shade(bounds, theme.card, window));
        let stage = div()
            .id("trimmed video")
            .role(Role::Button)
            .aria_label(if self.on { "Pause" } else { "Play" })
            .relative()
            .mt(px(10.))
            .h(px(tall))
            .overflow_hidden()
            .bg(gpui::black())
            .cursor_pointer()
            .children(film)
            .children(disc)
            .child(corners.absolute().top_0().size_full())
            .on_click(cx.listener(|this, _, _, cx| this.play(!this.on, cx)));

        let strip = strip(self.long, self.part, self.at, self.frames.clone(), &self.ends, self.line.clone(), theme);
        let ends = ["Start", "End"].into_iter().enumerate().map(|(i, name)| {
            div().id(name).role(Role::Slider).aria_label(format!("{name}, {}", said(self.part[i]))).track_focus(&self.ends[i]).absolute().size(px(1.))
        });
        let strip = div()
            .id("trim strip")
            .relative()
            .mt(px(12.))
            .h(px(STRIP))
            .px(px(GRIP))
            .cursor(CursorStyle::ResizeLeftRight)
            .children(ends)
            .child(strip.size_full())
            .child(followed(self.held.is_some(), cx, |this, at, cx| this.drag(at.x, cx)))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, event: &MouseDownEvent, window, cx| this.grab(event.position.x, window, cx)));
        let long = said(self.part[1] - self.part[0]);
        let small = |text: String| div().w(px(70.)).child(text);
        let times = div()
            .mt(px(6.))
            .px(px(GRIP))
            .flex()
            .justify_between()
            .text_size(px(12.))
            .text_color(theme.muted)
            .child(small(said(self.part[0])))
            .child(div().text_color(theme.text).font_weight(FontWeight::MEDIUM).child(long))
            .child(small(said(self.part[1])).text_right());
        let [cancel, done] = &self.does;
        let cancel = button("Cancel", false, cancel, theme).flex_1().on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)));
        let done = button("Done", true, done, theme).flex_1().on_click(cx.listener(|this, _, _, cx| this.done(cx)));
        div()
            .id("trim")
            .role(Role::Dialog)
            .aria_label("Trim video")
            .track_focus(&self.all)
            .w(px(wide))
            .p(px(6.))
            .on_mouse_down(MouseButton::Left, stay)
            .on_key_down(cx.listener(Self::key))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.held = None))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, _| this.held = None))
            .on_action(cx.listener(|this, _: &FocusNext, window, cx| next_within(&this.all, false, window, cx)))
            .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| next_within(&this.all, true, window, cx)))
            .child(div().px(px(4.)).pt(px(4.)).text_size(px(16.)).line_height(px(22.)).font_weight(FontWeight::SEMIBOLD).child("Trim video"))
            .child(stage)
            .child(strip)
            .child(times)
            .child(div().mt(px(10.)).flex().gap(px(8.)).child(cancel).child(done))
    }
}

/// Follows a held pointer beyond the dialog too.
pub fn followed<T: 'static>(held: bool, cx: &mut Context<T>, drag: fn(&mut T, Point<Pixels>, &mut Context<T>)) -> impl IntoElement {
    let this = cx.weak_entity();
    canvas(|_, _, _| (), move |_, _, window, _| {
        if held {
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                if phase.capture() && event.dragging() {
                    this.update(cx, |this, cx| drag(this, event.position, cx)).ok();
                }
            });
        }
    })
    .absolute()
}

/// Pictures of all of it, with a frame around the part that stays. `line` hears where they are.
pub fn strip(
    long: f32, part: [f32; 2], at: f32, frames: Vec<Arc<RenderImage>>, rings: &[FocusHandle; 2], line: Rc<std::cell::Cell<Bounds<Pixels>>>,
    theme: Theme,
) -> gpui::Canvas<()> {
    let rings = rings.clone();
    let (accent, dim, back, card) = (theme.accent_fill, Rgba { a: 0.72, ..theme.card }, theme.grouped_page, theme.card);
    canvas(move |bounds, _, _| line.set(bounds), move |bounds: Bounds<Pixels>, _, window, _| {
        let across = bounds.size.width;
        let whole = Bounds::new(bounds.origin - point(px(GRIP), px(0.)), size(across + px(2. * GRIP), bounds.size.height));
        Squircle::new(whole, px(13.)).fill(back, window);
        let each = across / FRAMES as f32;
        for (i, frame) in frames.iter().enumerate() {
            let cell = Bounds::new(point(bounds.left() + each * i as f32, bounds.top()), size(each, bounds.size.height));
            let own = frame.size(0).map(|side| i32::from(side) as f32);
            window.paint_image(cell, cover((own.width, own.height), cell), Corners::default(), frame.clone(), 0, false).ok();
        }
        let place = |at: f32| bounds.left() + across * (at / long);
        let [from, to] = part.map(place);
        let quad = |left: Pixels, right: Pixels, color: Hsla, window: &mut Frame| {
            window.paint_quad(fill(Bounds::from_corners(point(left, bounds.top()), point(right, bounds.bottom())), color));
        };
        quad(bounds.left(), from, dim.into(), window);
        quad(to, bounds.right(), dim.into(), window);
        Squircle::new(whole, px(13.)).shade(whole, card, window);
        let frame = Bounds::from_corners(point(from - px(GRIP), bounds.top()), point(to + px(GRIP), bounds.bottom()));
        for y in [frame.top(), frame.bottom() - px(3.)] {
            window.paint_quad(fill(Bounds::new(point(from, y), size(to - from, px(3.))), accent));
        }
        for (i, x) in [from - px(GRIP), to].into_iter().enumerate() {
            let grip = Bounds::new(point(x, bounds.top()), size(px(GRIP), bounds.size.height));
            let round = if i == 0 { [0., 0., 10., 10.] } else { [10., 10., 0., 0.] };
            Squircle::uneven(grip, round).fill(accent, window);
            let mark = Bounds::centered_at(grip.center(), size(px(2.5 + focused(&rings[i], window)), px(16.)));
            window.paint_quad(fill(mark, rgb(0xFFFFFF)).corner_radii(px(1.25)));
        }
        if at > part[0] && at < part[1] {
            let line = Bounds::centered_at(point(place(at), bounds.center().y), size(px(2.), bounds.size.height - px(6.)));
            window.paint_quad(fill(line, rgb(0xFFFFFF)));
        }
    })
}

/// 1:04.2
fn said(at: f32) -> String {
    let tenths = (at * 10.).round() as u32;
    format!("{}.{}", clock(tenths / 10), tenths % 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ends_stay_apart() {
        assert_eq!(moved([0., 10.], 0, 9.8, 10., 1.), [9., 10.]);
        assert_eq!(moved([4., 10.], 1, 1., 10., 1.), [4., 5.]);
        assert_eq!(moved([4., 10.], 1, 99., 10., 1.), [4., 10.]);
        assert_eq!(said(64.24), "1:04.2");
    }
}
