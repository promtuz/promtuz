//! Recording a voice message, in place of the text field.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use gpui::App;
use gpui::Bounds;
use gpui::ClickEvent;
use gpui::MouseButton;
use gpui::canvas;
use gpui::fill;
use gpui::size;
use gpui::svg;
use platform::Denied;
use platform::Mic;
use pz::media::voice::MOST_MS;
use pz::media::voice::Recorder;
use ui::clear;
use ui::icon;

use super::*;
use crate::bubble::row_height;
use crate::composer::BUTTON;
use crate::composer::stay;
use crate::media::clock;
use crate::voice::Voice;

/// One bar of what is heard, with the gap after it, and how many 20 ms it stands for.
const BAR: f32 = 4.;
const EACH: usize = 3;
/// Shorter ones were a slip.
pub const LEAST_MS: u32 = 500;
/// The time turns red before it ends by itself.
const SOON_MS: u32 = 10_000;

pub struct Take {
    pub recorder: Arc<Mutex<Recorder>>,
    /// `None` while it rests.
    mic:      Option<Mic>,
    /// The system still asks for the microphone, or gets it ready.
    opens:    bool,
    /// The microphone went away.
    lost:     Arc<AtomicBool>,
    /// Sent or thrown away, and only fades out.
    gone:     bool,
    /// How many bars went by.
    at:       Motion,
}

impl Take {
    pub fn of(recorder: Arc<Mutex<Recorder>>) -> Self {
        Self { recorder, mic: None, opens: false, lost: Arc::default(), gone: false, at: Motion::smooth(0., 0.25) }
    }

    /// The same one at rest, for when its chat is opened again.
    pub fn rest(&mut self) -> Option<Self> {
        (self.mic, self.opens) = (None, false);
        (!self.gone).then(|| Self::of(self.recorder.clone()))
    }

    pub fn here(&self) -> bool {
        !self.gone
    }

    /// Returns whether it moves.
    pub fn step(&mut self, dt: f32) -> bool {
        let (bars, full) = self.recorder.lock().map_or((0., true), |it| (it.loud().len() as f32 / EACH as f32, it.is_full()));
        if full || self.lost.swap(false, Ordering::Relaxed) {
            self.mic = None;
        }
        self.at.step(bars, dt) | self.mic.is_some()
    }
}

impl Conversation {
    pub(crate) fn records(&self) -> bool {
        self.composer.take.as_ref().is_some_and(Take::here)
    }

