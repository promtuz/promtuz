//! The voice message that plays. It goes on when another chat is opened.

use std::time::Duration;

use gpui::App;
use gpui::Context;
use gpui::Div;
use gpui::Entity;
use gpui::Global;
use gpui::Pixels;
use gpui::Bounds;
use gpui::Rgba;
use gpui::Role;
use gpui::SharedString;
use gpui::Task;
use gpui::Window;
use gpui::canvas;
use gpui::div;
use gpui::fill;
use gpui::point;
use gpui::prelude::*;
use gpui::px;
use gpui::rgb;
use gpui::size;
use gpui::svg;
use platform::Sound;
use pz::api::media::get_message_media;
use pz::api::media::shared_media;
use pz::chats::media::played;
use session::Change;
use session::ConnectionState;
use session::Session;
use ui::Motion;
use ui::Theme;
use ui::clear;
use ui::icon;
use ui::surface;

use crate::media::clock;
use crate::message::Id;

/// The strip's height.
pub const STRIP: f32 = 36.;
/// One bar of the waveform and the gap after it.
const BAR: f32 = 4.;
const TICK: Duration = Duration::from_millis(33);
const VOICE: u8 = 3;

struct Playing {
    chat:  Id,
    item:  Id,
    name:  SharedString,
    sound: Sound,
    at:    f32,
    on:    bool,
}

pub struct Voice {
    now:   Option<Playing>,
    speed: f32,
    /// The one that couldn't be played.
    bad:   Option<Id>,
    work:  Task<()>,
    ticks: Task<()>,
}

struct Shared(Entity<Voice>);

impl Global for Shared {}

impl Voice {
    pub fn get(cx: &mut App) -> Entity<Self> {
        if let Some(shared) = cx.try_global::<Shared>() {
            return shared.0.clone();
        }
        let voice = cx.new(|cx| {
            let session = Session::get(cx).clone();
            cx.observe(&session, |this: &mut Self, session, cx| {
                if this.now.is_some() && matches!(session.read(cx), Session::Running(ConnectionState::Removed)) {
                    this.stop(cx);
                }
            })
            .detach();
            // It may have been deleted, or its chat locked.
            cx.subscribe(&session, |this: &mut Self, _, change, cx| {
                if matches!(change, Change::Data(tables) if tables.iter().any(|table| table == "messages")) {
                    this.check(cx);
                }
            })
            .detach();
            Self { now: None, speed: 1., bad: None, work: Task::ready(()), ticks: Task::ready(()) }
        });
        cx.set_global(Shared(voice.clone()));
        voice
    }

    pub fn is_open(&self) -> bool {
        self.now.is_some()
    }

    pub fn is(&self, item: &Id) -> bool {
        self.of(item).is_some()
    }

    pub fn plays(&self, item: &Id) -> bool {
        self.of(item).is_some_and(|(on, ..)| on)
    }

    /// Whether it plays, and how far it is, from 0 to 1.
    fn of(&self, item: &Id) -> Option<(bool, f32, f32)> {
        let now = self.now.as_ref().filter(|now| now.item == *item)?;
        Some((now.on, now.at / now.sound.secs.max(0.01), now.at))
    }

    pub fn toggle(&mut self, chat: &Id, item: &Id, cx: &mut Context<Self>) {
        match &mut self.now {
            Some(now) if now.item == *item => {
                // What was about to follow doesn't.
                self.work = Task::ready(());
                now.on = !now.on;
                if now.on {
                    now.on = now.sound.play(self.speed);
                    self.tick(cx);
                } else {
                    now.sound.pause();
                }
            },
            _ => self.open(chat.clone(), item.clone(), cx),
        }
        cx.notify();
    }

    pub fn is_on(&self) -> bool {
        self.now.as_ref().is_some_and(|now| now.on)
    }

