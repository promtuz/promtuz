//! A photo or a video over the whole window. It grows out of its bubble and goes back into it.

use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

use gpui::AnyElement;
use gpui::App;
use gpui::Bounds;
use gpui::Context;
use gpui::Corners;
use gpui::DismissEvent;
use gpui::Entity;
use gpui::EntityId;
use gpui::EventEmitter;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::KeyDownEvent;
use gpui::MouseButton;
use gpui::MouseDownEvent;
use gpui::MouseMoveEvent;
use gpui::MouseUpEvent;
use gpui::PinchEvent;
use gpui::Pixels;
use gpui::Point;
use gpui::Render;
use gpui::RenderImage;
use gpui::Rgba;
use gpui::Role;
use gpui::ScrollDelta;
use gpui::ScrollEvent;
use gpui::SharedString;
use gpui::Size;
use gpui::TouchPhase;
use gpui::Window as Frame;
use gpui::black;
use gpui::canvas;
use gpui::div;
use gpui::point;
use gpui::prelude::*;
use gpui::px;
use gpui::rgb;
use gpui::size;
use gpui::svg;
use ui::Cue;
use ui::FULL;
use ui::Motion;
use ui::Popup;
use ui::clear;
use ui::clip;
use ui::frame_time;
use ui::icon;
use ui::play;
use ui::surface;

use crate::Conversation;
use crate::Event;
use crate::bubble::SHADE;
use crate::film::Films;
use crate::media::Media;
use crate::media::Sort;
use crate::media::State;
use crate::message::Id;
use crate::message::day;
use crate::pictures::Pictures;
use crate::pictures::Shows;
use crate::shared::Shared;

/// Above and below a picture.
const TOP: f32 = 60.;
const BOTTOM: f32 = 64.;
const GAP: f32 = 40.;
const CLOSEST: f32 = 8.;

pub struct Shot {
    pub media: Media,
    pub who:   SharedString,
    pub when:  SharedString,
    pub words: SharedString,
}

/// Moves to where it should be, and can be put there at once.
struct Place {
    now: Motion,
    to:  f32,
}

impl Place {
    fn new(at: f32) -> Self {
        Self { now: Motion::smooth(at, 0.35), to: at }
    }

    fn put(&mut self, at: f32) {
        self.to = at;
        self.now.jump(at);
    }

    fn step(&mut self, dt: f32) -> bool {
        self.now.step(self.to, dt)
    }
}

pub struct Viewer {
    chat:     Entity<Conversation>,
    /// Where the pictures are, if not in their bubbles.
    shared:   Option<Entity<Shared>>,
    pub(crate) id: Id,
    pub shots: Vec<Shot>,
    pub at:   usize,
    pub films: Films,
    /// The place in the row of all pictures.
    along:    Motion,
    pictures: Pictures,
    /// What the bubble shows, until the whole picture is there.
    small:    Option<(Id, Arc<RenderImage>)>,
    /// 0 in its bubble, 1 here.
    open:     Motion,
    pub closing: bool,
    zoom:     Place,
    aside:    [Place; 2],
    /// It is read in full once it was made larger.
    sharp:    bool,
    /// How far it is dragged down or up to let go of it.
    pull:     Place,
    /// Where the pointer went down, and where it was last.
    held:     Option<(Point<Pixels>, Point<Pixels>)>,
    /// Whether the last click was on this picture too.
    pressed:  bool,
    /// How far a swipe is, whether it has turned a page, and when it last moved.
    swipe:    (f32, bool, Instant),
    /// When this picture was copied.
    copied:   Option<Instant>,
    focus:    FocusHandle,
    drawn:    Option<Instant>,
}

impl EventEmitter<DismissEvent> for Viewer {}

impl Focusable for Viewer {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Shows for Viewer {
    fn pictures(&mut self) -> &mut Pictures {
        &mut self.pictures
    }
}

impl Conversation {
    pub(crate) fn view_photo(&mut self, item: &Id, window: &mut Frame, cx: &mut Context<Self>) {
        let rows = self.stage.rows.iter().filter(|row| !row.leaving);
        // ponytail: only what is loaded around here; page on through core when someone runs out of it.
        let shots: Vec<_> = rows
            .flat_map(|row| {
                let message = &row.message;
                let who = match &message.from {
                    _ if message.ours => "You".into(),
                    Some(from) => from.name.clone(),
                    None => self.name.clone(),
                };
                let when: SharedString = format!("{}, {}", day(message.at), message.time).into();
                let photos = message.media.iter().filter(|it| matches!(it.sort, Sort::Photo | Sort::Video) && it.state == State::Here);
                photos.map(move |media| Shot { media: media.clone(), who: who.clone(), when: when.clone(), words: message.text.clone() })
            })
            .collect();
        let Some(at) = shots.iter().position(|shot| shot.media.item == *item) else { return };
        let small = self.pictures.get(item).and_then(|it| it.image.clone());
        self.view(shots, at, small, None, window, cx);
    }