    /// Starts, rests, or goes on.
    pub(crate) fn record(&mut self, window: &mut Frame, cx: &mut Context<Self>) {
        if self.closed.is_some() || self.left || self.composer.about.as_ref().is_some_and(|about| about.edit) {
            return;
        }
        if !self.records() {
            let Ok(recorder) = Recorder::new() else { return };
            self.composer.take = Some(Take::of(Arc::new(Mutex::new(recorder))));
            self.stop_typing(cx);
        }
        self.focus(window, cx);
        cx.notify();
        let Some(take) = &mut self.composer.take else { return };
        if take.opens || take.mic.take().is_some() {
            return;
        }
        take.opens = true;
        Voice::get(cx).update(cx, |voice, cx| voice.pause(cx));
        let recorder = take.recorder.clone();
        let (sink, lost) = (recorder.clone(), take.lost.clone());
        let mic = cx.background_spawn(async move {
            Mic::open(move |sound| {
                if sound.is_empty() {
                    lost.store(true, Ordering::Relaxed);
                } else if let Ok(mut it) = sink.lock() {
                    it.push(sound).ok();
                }
            })
        });
        cx.spawn(async move |this, cx| {
            let mic = mic.await;
            this.update(cx, |this, cx| {
                let Some(take) = this.composer.take.as_mut().filter(|it| it.opens && it.here() && Arc::ptr_eq(&it.recorder, &recorder)) else { return };
                take.opens = false;
                match mic {
                    Ok(mic) => take.mic = Some(mic),
                    Err(Denied(denied)) => {
                        take.gone = recorder.lock().map_or(0, |it| it.ms()) == 0;
                        this.composer.fail(Some(if denied { "Allow the microphone in System Settings" } else { "No microphone found" }));
                    },
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn drop_take(&mut self, window: &mut Frame, cx: &mut Context<Self>) {
        self.end_take();
        self.focus(window, cx);
        cx.notify();
    }

    fn end_take(&mut self) -> Option<Arc<Mutex<Recorder>>> {
        let take = self.composer.take.as_mut().filter(|it| it.here())?;
        (take.mic, take.opens, take.gone) = (None, false, true);
        Some(take.recorder.clone())
    }

    pub(crate) fn send_take(&mut self, from: Bounds<Pixels>, cx: &mut Context<Self>) {
        if self.closed.is_some() {
            return;
        }
        let Some(recorder) = self.end_take() else { return };
        cx.notify();
        let Some(note) = recorder.lock().ok().and_then(|mut it| it.end().ok()).filter(|it| it.ms >= LEAST_MS) else { return };
        let to = self.composer.about.take();
        self.turn += 1;
        self.composer.fly();
        self.jobs.try_send(Job::Voice(note, to, From { bounds: from, field: true, turn: self.turn }, recorder)).ok();
    }

    /// What couldn't be sent comes back once the field is free. What plays would be recorded too.
    pub(crate) fn mind_take(&mut self, cx: &mut Context<Self>) {
        let free = !self.left && self.closed.is_none() && !self.records() && !self.composer.has_items() && self.composer.looking == 0 && self.composer.field.read(cx).text().is_empty();
        let edits = self.composer.about.as_ref().is_some_and(|about| about.edit);
        let back = if free && !edits { self.unheard.borrow_mut().pop() } else { None };
        if let Some((about, recorder)) = back {
            self.composer.take = Some(Take::of(recorder));
            if self.composer.about.is_none() {
                self.set_about(about);
            }
            self.composer.fail(None);
        }
        let on = self.composer.take.as_ref().is_some_and(|it| it.mic.is_some());
        if on && Voice::get(cx).read(cx).is_on() {
            self.rest_take();
        }
    }

    /// Escape lets it rest first, so nothing said is lost.
    pub(crate) fn rest_take(&mut self) -> bool {
        self.composer.take.as_mut().filter(|it| it.here()).is_some_and(|it| it.mic.take().is_some() | std::mem::take(&mut it.opens))
    }

    pub(crate) fn mic_button(&self, theme: Theme, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let editing = self.composer.about.as_ref().is_some_and(|about| about.edit);
        let there = ((1. - self.composer.full.get() * 2.) * (1. - self.composer.taking.get())).clamp(0., 1.);
        (Mic::HERE && !editing && there > 0.01).then(|| {
            tool("Record a voice message", icon::media::outlined::MIC, 4., theme, cx.listener(|this, _: &ClickEvent, window, cx| this.record(window, cx))).opacity(there)
        })
    }

    /// Lies over the text field while something is recorded.
    pub(crate) fn take_strip(&self, theme: Theme, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let shown = self.composer.taking.get().clamp(0., 1.);
        let take = self.composer.take.as_ref().filter(|_| shown > 0.01)?;
        let (ms, loud, full) = take.recorder.lock().map(|it| {
            // As many as the widest strip shows.
            let from = (it.loud().len() / EACH).saturating_sub(300) * EACH;
            let bars: Vec<f32> = it.loud()[from..].chunks(EACH).map(|part| part.iter().fold(0., |a: f32, b| a.max(*b)).sqrt()).collect();
            (it.ms(), (from / EACH, bars), it.is_full())
        }).ok()?;
        let (on, at) = (take.mic.is_some(), take.at.get());
        let ink = if on { theme.accent } else { theme.muted };
        let wave = canvas(|_, _, _| (), move |bounds: Bounds<Pixels>, _, window, _| {
            let (first, bars) = &loud;
            for (i, loud) in bars.iter().enumerate() {
                // The newest grows in on the right, the oldest fades out on the left.
                let gone = at - (first + i) as f32;
                let x = bounds.right() - px(gone * BAR);
                let near = (f32::from(x - bounds.left()) / 24.).clamp(0., 1.) * gone.clamp(0., 1.);
                if near > 0. && x < bounds.right() {
                    let tall = px(3. + (f32::from(bounds.size.height) - 3.) * loud * gone.clamp(0., 1.));
                    let bar = Bounds::new(point(x, bounds.center().y - tall / 2.), size(px(BAR - 1.5), tall));
                    window.paint_quad(fill(bar, Rgba { a: ink.a * near, ..ink }).corner_radii(px(1.25)));
                }
            }
        });
        let pulse = if on { 0.65 + 0.35 * (self.clock * 4.).sin() } else { 0.35 };
        let dot = div().flex_none().size(px(8.)).rounded_full().bg(theme.danger).opacity(pulse);
        let late = ms + SOON_MS >= MOST_MS;
        let time = div().flex_none().w(px(36.)).text_color(if late { theme.danger } else { theme.text }).child(clock(ms / 1000));
        let line = div()
            .absolute()
            .left(px(46.))
            .right(px(10. + 2. * BUTTON))
            .top_0()
            .bottom_0()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(dot)
            .child(time)
            .child(div().flex_1().h(px(22.)).child(wave.size_full()));
        let (mark, label) = if on { (icon::media::filled::PAUSE, "Pause") } else { (icon::media::outlined::MIC, "Go on recording") };
        let strip = div()
            .id("recording")
            .role(Role::Group)
            .aria_label("Recording a voice message")
            .absolute()
            .left(px((1. - shown) * 24.))
            .right_0()
            .bottom_0()
            .h(px(row_height() + 20.))
            .opacity(shown)
            .occlude()
            .on_mouse_down(MouseButton::Left, stay)
            .child(line)
            .child(tool("Delete the recording", icon::actions::outlined::TRASH, 0., theme, cx.listener(|this, _: &ClickEvent, window, cx| this.drop_take(window, cx))).left(px(4.)))
            .children((!full).then(|| tool(label, mark, 4. + BUTTON, theme, cx.listener(|this, _: &ClickEvent, window, cx| this.record(window, cx)))));
        Some(strip)
    }
}

fn tool(label: &'static str, path: &'static str, right: f32, theme: Theme, act: impl Fn(&ClickEvent, &mut Frame, &mut App) + 'static) -> gpui::Stateful<gpui::Div> {
    let high = theme.card_high;
    div()
        .id(label)
        .role(Role::Button)
        .aria_label(label)
        .absolute()
        .when(right > 0., |it| it.right(px(right)))
        .bottom(px(4.))
        .size(px(BUTTON))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|style| style)
        .child(surface(BUTTON / 2.6, move |over, _| (if over { high } else { clear(high) }, clear(high))))
        .child(div().relative().child(svg().path(path).size(px(19.)).text_color(theme.muted)))
        .on_mouse_down(MouseButton::Left, stay)
        .on_click(act)
}