    pub fn pause(&mut self, cx: &mut Context<Self>) {
        self.work = Task::ready(());
        if let Some(now) = self.now.as_mut().filter(|now| now.on) {
            now.on = false;
            now.sound.pause();
            cx.notify();
        }
    }

    /// Plays from there on, `to` between 0 and 1.
    pub fn seek(&mut self, item: &Id, to: f32, cx: &mut Context<Self>) {
        if let Some(now) = self.now.as_mut().filter(|now| now.item == *item) {
            // At its very end it would begin anew.
            now.at = (to * now.sound.secs).clamp(0., (now.sound.secs - 0.05).max(0.));
            now.sound.seek(now.at);
            cx.notify();
        }
    }

    fn faster(&mut self, cx: &mut Context<Self>) {
        self.speed = match self.speed {
            1. => 1.5,
            1.5 => 2.,
            _ => 1.,
        };
        if let Some(now) = self.now.as_mut().filter(|now| now.on) {
            now.sound.play(self.speed);
        }
        cx.notify();
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        (self.now, self.work, self.ticks) = (None, Task::ready(()), Task::ready(()));
        cx.notify();
    }

    fn open(&mut self, chat: Id, item: Id, cx: &mut Context<Self>) {
        // It stays in the strip until the next one is here.
        if let Some(now) = &mut self.now {
            now.on = false;
            now.sound.pause();
        }
        (self.bad, self.ticks) = (None, Task::ready(()));
        let read = cx.background_spawn({
            let (chat, item) = (chat.clone(), item.clone());
            async move {
                let name = shared_media(chat.clone()).ok()?.into_iter().find(|it| it.dispatch_id == item)?.sender_name;
                let blob = get_message_media(chat, item).ok()??.blob?;
                // The two that phones record, and nothing else the system would try.
                let sound = Sound::open(Some(&blob).filter(|it| it.starts_with(b"OggS") || it.get(4..8) == Some(b"ftyp"))?)?;
                Some((name, sound))
            }
        });
        self.work = cx.spawn(async move |this, cx| {
            let read = read.await;
            this.update(cx, |this, cx| {
                match read {
                    Some((name, mut sound)) => {
                        let heard = (chat.clone(), item.clone());
                        cx.background_spawn(async move { played(&heard.0, &heard.1) }).detach_and_log_err(cx);
                        let on = sound.play(this.speed);
                        this.now = Some(Playing { chat, item, name: name.into(), sound, at: 0., on });
                        this.tick(cx);
                    },
                    None => (this.now, this.bad) = (None, Some(item)),
                }
                cx.notify();
            })
            .ok();
        });
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        self.ticks = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let goes = this.update(cx, |this, cx| {
                    let Some(now) = this.now.as_mut().filter(|now| now.on) else { return false };
                    let at = now.sound.at();
                    match at {
                        Some(at) => now.at = at,
                        None if now.at + 0.5 >= now.sound.secs => this.next(cx),
                        // The system stopped it.
                        None => now.on = false,
                    }
                    cx.notify();
                    at.is_some()
                });
                if !goes.unwrap_or(false) {
                    return;
                }
            }
        });
    }

    /// The next voice message follows by itself.
    fn next(&mut self, cx: &mut Context<Self>) {
        let Some(now) = &mut self.now else { return };
        (now.on, now.at) = (false, 0.);
        let (chat, item) = (now.chat.clone(), now.item.clone());
        let look = cx.background_spawn({
            let chat = chat.clone();
            async move {
                let all = shared_media(chat).ok()?;
                let at = all.iter().position(|it| it.dispatch_id == item)?;
                all[..at].iter().rev().find(|it| it.kind == VOICE).map(|it| it.dispatch_id.clone())
            }
        });
        self.work = cx.spawn(async move |this, cx| {
            let next = look.await;
            this.update(cx, |this, cx| match next {
                Some(next) => this.open(chat, next, cx),
                None => this.stop(cx),
            })
            .ok();
        });
    }

    fn check(&mut self, cx: &mut Context<Self>) {
        let Some(now) = &self.now else { return };
        let (chat, item) = (now.chat.clone(), now.item.clone());
        let look = cx.background_spawn({
            let item = item.clone();
            async move { matches!(get_message_media(chat, item), Ok(Some(_))) }
        });
        cx.spawn(async move |this, cx| {
            if !look.await {
                this.update(cx, |this, cx| if this.is(&item) { this.stop(cx) }).ok();
            }
        })
        .detach();
    }
}