    pub(crate) fn view(&mut self, shots: Vec<Shot>, at: usize, small: Option<Arc<RenderImage>>, shared: Option<Entity<Shared>>, window: &mut Frame, cx: &mut Context<Self>) {
        self.rest_take();
        let (chat, id, item) = (cx.entity(), self.chat.clone(), shots[at].media.item.clone());
        let (small, home) = (small.map(|image| (item.clone(), image)), shared.clone());
        let viewer = cx.new(|cx| {
            let me = cx.entity_id();
            cx.on_release(move |this: &mut Viewer, cx| {
                this.pictures.clear(cx);
                // Another one may be open already.
                this.set_home(cx, |viewing| drop(viewing.take_if(|(_, of)| *of == me)));
            })
            .detach();
            Viewer {
                chat,
                shared,
                id,
                along: Motion::smooth(at as f32, 0.4),
                shots,
                at,
                films: Films::new(cx.background_executor().now()),
                pictures: Pictures::default(),
                small,
                open: Motion::smooth(0., FULL),
                closing: false,
                zoom: Place::new(1.),
                aside: [Place::new(0.), Place::new(0.)],
                sharp: false,
                pull: Place::new(0.),
                held: None,
                pressed: false,
                swipe: (0., false, Instant::now()),
                copied: None,
                focus: cx.focus_handle(),
                drawn: None,
            }
        });
        let me = viewer.entity_id();
        match home {
            Some(home) => home.update(cx, |home, _| home.viewing = Some((item, me))),
            None => self.viewing = Some((item, me)),
        }
        let popup = cx.new(|cx| Popup::full(viewer, Viewer::close, window, cx));
        cx.emit(Event::Open(popup));
    }
}

pub fn between(from: Bounds<Pixels>, to: Bounds<Pixels>, t: f32) -> Bounds<Pixels> {
    let at = |a: Pixels, b: Pixels| a + (b - a) * t;
    let origin = point(at(from.origin.x, to.origin.x), at(from.origin.y, to.origin.y));
    Bounds::new(origin, size(at(from.size.width, to.size.width), at(from.size.height, to.size.height)))
}

/// All of a picture with these sides, so that it fills the box.
pub fn cover((wide, tall): (f32, f32), over: Bounds<Pixels>) -> Bounds<Pixels> {
    let scale = (f32::from(over.size.width) / wide).max(f32::from(over.size.height) / tall);
    Bounds::centered_at(over.center(), size(px(wide * scale), px(tall * scale)))
}

impl Viewer {
    fn close(&mut self, window: &mut Frame, cx: &mut Context<Self>) {
        if !std::mem::replace(&mut self.closing, true) {
            self.end_film(window);
            self.held = None;
            // The pointer may have been faster than the picture.
            (self.pull.to, self.zoom.to) = (self.pull.now.get(), self.zoom.now.get());
            self.aside.iter_mut().for_each(|it| it.to = it.now.get());
            cx.emit(DismissEvent);
            cx.notify();
        }
    }

    /// Tells where the picture came from that it isn't there now.
    fn set_home(&self, cx: &mut App, set: impl FnOnce(&mut Option<(Id, EntityId)>)) {
        match &self.shared {
            Some(shared) => shared.update(cx, |shared, cx| {
                set(&mut shared.viewing);
                cx.notify();
            }),
            None => self.chat.update(cx, |chat, cx| {
                set(&mut chat.viewing);
                cx.notify();
            }),
        }
    }

    fn go(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(at) = self.at.checked_add_signed(by).filter(|at| *at < self.shots.len()) else {
            // There is nothing more on this side.
            self.along.shift(by as f32 * 0.05);
            return cx.notify();
        };
        self.at = at;
        self.copied = None;
        self.sharp = false;
        self.zoom.put(1.);
        self.pull.to = 0.;
        self.aside.iter_mut().for_each(|it| it.put(0.));
        self.pressed = false;
        let viewing = Some((self.shots[at].media.item.clone(), cx.entity_id()));
        self.set_home(cx, |home| *home = viewing);
        cx.notify();
    }

