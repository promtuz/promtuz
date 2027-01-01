//! A video in the viewer, and the bar it is steered with.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;
use std::time::Instant;

use gpui::AnyElement;
use gpui::Bounds;
use gpui::Context;
use gpui::MouseButton;
use gpui::MouseDownEvent;
use gpui::MouseMoveEvent;
use gpui::MouseUpEvent;
use gpui::Pixels;
use gpui::Rgba;
use gpui::Role;
use gpui::Task;
use gpui::Window as Frame;
use gpui::canvas;
use gpui::div;
use gpui::fill;
use gpui::point;
use gpui::prelude::*;
use gpui::px;
use gpui::rgb;
use gpui::size;
use gpui::svg;
use platform::Film;
use ui::Cue;
use ui::Motion;
use ui::clear;
use ui::clip;
use ui::icon;
use ui::play;
use ui::surface;

use crate::media::Sort;
use crate::media::clock;
use crate::message::Id;
use crate::viewer::Viewer;
use crate::voice::Voice;

/// The bar and what else lies on the video go after this long without the pointer.
const REST: Duration = Duration::from_millis(2500);
/// The picture of a new place comes a little later.
const LATE: Duration = Duration::from_millis(700);
const WHITE: u32 = 0xFFFFFF;

pub struct Showing {
    item:    Id,
    film:    Option<Film>,
    /// It can't be played.
    bad:     bool,
    on:      bool,
    at:      f32,
    long:    f32,
    seen:    bool,
    /// The place in the bar is held, and it goes on after.
    dragged: Option<bool>,
    sought:  Option<Instant>,
    _open:   Task<()>,
}

/// What stays from one video to the next.
pub struct Films {
    pub now:   Option<Showing>,
    pub muted: bool,
    /// When the pointer last moved.
    pub stir:  Instant,
    pub bar:   Motion,
    line:      Rc<Cell<Bounds<Pixels>>>,
    /// The window was made full by us.
    grown:     bool,
}

fn open(chat: Id, file: [u8; 32], mime: &str) -> Option<Film> {
    if pz::api::messaging::get_conversation(chat.clone()).ok()??.locked {
        let reader = pz::api::media::open_private_media(chat, file.to_vec()).ok()?;
        return Film::open(reader.size(), mime, move |at, out| {
            let part = reader.read(at, out.len().min(1024 * 1024) as u32).ok()?;
            out[..part.len()].copy_from_slice(&part);
            Some(part.len())
        });
    }
    let mut reader = pz::transfer::Reader::open(&file).ok()?;
    Film::open(reader.size(), mime, move |at, out| {
        let part = reader.at(at).ok()?;
        let len = part.len().min(out.len());
        out[..len].copy_from_slice(&part[..len]);
        Some(len)
    })
}

impl Films {
    pub fn new(now: Instant) -> Self {
        Self { now: None, muted: false, stir: now, bar: Motion::smooth(1., 0.3), line: Rc::default(), grown: false }
    }

    /// The video of that message, once there is a picture of it.
    pub fn picture(&self, item: &Id) -> Option<AnyElement> {
        let now = self.now.as_ref().filter(|now| now.item == *item && now.seen)?;
        Some(now.film.as_ref()?.paint()?.size_full().into_any_element())
    }
}

impl Viewer {
    pub(crate) fn is_film(&self) -> bool {
        self.shots[self.at].media.sort == Sort::Video
    }

