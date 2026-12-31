//! How a file arrives: its parts fly from its sender into a page of dots, which can be paused.

use std::time::Duration;
use std::time::Instant;

use gpui::App;
use gpui::Bounds;
use gpui::ClickEvent;
use gpui::Context;
use gpui::DismissEvent;
use gpui::EventEmitter;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::FontWeight;
use gpui::Pixels;
use gpui::Point;
use gpui::Render;
use gpui::Rgba;
use gpui::Role;
use gpui::SharedString;
use gpui::WeakEntity;
use gpui::Window as Frame;
use gpui::canvas;
use gpui::div;
use gpui::point;
use gpui::prelude::*;
use gpui::px;
use pz::api::media::AttachmentTransferRecord;
use pz::api::media::attachment_transfer_details;
use pz::api::media::download_attachment;
use pz::api::profile;
use pz::transfer::pause;
use ui::FocusNext;
use ui::FocusPrevious;
use ui::Popup;
use ui::Theme;
use ui::amount;
use ui::avatar;
use ui::button;
use ui::frame_time;
use ui::noise;

use crate::Conversation;
use crate::Event;
use crate::dots;
use crate::dots::Dots;
use crate::media::Media;
use crate::media::Sort;
use crate::media::State;
use crate::message::Id;
use crate::shared::private;
use crate::shared::read;

const WIDE: f32 = 300.;
const TALL: f32 = 186.;
/// Of the sender's picture, and how far its middle is from the left.
const FACE: f32 = 48.;
const FROM: f32 = 38.;
/// Seconds a part flies, and until the wave through a page that is complete has left.
const FLIES: f32 = 0.55;
const WAVE: f32 = 1.2;
const AGAIN: Duration = Duration::from_millis(250);

struct Transfer {
    chat:    Id,
    media:   Media,
    page:    Page,
    dots:    Dots,
    live:    Option<AttachmentTransferRecord>,
    /// It comes from another device of ours.
    ours:    bool,
    /// It was just asked to go on.
    asked:   Option<Instant>,
    /// Seconds since the page is complete.
    wave:    f32,
    drawn:   Option<Instant>,
    within:  WeakEntity<Conversation>,
    focus:   FocusHandle,
    buttons: [FocusHandle; 2],
}

/// The page that a file becomes, with what kind it is written across it.
#[derive(Clone)]
struct Page {
    /// Where each dot is, and whether it belongs to the letters or to the folded corner.
    cells: Vec<(usize, usize, bool, bool)>,
    side:  (usize, usize),
    pitch: f32,
}

impl Page {
    fn new(name: &str) -> Self {
        let (letters, across) = dots::kind(name);
        let (side, pitch) = if across > 11 { ((17, 21), 8.4) } else { ((13, 17), 10.) };
        let from = ((side.0 - across) / 2, side.1 / 2);
        let letters: Vec<_> = letters.into_iter().map(|(x, y)| (x + from.0, y + from.1)).collect();
        let cell = |at: (usize, usize)| (at.0, at.1, letters.contains(&at), dots::is_fold(at, side.0));
        Self { cells: dots::sheet(side.0, side.1).map(cell).collect(), side, pitch }
    }

    fn paint(&self, ages: &[Option<f32>], wave: f32, from: bool, theme: Theme, bounds: Bounds<Pixels>, window: &mut Frame) {
        let tall = (self.side.1 - 1) as f32 * self.pitch;
        let left = WIDE - 14. - (self.side.0 - 1) as f32 * self.pitch;
        let at = |x: f32, y: f32| bounds.origin + point(px(x), px(TALL / 2. + y));
        for (i, ((x, y, letter, fold), age)) in self.cells.iter().zip(ages).enumerate() {
            let (to_x, to_y) = (left + *x as f32 * self.pitch, *y as f32 * self.pitch - tall / 2.);
            let lit = dots::lit(age.map(|age| age - if from { FLIES } else { 0. }));
            let run = (-((wave - 0.15 - (x + y) as f32 * 0.022) / 0.1).powi(2)).exp();
            let ink = if *letter { 0.5 } else if *fold { 0.34 } else { 0.17 };
            dots::dot(at(to_x, to_y), 1.5, Rgba { a: ink * (1. - lit).clamp(0., 1.), ..theme.text }, window);
            let blue = if *letter { 1. } else if *fold { 0.62 } else { 0.34 } + 0.4 * run;
            let whole = self.pitch * if *letter { 0.43 } else { 0.37 };
            dots::dot(at(to_x, to_y), whole * lit + run * (lit > 0.) as u8 as f32, Rgba { a: blue.min(1.), ..theme.accent }, window);
            let Some(age) = age.filter(|age| from && (0. ..FLIES).contains(age)) else { continue };
            let t = age / FLIES;
            let t = t * t * (3. - 2. * t);
            let start = FROM + FACE / 2.;
            let (by_x, by_y) = ((start + to_x) / 2., to_y * 0.15 + (noise(i, 5) - 0.5) * 70.);
            let (a, b, c) = ((1. - t).powi(2), 2. * t * (1. - t), t * t);
            let place: Point<_> = at(a * start + b * by_x + c * to_x, b * by_y + c * to_y);
            dots::dot(place, 2.1 + 1.2 * t, Rgba { a: (t * 12.).min(1.), ..theme.accent }, window);
        }
    }
}