    /// Where it lies when it isn't zoomed.
    fn fit(&self, i: usize, view: Size<Pixels>) -> Bounds<Pixels> {
        let (wide, tall) = self.shots[i].media.size;
        let room = (f32::from(view.width) - 2. * 24., f32::from(view.height) - TOP - BOTTOM);
        let scale = (room.0 / wide).min(room.1 / tall).clamp(0.01, 1.);
        let middle = point(view.width / 2., px(TOP + room.1 / 2.));
        Bounds::centered_at(middle, size(px(wide * scale), px(tall * scale)))
    }

    fn zoom_to(&mut self, zoom: f32, at: Point<Pixels>, now: bool, view: Size<Pixels>) {
        let fit = self.fit(self.at, view);
        let from = at - fit.center();
        let by = zoom / self.zoom.to;
        let aside = [f32::from(from.x), f32::from(from.y)].into_iter().zip(&self.aside);
        // What is under the pointer stays there.
        let aside: Vec<_> = aside.map(|(from, aside)| from - (from - aside.to) * by).collect();
        self.zoom.to = zoom;
        self.sharp |= zoom > 1.1;
        self.move_to([aside[0], aside[1]], now, view);
        if now {
            self.zoom.put(zoom);
        }
    }

    fn move_to(&mut self, to: [f32; 2], now: bool, view: Size<Pixels>) {
        let fit = self.fit(self.at, view).size;
        let over = [(fit.width, view.width), (fit.height, view.height)].map(|(side, room)| {
            ((f32::from(side) * self.zoom.to - f32::from(room)) / 2.).max(0.)
        });
        for ((aside, to), over) in self.aside.iter_mut().zip(to).zip(over) {
            let to = to.clamp(-over, over);
            if now { aside.put(to) } else { aside.to = to }
        }
    }

    fn wheel(&mut self, event: &ScrollEvent, window: &mut Frame, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let view = window.viewport_size();
        match event.delta {
            _ if self.closing => {},
            ScrollDelta::Lines(by) => {
                let zoom = (self.zoom.to * 1.25f32.powf(by.y)).clamp(1., CLOSEST);
                self.zoom_to(zoom, event.position, false, view);
            },
            ScrollDelta::Pixels(by) if self.zoom.to > 1. => {
                let to = [self.aside[0].to + f32::from(by.x), self.aside[1].to + f32::from(by.y)];
                self.move_to(to, true, view);
            },
            ScrollDelta::Pixels(by) => {
                let now = cx.background_executor().now();
                // One swipe turns one page, however long it runs on.
                if now.saturating_duration_since(self.swipe.2) > Duration::from_millis(180) || event.touch_phase == TouchPhase::Started {
                    self.swipe = (0., false, now);
                }
                self.swipe.0 += f32::from(by.x);
                self.swipe.2 = now;
                if self.swipe.0.abs() > 40. && !std::mem::replace(&mut self.swipe.1, true) {
                    self.go(if self.swipe.0 < 0. { 1 } else { -1 }, cx);
                }
            },
        }
        cx.notify();
    }

    fn pinch(&mut self, event: &PinchEvent, window: &mut Frame, cx: &mut Context<Self>) {
        let view = window.viewport_size();
        if self.closing {
            return;
        }
        let zoom = (self.zoom.to * (1. + event.delta)).clamp(0.5, CLOSEST);
        self.zoom_to(zoom, event.position, true, view);
        if matches!(event.phase, TouchPhase::Ended | TouchPhase::Cancelled) && zoom < 1. {
            match zoom < 0.8 && event.phase == TouchPhase::Ended {
                true => self.close(window, cx),
                false => self.zoom_to(1., event.position, false, view),
            }
        }
        cx.notify();
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Frame, cx: &mut Context<Self>) {
        self.held = Some((event.position, event.position));
        let again = std::mem::replace(&mut self.pressed, true);
        if again && event.click_count == 2 && self.now(window.viewport_size()).contains(&event.position) {
            if self.is_film() {
                return self.grow(window, cx);
            }
            let zoom = if self.zoom.to > 1. { 1. } else { 2.5 };
            self.zoom_to(zoom, event.position, false, window.viewport_size());
        }
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Frame, cx: &mut Context<Self>) {
        self.films.stir = cx.background_executor().now();
        if self.is_film() {
            cx.notify();
        }
        let Some((_, last)) = self.held.as_mut().filter(|_| event.dragging() && !self.closing) else { return };
        let by = event.position - std::mem::replace(last, event.position);
        match self.zoom.to > 1. {
            true => self.move_to([self.aside[0].to + f32::from(by.x), self.aside[1].to + f32::from(by.y)], true, window.viewport_size()),
            false => self.pull.put(self.pull.to + f32::from(by.y)),
        }
        cx.notify();
    }