    /// Opens the video that is in front, and takes its next picture. Returns whether it moves.
    pub(crate) fn step_film(&mut self, dt: f32, cx: &mut Context<Self>) -> bool {
        let clock = cx.background_executor().now();
        let media = &self.shots[self.at].media;
        if self.films.now.as_ref().map(|now| &now.item) != self.is_film().then_some(&media.item) {
            self.films.now = media.file.filter(|_| self.is_film()).map(|file| {
                let (item, mime) = (media.item.clone(), media.mime.clone());
                let chat = self.id.clone();
                let film = cx.background_spawn(async move { open(chat, file, &mime) });
                let _open = cx.spawn({
                    let item = item.clone();
                    async move |this, cx| {
                        let film = film.await;
                        this.update(cx, |this, cx| {
                            let muted = this.films.muted;
                            let Some(now) = this.films.now.as_mut().filter(|now| now.item == item) else { return };
                            (now.bad, now.film) = (film.is_none(), film);
                            if let Some(film) = &mut now.film {
                                film.mute(muted);
                            }
                            this.films.stir = cx.background_executor().now();
                            this.play(cx);
                        })
                        .ok();
                    }
                });
                Showing { item, film: None, bad: false, on: false, at: 0., long: 0., seen: false, dragged: None, sought: None, _open }
            });
        }
        let mut moving = false;
        let mut on = false;
        if let Some(Showing { film: Some(film), seen, at: place, long: all, on: plays, dragged, sought, bad, .. }) = &mut self.films.now {
            *seen |= film.step().is_some();
            match film.at() {
                Some((at, long, runs)) => {
                    *all = long;
                    if dragged.is_none() {
                        *place = at;
                    }
                    *plays &= runs;
                },
                None => (*bad, *plays) = (true, false),
            }
            sought.take_if(|since| clock - *since > LATE);
            on = *plays;
            moving = on || sought.is_some();
        }
        let shown = !on || clock.saturating_duration_since(self.films.stir) < REST;
        moving | self.films.bar.step(shown as u8 as f32, dt)
    }

    /// Or pauses it.
    pub(crate) fn play(&mut self, cx: &mut Context<Self>) {
        let Some(now) = &mut self.films.now else { return };
        let Some(film) = &mut now.film else { return };
        now.on = !now.on && !self.closing;
        if now.on {
            Voice::get(cx).update(cx, |voice, cx| voice.pause(cx));
            if now.long > 0. && now.at >= now.long - 0.3 {
                film.seek(0.);
            }
        }
        film.play(now.on);
        cx.notify();
    }

    /// Nothing is heard once it closes, and the window gets its size back.
    pub(crate) fn end_film(&mut self, window: &mut Frame) {
        if let Some(now) = &mut self.films.now {
            now.on = false;
            now.film.iter_mut().for_each(|film| film.play(false));
        }
        if std::mem::take(&mut self.films.grown) && window.is_fullscreen() {
            window.toggle_fullscreen();
        }
    }

    pub(crate) fn mute(&mut self, cx: &mut Context<Self>) {
        self.films.muted = !self.films.muted;
        if let Some(film) = self.films.now.as_mut().and_then(|now| now.film.as_mut()) {
            film.mute(self.films.muted);
        }
        cx.notify();
    }

    pub(crate) fn grow(&mut self, window: &mut Frame, cx: &mut Context<Self>) {
        self.films.grown = !window.is_fullscreen();
        window.toggle_fullscreen();
        cx.notify();
    }

    fn seek_to(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let line = self.films.line.get();
        let Some(now) = &mut self.films.now else { return };
        now.at = (f32::from(x - line.left()) / f32::from(line.size.width).max(1.)).clamp(0., 1.) * now.long;
        now.sought = Some(cx.background_executor().now());
        if let Some(film) = &mut now.film {
            film.seek(now.at);
        }
        cx.notify();
    }

    fn drag_line(&mut self, x: Pixels, cx: &mut Context<Self>) {
        if let Some(now) = self.films.now.as_mut().filter(|now| now.dragged.is_none()) {
            now.dragged = Some(std::mem::take(&mut now.on));
            now.film.iter_mut().for_each(|film| film.play(false));
        }
        self.seek_to(x, cx);
    }

    fn drop_line(&mut self, cx: &mut Context<Self>) {
        let Some(now) = &mut self.films.now else { return };
        let Some(on) = now.dragged.take() else { return };
        now.on = on;
        now.film.iter_mut().for_each(|film| film.play(on));
        cx.notify();
    }