/// How much is here of each stretch of the file.
fn parts(media: &Media, live: Option<&AttachmentTransferRecord>) -> Vec<f32> {
    match (media.state, live) {
        (State::Here, _) => vec![1.],
        (_, Some(live)) if !live.groups.is_empty() => live.groups.iter().map(|it| it.completed as f32 / it.total.max(1) as f32).collect(),
        (State::Coming(part) | State::Paused(part), _) => vec![part],
        _ => vec![],
    }
}

/// Roughly, as nobody waits by the second for hours.
fn left(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs} s left"),
        60..3600 => format!("{} min left", secs.div_ceil(60)),
        _ => format!("{} h left", secs.div_ceil(3600)),
    }
}

impl EventEmitter<DismissEvent> for Transfer {}

impl Focusable for Transfer {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Transfer {
    fn new(chat: Id, media: Media, within: WeakEntity<Conversation>, cx: &mut Context<Self>) -> Self {
        let page = Page::new(&media.name);
        let mut this = Self {
            chat,
            dots: Dots::new(page.cells.len(), &parts(&media, None)),
            page,
            media,
            live: None,
            ours: false,
            asked: Some(cx.background_executor().now()),
            wave: 0.,
            drawn: None,
            within,
            focus: cx.focus_handle(),
            buttons: [0; 2].map(|_| cx.focus_handle().tab_stop(true)),
        };
        this.watch(cx);
        this
    }

    /// Looks again and again until it is here.
    fn watch(&mut self, cx: &mut Context<Self>) {
        let (chat, item) = (self.chat.clone(), self.media.item.clone());
        cx.spawn(async move |this, cx| {
            loop {
                let (chat, item) = (chat.clone(), item.clone());
                let now = cx.background_spawn(async move {
                    let media = read(&chat, &item, private(&chat))?;
                    let live = attachment_transfer_details(media.file?.to_vec(), false).unwrap_or_default();
                    let mut live = live.into_iter().next();
                    let ours = live.as_mut().filter(|it| it.peer == profile::profile_identity()).map(|it| it.peer_name = profile::profile_name()).is_some();
                    Some((media, live, ours))
                });
                let now = now.await;
                let more = this.update(cx, |this, cx| {
                    cx.notify();
                    match now {
                        Some((media, live, ours)) => {
                            this.ours = ours || live.is_none() && this.ours;
                            (this.media, this.live) = (media, live.or(this.live.take()));
                            this.media.state != State::Here
                        },
                        None => {
                            cx.emit(DismissEvent);
                            false
                        },
                    }
                });
                if !more.unwrap_or(false) {
                    return;
                }
                cx.background_executor().timer(AGAIN).await;
            }
        })
        .detach();
    }

    /// What a click asked for shows before core does it.
    fn state(&self, cx: &App) -> State {
        let waits = self.asked.is_some_and(|at| cx.background_executor().now() - at < Duration::from_secs(4));
        match self.media.state {
            State::Away | State::Paused(_) | State::Held | State::Failed if waits => State::Connecting,
            state => state,
        }
    }

    fn act(&mut self, event: &ClickEvent, window: &mut Frame, cx: &mut Context<Self>) {
        // The second click of two would press what the first put there.
        let Some(file) = self.media.file.filter(|_| event.click_count() < 2) else { return };
        match self.state(cx) {
            State::Coming(_) | State::Connecting => {
                self.asked = None;
                let item = self.media.item.clone();
                self.within.update(cx, |chat, _| chat.pictures.unask(&item)).ok();
                cx.background_spawn(async move { pause(file) }).detach_and_log_err(cx);
            },
            State::Here => {
                let (media, within) = (self.media.clone(), self.within.clone());
                cx.emit(DismissEvent);
                window.defer(cx, move |window, cx| {
                    within.update(cx, |chat, cx| chat.open_media(&media, window, cx)).ok();
                });
            },
            _ => {
                self.asked = Some(cx.background_executor().now());
                cx.background_spawn(async move { download_attachment(file.to_vec()) }).detach_and_log_err(cx);
            },
        }
        cx.notify();
    }