/// Below a chat's header while one plays.
pub fn strip(theme: Theme, cx: &mut App) -> Option<Div> {
    let voice = Voice::get(cx);
    let it = voice.read(cx);
    let now = it.now.as_ref()?;
    let (on, speed) = (now.on, format!("{}×", it.speed));
    let time = format!("{} of {}", clock(now.at as u32), clock(now.sound.secs.ceil() as u32));
    let far = now.at / now.sound.secs.max(0.01);
    let button = |id: &'static str, label: String| {
        div().id(id).role(Role::Button).aria_label(label).flex_none().h(px(24.)).min_w(px(24.)).flex().items_center().justify_center().cursor_pointer()
    };
    let (play, faster, stop) = (voice.clone(), voice.clone(), voice);
    let play = button("voice-play", if on { "Pause" } else { "Play" }.into())
        .child(svg().path(if on { icon::media::filled::PAUSE } else { icon::media::filled::PLAY }).size(px(16.)).text_color(theme.text))
        .on_click(move |_, _, cx| {
            play.update(cx, |this, cx| {
                if let Some((chat, item)) = this.now.as_ref().map(|now| (now.chat.clone(), now.item.clone())) {
                    this.toggle(&chat, &item, cx);
                }
            })
        });
    let faster = button("voice-speed", format!("Speed {speed}"))
        .relative()
        .px(px(8.))
        .child(surface(8., move |_, _| (theme.card_high, clear(theme.card_high))))
        .child(div().relative().text_size(px(12.)).child(speed))
        .on_click(move |_, _, cx| faster.update(cx, |this, cx| this.faster(cx)));
    let stop = button("voice-stop", "Stop".into())
        .child(svg().path(icon::morph::outlined::CLOSE).size(px(16.)).text_color(theme.muted))
        .on_click(move |_, _, cx| stop.update(cx, |this, cx| this.stop(cx)));
    let line = canvas(|_, _, _| (), move |bounds: Bounds<Pixels>, _, window, _| {
        window.paint_quad(fill(Bounds::new(bounds.origin, size(bounds.size.width * far, bounds.size.height)), theme.accent));
    });
    Some(
        div()
            .size_full()
            .bg(theme.card)
            .border_b_1()
            .border_color(theme.divider)
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(13.))
            .text_color(theme.text)
            .child(play)
            .child(div().min_w_0().truncate().child(now.name.clone()))
            .child(div().flex_1().whitespace_nowrap().text_color(theme.muted).child(time))
            .child(faster)
            .child(stop)
            .child(line.absolute().bottom_0().left_0().w_full().h(px(2.))),
    )
}

/// The box beside the waveform. `turn` goes from play to pause.
pub fn button(turn: f32, back: Rgba) -> Div {
    let ink = rgb(0xFFFFFF);
    let mark = |path: &'static str, shown: f32| {
        let side = 21. * (0.6 + 0.4 * shown);
        div().absolute().size_full().flex().items_center().justify_center().opacity(shown).child(svg().path(path).size(px(side)).text_color(ink))
    };
    let turn = turn.clamp(0., 1.);
    div()
        .relative()
        .flex_none()
        .size(px(BOX))
        .child(surface(BOX / 2.875, move |_, _| (back, clear(back))))
        .child(mark(icon::media::filled::PLAY, 1. - turn))
        .child(mark(icon::media::filled::PAUSE, turn))
}