    pub(crate) fn film_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let now = self.films.now.as_ref()?;
        let white = rgb(WHITE);
        let back = || surface(16., |_, _| (Rgba { a: 0.94, ..rgb(0x1A1C1F) }, clear(rgb(0x1A1C1F))));
        let place = div().absolute().bottom(px(14.)).left_0().right_0().px(px(24.)).flex().justify_center();
        if now.bad {
            let words = div().relative().px(px(16.)).py(px(10.)).child(back()).child(div().relative().child("This video can’t be played here"));
            return Some(place.child(words).into_any_element());
        }
        let tool = |label: &'static str, mark: AnyElement, act: fn(&mut Self, &mut Frame, &mut Context<Self>)| {
            div()
                .id(label)
                .role(Role::Button)
                .aria_label(label)
                .relative()
                .flex_none()
                .size(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .child(surface(11., |over, _| (if over { rgb(0x3A3C40) } else { clear(rgb(0x3A3C40)) }, clear(rgb(0)))))
                .child(div().relative().child(mark))
                .on_click(cx.listener(move |this, _, window, cx| act(this, window, cx)))
        };
        let far = if now.long > 0. { (now.at / now.long).clamp(0., 1.) } else { 0. };
        let (kept, dragged, this) = (self.films.line.clone(), now.dragged.is_some(), cx.entity());
        let line = canvas(move |bounds, _, _| kept.set(bounds), move |bounds: Bounds<Pixels>, _, window, _| {
            let bar = |wide: Pixels| Bounds::new(point(bounds.left(), bounds.center().y - px(2.)), size(wide, px(4.)));
            window.paint_quad(fill(bar(bounds.size.width), Rgba { a: 0.25, ..white }).corner_radii(px(2.)));
            window.paint_quad(fill(bar(bounds.size.width * far), white).corner_radii(px(2.)));
            let side = px(if dragged { 14. } else { 10. });
            let knob = Bounds::centered_at(point(bounds.left() + bounds.size.width * far, bounds.center().y), size(side, side));
            window.paint_quad(fill(knob, white).corner_radii(side / 2.));
            let up = this.clone();
            window.on_mouse_event(move |_: &MouseUpEvent, _, _, cx| up.update(cx, |this, cx| this.drop_line(cx)));
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                this.update(cx, |this, cx| match this.films.now.as_ref().and_then(|now| now.dragged) {
                    Some(_) if !phase.bubble() => {},
                    Some(_) if event.dragging() => this.seek_to(event.position.x, cx),
                    // Let go outside of the window.
                    Some(_) => this.drop_line(cx),
                    None => {},
                });
            });
        });
        let line = div()
            .id("film-line")
            .role(Role::Slider)
            .aria_label("Place in the video")
            .flex_1()
            .h(px(24.))
            .cursor_pointer()
            .child(line.size_full())
            .on_mouse_down(MouseButton::Left, cx.listener(|this, event: &MouseDownEvent, _, cx| this.drag_line(event.position.x, cx)));
        // The numbers keep their place while they count.
        let time = |secs: f32, faint: f32| {
            div().flex_none().min_w(px(34.)).text_size(px(12.)).text_color(Rgba { a: faint, ..white }).child(clock(secs as u32))
        };
        let (mark, label) = if now.on || now.dragged == Some(true) { (icon::media::filled::PAUSE, "Pause") } else { (icon::media::filled::PLAY, "Play") };
        let says = if self.films.muted { "Sound on" } else { "Sound off" };
        let still = |path| svg().path(path).size(px(19.)).text_color(white).into_any_element();
        let sound = play(clip::MUTE, Cue::While(self.films.muted), 19., white).into_any_element();
        let row = div()
            .relative()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(8.))
            .h(px(46.))
            .child(tool(label, still(mark), |this, _, cx| this.play(cx)))
            .child(time(now.at, 1.))
            .child(line)
            .child(time(now.long, 0.6).ml(px(4.)))
            .child(tool(says, sound, |this, _, cx| this.mute(cx)).id("sound"))
            .child(tool("Full screen", still(icon::actions::outlined::EXPAND), Self::grow));
        let bar = div()
            .id("film-bar")
            .relative()
            .w_full()
            .max_w(px(620.))
            .occlude()
            .on_mouse_move(cx.listener(|this, _, _, cx| this.films.stir = cx.background_executor().now()))
            .child(back())
            .child(row);
        Some(place.child(bar).into_any_element())
    }
}