    /// Outside of the window, or over a button.
    fn mouse_up_out(&mut self, _: &MouseUpEvent, window: &mut Frame, cx: &mut Context<Self>) {
        if self.held.take().is_some() {
            if self.pull.to.abs() > 90. {
                return self.close(window, cx);
            }
            self.pull.to = 0.;
            cx.notify();
        }
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, window: &mut Frame, cx: &mut Context<Self>) {
        let Some((from, _)) = self.held.take() else { return };
        let moved = (event.position - from).magnitude() > 4.;
        let beside = !self.now(window.viewport_size()).contains(&event.position);
        if self.pull.to.abs() > 90. || !moved && beside && event.click_count == 1 {
            return self.close(window, cx);
        }
        self.pull.to = 0.;
        if !moved && event.click_count == 1 && self.is_film() {
            self.play(cx);
        }
        cx.notify();
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Frame, cx: &mut Context<Self>) {
        let view = window.viewport_size();
        let middle = point(view.width / 2., view.height / 2.);
        let zoom = |this: &mut Self, by: f32| this.zoom_to((this.zoom.to * by).clamp(1., CLOSEST), middle, false, view);
        match event.keystroke.key.as_str() {
            "space" if self.is_film() => self.play(cx),
            "m" if self.is_film() => self.mute(cx),
            "f" if self.is_film() => self.grow(window, cx),
            "escape" | "space" => self.close(window, cx),
            "left" => self.go(-1, cx),
            "right" => self.go(1, cx),
            "=" | "+" => zoom(self, 1.5),
            "-" => zoom(self, 1. / 1.5),
            "0" => zoom(self, 0.),
            _ => {},
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn save(&mut self, window: &mut Frame, cx: &mut Context<Self>) {
        let media = self.shots[self.at].media.clone();
        self.chat.update(cx, |chat, cx| chat.save(vec![media], window, cx));
    }

    fn copy(&mut self, window: &mut Frame, cx: &mut Context<Self>) {
        if self.is_film() {
            return;
        }
        let media = self.shots[self.at].media.clone();
        let done = self.chat.update(cx, |chat, cx| chat.copy_photo(&media, window, cx));
        cx.spawn(async move |this, cx| {
            let done = done.await;
            this.update(cx, |this, cx| {
                this.copied = (done && this.shots[this.at].media.item == media.item).then(|| cx.background_executor().now());
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Where the picture is, once it is open.
    fn now(&self, view: Size<Pixels>) -> Bounds<Pixels> {
        let (fit, pull) = (self.fit(self.at, view), self.pull.now.get());
        let zoom = self.zoom.now.get() * (1. - pull.abs() / 1600.).max(0.5);
        let aside = point(px(self.aside[0].now.get()), px(self.aside[1].now.get() + pull));
        Bounds::centered_at(fit.center() + aside, fit.size.map(|side| side * zoom))
    }

    fn step(&mut self, window: &mut Frame, cx: &mut Context<Self>) {
        let dt = frame_time(self.drawn, cx);
        let mut moving = self.open.step(!self.closing as u8 as f32, dt);
        moving |= self.along.step(self.at as f32, dt) | self.zoom.step(dt) | self.pull.step(dt);
        for aside in &mut self.aside {
            moving |= aside.step(dt);
        }
        self.pictures.begin();
        let (view, scale) = (window.viewport_size(), window.scale_factor());
        for i in self.at.saturating_sub(1)..(self.at + 2).min(self.shots.len()) {
            // More than it has reads all of it.
            let more = if self.sharp && i == self.at { 16. } else { 1. };
            let side = self.fit(i, view).size.map(|side| (f32::from(side) * scale * more).round().max(1.) as u32);
            moving |= self.pictures.show(&self.id, &self.shots[i].media, ((side.width, side.height), [0.; 4]), dt, cx.weak_entity(), cx);
        }
        self.pictures.end(window);
        // What a message says about its shape may be wrong.
        for shot in &mut self.shots {
            let Some(image) = self.pictures.get(&shot.media.item).and_then(|it| it.image.as_ref()) else { continue };
            let (is, said) = (image.size(0).map(|side| i32::from(side) as f32), &mut shot.media.size);
            let ratio = is.width / is.height;
            // A thin one is rounded too much to tell.
            if is.width.min(is.height) > 20. && (ratio / (said.0 / said.1) - 1.).abs() > 0.05 {
                let long = said.0.max(said.1);
                *said = if ratio > 1. { (long, long / ratio) } else { (long * ratio, long) };
                moving = true;
            }
        }
        moving |= self.step_film(dt, cx);
        self.drawn = moving.then(|| cx.background_executor().now());
        if moving {
            window.request_animation_frame();
        }
    }

    /// The picture in one frame: what shows of it, and all of it.
    fn picture(&self, i: usize, window: &Frame, cx: &Context<Self>) -> Vec<AnyElement> {
        let (view, open, here) = (window.viewport_size(), self.open.get(), i == self.at);
        let shot = &self.shots[i].media;
        let away = (i as f32 - self.along.get()) * f32::from(view.width + px(GAP));
        if away.abs() >= f32::from(view.width) + GAP {
            return vec![];
        }
        let mut full = if here { self.now(view) } else { self.fit(i, view) };
        full.origin.x += px(away);
        let home = match &self.shared {
            Some(shared) => shared.read(cx).place_of(&shot.item),
            None => self.chat.read(cx).place_of(&shot.item, window),
        };
        let home = home.filter(|_| here);
        let (shown, seen) = match home {
            Some(home) => (between(home, full, open), 1.),
            None if here => (between(Bounds::centered_at(full.center(), full.size.map(|side| side * 0.9)), full, open), open.clamp(0., 1.)),
            None => (full, open.clamp(0., 1.)),
        };
        let whole = cover(shot.size, shown);
        let round = Corners::all(px(13. * (1. - open).clamp(0., 1.)));
        let part = |image: Arc<RenderImage>, all: Bounds<Pixels>, seen: f32| {
            let picture = canvas(|_, _, _| (), move |_, _, window, _| {
                window.paint_image(shown, all, round, image.clone(), 0, false).ok();
            });
            div().absolute().size_full().opacity(seen).child(picture.size_full()).into_any_element()
        };
        let mut parts = vec![];
        let picture = self.pictures.get(&shot.item);
        let there = picture.filter(|it| it.image.is_some()).map_or(0., |it| it.shown.get().clamp(0., 1.));
        let small = self.small.as_ref().filter(|(item, _)| *item == shot.item && there < 1.);
        if let (Some((_, image)), Some(home)) = (small, home) {
            // The bubble shows only the middle of it.
            let all = cover(shot.size, home).size;
            let middle = size(whole.size.width * (home.size.width / all.width), whole.size.height * (home.size.height / all.height));
            parts.push(part(image.clone(), Bounds::centered_at(whole.center(), middle), seen));
        }
        if let Some(it) = picture {
            parts.extend(it.old.clone().map(|image| part(image, whole, seen)));
            parts.extend(it.image.clone().map(|image| part(image, whole, seen * there)));
        }
        // It can't be faded or rounded, so it comes when the poster is in its place.
        if let Some(film) = self.films.picture(&shot.item).filter(|_| open > 0.97 || self.closing) {
            let film = div().absolute().left(whole.left()).top(whole.top()).w(whole.size.width).h(whole.size.height).child(film);
            // The poster may have another shape.
            parts = vec![film.into_any_element()];
        }
        parts
    }

    fn tool(&self, label: &'static str, path: &'static str, act: fn(&mut Self, &mut Frame, &mut Context<Self>), cx: &mut Context<Self>) -> AnyElement {
        div()
            .id(label)
            .role(Role::Button)
            .aria_label(label)
            .relative()
            .flex_none()
            .size(px(36.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .occlude()
            .hover(|style| style)
            .child(surface(12., move |over, _| {
                // The arrows lie on the picture.
                let rest = if matches!(path, icon::morph::outlined::CHEVRON_LEFT | icon::morph::outlined::CHEVRON_RIGHT) { SHADE } else { clear(SHADE) };
                (if over { rgb(0x3A3C40) } else { rest }, clear(SHADE))
            }))
            .child(div().relative().child(match path {
                icon::actions::outlined::COPY => play(clip::COPY_DONE, Cue::Told(self.copied), 21., rgb(0xFFFFFF)).into_any_element(),
                _ => svg().path(path).size(px(21.)).text_color(rgb(0xFFFFFF)).into_any_element(),
            }))
            .tooltip(move |_, cx| cx.new(|_| ui::Tooltip(label.into())).into())
            .on_click(cx.listener(move |this, _, window, cx| act(this, window, cx)))
            .into_any_element()
    }
}

impl Render for Viewer {
    fn render(&mut self, window: &mut Frame, cx: &mut Context<Self>) -> impl IntoElement {
        self.step(window, cx);
        let open = self.open.get().clamp(0., 1.);
        let let_go = (1. - self.pull.now.get().abs() / 500.).clamp(0.4, 1.);
        let pictures: Vec<_> = (0..self.shots.len()).filter(|i| i.abs_diff(self.at) < 3).flat_map(|i| self.picture(i, window, cx)).collect();
        let shot = &self.shots[self.at];
        let count = format!("{} of {}", self.at + 1, self.shots.len());
        let head = div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(TOP - 6.))
            // The system's own buttons are there.
            .pl(px(if cfg!(target_os = "macos") { 88. } else { 16. }))
            .pr(px(10.))
            .flex()
            .items_center()
            .gap(px(4.))
            .child(div().flex_1().min_w_0().truncate().child(shot.who.clone()).child(
                div().text_size(px(12.)).line_height(px(16.)).text_color(Rgba { a: 0.6, ..rgb(0xFFFFFF) }).child(shot.when.clone()),
            ))
            .when(self.shots.len() > 1, |head| {
                head.child(div().px(px(8.)).text_size(px(12.)).text_color(Rgba { a: 0.6, ..rgb(0xFFFFFF) }).child(count))
            })
            .when(!self.is_film(), |head| head.child(self.tool("Copy", icon::actions::outlined::COPY, Self::copy, cx)))
            .child(self.tool("Save to Downloads", icon::actions::outlined::DOWNLOAD, Self::save, cx))
            .child(self.tool("Close", icon::morph::outlined::CLOSE, Self::close, cx));
        let side = |button: AnyElement| div().absolute().top_0().bottom_0().flex().items_center().child(button);
        let back = (self.at > 0).then(|| side(self.tool("Previous", icon::morph::outlined::CHEVRON_LEFT, |this, _, cx| this.go(-1, cx), cx)).left(px(10.)));
        let next = (self.at + 1 < self.shots.len()).then(|| side(self.tool("Next", icon::morph::outlined::CHEVRON_RIGHT, |this, _, cx| this.go(1, cx), cx)).right(px(10.)));
        let words = (!shot.words.is_empty()).then(|| {
            let words = div().relative().max_w(px(640.)).max_h(px(60.)).px(px(12.)).py(px(6.)).overflow_hidden().line_clamp(3);
            let back = surface(14., |_, _| (Rgba { a: 0.55, ..rgb(0) }, clear(rgb(0))));
            div().absolute().bottom(px(if self.is_film() { 70. } else { 12. })).left_0().right_0().px(px(24.)).flex().justify_center().child(words.child(back).child(div().relative().child(shot.words.clone())))
        });
        let bar = self.film_bar(cx);
        let rest = self.films.bar.get().clamp(0., 1.);
        let chrome = div().absolute().size_full().opacity(open * let_go * let_go * rest).children(bar).child(head).children(back).children(next).children(words);
        div()
            .id("viewer")
            .role(Role::Dialog)
            .aria_label(self.shots[self.at].media.word().to_string())
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .overflow_hidden()
            .text_size(px(14.))
            .line_height(px(20.))
            .text_color(rgb(0xFFFFFF))
            .bg(black().opacity(0.97 * open * let_go))
            .on_key_down(cx.listener(Self::key))
            .on_action(cx.listener(|this, _: &crate::Save, window, cx| this.save(window, cx)))
            .on_action(cx.listener(|this, _: &ui::Copy, window, cx| this.copy(window, cx)))
            .when(!self.closing, |page| {
                page.occlude()
                    .on_scroll(cx.listener(Self::wheel))
                    .on_pinch(cx.listener(Self::pinch))
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
                    .on_mouse_move(cx.listener(Self::mouse_move))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up_out))
            })
            .children(pictures)
            .child(chrome)
    }
}
