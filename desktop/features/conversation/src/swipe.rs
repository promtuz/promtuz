//! A message is answered by pulling it aside with two fingers.

use gpui::TouchPhase;
use gpui::svg;
use ui::icon;

use super::*;

/// How far it has to be pulled.
const FAR: f32 = 52.;

/// It is known after this much whether the fingers go up or aside.
const SURE: f32 = 6.;

pub struct Swipe {
    /// The message that is pulled, or springs back.
    id:    Option<String>,
    /// Whether the fingers are still down.
    held:  bool,
    /// How far they went while they could still go either way.
    open:  Option<(f32, f32)>,
    /// What they do is no scrolling, nor what follows by itself.
    taken: bool,
    last:  Instant,
    by:    f32,
    pull:  Motion,
    /// Pops when it is far enough.
    ready: Motion,
}

impl Default for Swipe {
    fn default() -> Self {
        let (pull, ready) = (Motion::bouncy(0., 0.3), Motion::bouncy(0., 0.25));
        Self { id: None, held: false, open: None, taken: false, last: Instant::now(), by: 0., pull, ready }
    }
}

impl Swipe {
    fn is_far(&self) -> bool {
        self.by <= -FAR
    }

    pub fn step(&mut self, dt: f32) -> bool {
        // The further it goes, the harder it gets.
        let to = if self.held { -70. * (1. - (self.by / 80.).exp()) } else { 0. };
        if self.held {
            self.pull.jump(to);
        }
        self.pull.step(to, dt) | self.ready.step((self.held && self.is_far()) as u8 as f32, dt)
    }
}

impl Conversation {
    /// Whether the fingers move a message instead of all of them.
    pub(crate) fn swipe(&mut self, event: &ScrollEvent, window: &mut Frame, cx: &mut Context<Self>) -> bool {
        let ScrollDelta::Pixels(by) = event.delta else { return false };
        let (x, y) = (f32::from(by.x), f32::from(by.y));
        let now = cx.background_executor().now();
        let quiet = now.saturating_duration_since(std::mem::replace(&mut self.swipe.last, now)) > Duration::from_millis(150);
        if event.touch_phase == TouchPhase::Started {
            // ponytail: gpui tells only on macOS when the fingers are lifted.
            (self.swipe.held, self.swipe.taken, self.swipe.open) = (false, false, cfg!(target_os = "macos").then_some((0., 0.)));
        } else if quiet && !self.swipe.held {
            self.swipe.taken = false;
        }
        if let Some((ax, ay)) = &mut self.swipe.open {
            (*ax, *ay) = (*ax + x, *ay + y);
            let (ax, ay) = (*ax, *ay);
            if ax.abs().max(ay.abs()) < SURE {
                return false;
            }
            self.swipe.open = None;
            let message = self.message_at(event.position, window).filter(|it| it.kind != Kind::Call && ax < 0. && ax.abs() > ay.abs() * 1.5);
            if let Some(message) = message.filter(|_| self.closed.is_none() && !self.picks.on()) {
                self.swipe.id = Some(message.id.clone());
                (self.swipe.held, self.swipe.taken, self.swipe.by) = (true, true, ax);
            }
        } else if self.swipe.held {
            self.swipe.by = (self.swipe.by + x).min(0.);
        }
        if !self.swipe.taken {
            return false;
        }
        if matches!(event.touch_phase, TouchPhase::Ended | TouchPhase::Cancelled) && std::mem::take(&mut self.swipe.held) {
            let far = self.swipe.is_far() && event.touch_phase == TouchPhase::Ended;
            let message = self.stage.rows.iter().find(|row| far && !row.leaving && Some(&row.message.id) == self.swipe.id.as_ref());
            if let Some(about) = message.map(|row| self.about(false, &row.message)) {
                self.begin(about, window, cx);
            }
        }
        cx.notify();
        true
    }

    /// Something may lie over the messages by the time the fingers are lifted.
    pub(crate) fn swipe_end(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let this = cx.entity();
        self.swipe.held.then(|| {
            canvas(|_, _, _| (), move |_, _, window, _| {
                window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                    if phase.capture() && event.touch_phase != TouchPhase::Moved {
                        this.update(cx, |this, cx| this.swipe.held && this.swipe(event, window, cx));
                    }
                });
            })
            .absolute()
        })
    }

    pub(crate) fn swiped(&self, id: &str) -> f32 {
        if self.swipe.id.as_deref() == Some(id) { self.swipe.pull.get() } else { 0. }
    }

    /// The arrow that comes out from behind it.
    pub(crate) fn swipe_mark(&self, row: &Row, bounds: Bounds<Pixels>) -> Option<AnyElement> {
        let pull = -self.swiped(&row.message.id);
        let laid = row.laid.as_ref().filter(|_| pull > 1.)?;
        let (ready, theme) = (self.swipe.ready.get().max(0.), laid.theme);
        let side = 30. * ((pull / 36.).min(1.) * 0.7 + 0.3 * ready);
        if side < 1. {
            return None;
        }
        let middle = bounds.right() + px(pull / 2. + 6.);
        let (rest, lit) = (theme.card, theme.accent_fill);
        let t = ready.clamp(0., 1.);
        let arrow = svg().path(icon::chat::outlined::REPLY).size(ui::half(side * 0.6)).text_color(ui::mix(theme.muted, gpui::rgb(0xFFFFFF), t));
        let mark = div()
            .absolute()
            .left(middle - px(side / 2.))
            .top(bounds.center().y - px(side / 2.))
            .size(px(side))
            .flex()
            .items_center()
            .justify_center()
            .opacity((pull / 30.).min(1.))
            .child(surface(side / 2.6, move |_, _| (ui::mix(rest, lit, t), ui::clear(rest))))
            .child(div().relative().child(arrow));
        Some(mark.into_any_element())
    }
}