    fn turn(&self, back: bool, window: &mut Frame, cx: &mut Context<Self>) {
        let at = self.buttons.iter().position(|it| it.is_focused(window)).unwrap_or(if back { 0 } else { 1 });
        self.buttons[1 - at].focus(window, cx);
    }

    /// `true` while something moves.
    fn step(&mut self, cx: &App) -> bool {
        let (dt, here) = (frame_time(self.drawn, cx), self.media.state == State::Here);
        let mut moving = self.dots.step(&parts(&self.media, self.live.as_ref()), dt);
        if here && !moving {
            self.wave = (self.wave + dt).min(WAVE);
            moving = self.wave < WAVE;
        }
        self.drawn = moving.then(|| cx.background_executor().now());
        moving
    }
}

impl Render for Transfer {
    fn render(&mut self, window: &mut Frame, cx: &mut Context<Self>) -> impl IntoElement {
        if self.step(cx) {
            window.request_animation_frame();
        }
        let (theme, state) = (Theme::of(window), self.state(cx));
        let who = match &self.live {
            _ if self.ours => "your other device",
            Some(live) => &live.peer_name,
            None => "the sender",
        };
        let (said, action) = match state {
            State::Here => ("All here, and every part checked".into(), if self.media.sort == Sort::File { "Save" } else { "Open" }),
            State::Coming(_) => (format!("Coming from {who}"), "Pause"),
            State::Held => (format!("Waiting for {who}, goes on by itself"), "Try now"),
            State::Paused(_) => ("Paused".into(), "Continue"),
            State::Away => ("Not downloaded yet".into(), "Download"),
            State::Failed => ("Couldn’t download".into(), "Try again"),
            _ => (format!("Connecting to {who}"), "Pause"),
        };
        let speed = self.live.as_ref().filter(|live| matches!(state, State::Coming(_)) && live.bytes_per_second > 0);
        let speed = speed.map(|live| {
            let speed = format!("{}/s", amount(live.bytes_per_second));
            live.remaining_seconds.map_or(speed.clone(), |secs| format!("{speed}, {}", left(secs)))
        });
        let all = self.media.bytes.max(1);
        let here = match &self.live {
            _ if state == State::Here => all,
            Some(live) => live.bytes.min(all),
            None => 0,
        };
        let (part, much) = (format!("{}%", here * 100 / all), if here == all { amount(all) } else { format!("{} of {}", amount(here), amount(all)) });
        let name = match self.media.name.as_ref() {
            "" => SharedString::from(self.media.word().to_string()),
            _ => self.media.name.clone(),
        };
        let small = || div().text_size(px(12.)).line_height(px(16.)).text_color(theme.muted);
        let (page, ages, wave, flies) = (self.page.clone(), self.dots.ages(), self.wave, self.live.is_some() && !cx.reduce_motion());
        let art = canvas(|_, _, _| (), move |bounds, _, window, _| page.paint(&ages, wave, flies, theme, bounds, window));
        let quiet = matches!(state, State::Held | State::Failed);
        let face = self.live.as_ref().map(|live| {
            let face = avatar(&live.peer_name, &live.peer, px(FACE)).opacity(if quiet { 0.35 } else { 1. });
            div().absolute().left(px(FROM - FACE / 2.)).top(px((TALL - FACE) / 2.)).child(face)
        });
        let [first, main] = &self.buttons;
        let first = button("Close", false, first, theme).on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)));
        let main = button(action, true, main, theme).on_click(cx.listener(Self::act));
        div()
            .id("transfer")
            .role(Role::Dialog)
            .aria_label(name.clone())
            .aria_description(format!("{said}. {part}, {much}"))
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &FocusNext, window, cx| this.turn(false, window, cx)))
            .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| this.turn(true, window, cx)))
            .w(px(WIDE + 20.))
            .p(px(10.))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .gap(px(12.))
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(div().min_w_0().text_ellipsis_middle().overflow_hidden().whitespace_nowrap().child(name))
                    .child(part),
            )
            .child(small().child(much))
            .child(div().relative().mt(px(10.)).w(px(WIDE)).h(px(TALL)).child(art.size_full()).children(face))
            .child(small().mt(px(12.)).h(px(32.)).child(div().truncate().child(said)).children(speed))
            .child(div().mt(px(10.)).flex().gap(px(8.)).child(first.flex_1()).child(main.flex_1()))
    }
}

impl Conversation {
    pub(crate) fn view_transfer(&mut self, media: &Media, window: &mut Frame, cx: &mut Context<Self>) {
        let (chat, media, within) = (self.chat.clone(), media.clone(), cx.weak_entity());
        let view = cx.new(|cx| Transfer::new(chat, media, within, cx));
        let popup = cx.new(|cx| Popup::view(None, view, window, cx));
        cx.emit(Event::Open(popup));
    }
}