const BOX: f32 = 40.;
/// Left of the waveform.
const BESIDE: f32 = BOX + 10.;

/// How wide a message of that length is.
pub fn width(secs: u32) -> f32 {
    BESIDE + 120. + secs.min(60) as f32 * 1.6
}

/// Which part of the waveform lies there, when it does.
pub fn part_at(tile: Bounds<Pixels>, x: Pixels) -> Option<f32> {
    let part = f32::from(x - tile.left() - px(BESIDE)) / f32::from(tile.size.width - px(BESIDE));
    (part >= 0.).then_some(part.min(1.))
}

/// As many bars as fit, from however many there are. Those behind `far` are lit.
pub fn wave(loud: &[u8], far: f32, lit: Rgba, rest: Rgba, bounds: Bounds<Pixels>, window: &mut Window) {
    let count = (f32::from(bounds.size.width) / BAR).max(1.) as usize;
    for i in 0..count {
        let from = i * loud.len() / count;
        let to = ((i + 1) * loud.len() / count).max(from + 1).min(loud.len());
        let loud = loud.get(from..to).and_then(|part| part.iter().max()).copied().unwrap_or(0);
        let tall = 3. + (f32::from(bounds.size.height) - 3.) * loud as f32 / 255.;
        // The bar it is in fills up.
        let part = (far * count as f32 - i as f32).clamp(0., 1.);
        let at = bounds.origin + point(px(i as f32 * BAR), (bounds.size.height - px(tall)) / 2.);
        let bar = Bounds::new(at, size(px(BAR - 1.5), px(tall)));
        window.paint_quad(fill(bar, ui::mix(rest, lit, part)).corner_radii(px(1.25)));
    }
}

impl crate::Conversation {
    /// How the play button of each voice message in view turns. Returns whether one still does.
    pub(crate) fn turn_voices(&mut self, dt: f32, cx: &mut Context<Self>) -> bool {
        let voice = Voice::get(cx);
        let mut moving = false;
        let on = voice.read(cx).now.as_ref().filter(|now| now.on).map(|now| now.item.clone());
        if let Some(on) = &on {
            self.voices.entry(on.clone()).or_insert_with(|| Motion::snappy(0., 0.25));
        }
        self.voices.retain(|item, turn| {
            let on = on.as_ref() == Some(item);
            moving |= turn.step(on as u8 as f32, dt);
            on || turn.get() > 0.
        });
        moving
    }
}

/// Its button, `turn` of the way to a pause, and its waveform.
pub fn message(media: &crate::media::Media, turn: f32, ink: Rgba, tint: Rgba, back: Rgba, cx: &mut App) -> Div {
    let voice = Voice::get(cx);
    let it = voice.read(cx);
    let now = it.of(&media.item);
    let far = now.map_or(0., |(_, far, _)| far);
    let note: SharedString = match now {
        _ if it.bad.as_ref() == Some(&media.item) => "Can’t be played here".into(),
        Some((_, _, at)) => clock(at as u32).into(),
        None => clock(media.secs).into(),
    };
    let loud = media.thumb.clone().unwrap_or_default();
    let rest = Rgba { a: 0.3, ..ink };
    let wave = canvas(|_, _, _| (), move |bounds, _, window, _| wave(&loud, far, tint, rest, bounds, window));
    let note = div().text_size(px(12.)).line_height(px(16.)).whitespace_nowrap().text_color(Rgba { a: 0.6, ..ink }).child(note);
    // It goes as the button turns.
    let dot = media.fresh.then(|| div().flex_none().size(px(7.)).rounded_full().bg(tint).opacity(1. - turn.clamp(0., 1.)));
    let note = div().flex().items_center().gap(px(6.)).child(note).children(dot);
    div()
        .size_full()
        .flex()
        .items_center()
        .gap(px(10.))
        .child(button(turn, back))
        .child(div().flex_1().min_w_0().child(wave.w_full().h(px(24.))).child(note))
}
