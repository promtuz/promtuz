//! A message is answered by pulling it aside with two fingers.

use gpui::TouchPhase;
use gpui::svg;
use ui::icon;

use super::*;

/// How far it has to be pulled.
const FAR: f32 = 52.;

pub struct Swipe {
    /// The message, once the fingers went sideways.
    id:    Option<String>,
    /// Whether they are still down, and could still go either way.
    held:  bool,
    open:  bool,
    by:    f32,
    pull:  Motion,
    /// Pops when it is far enough.
    ready: Motion,
}

impl Default for Swipe {
    fn default() -> Self {
        Self { id: None, held: false, open: false, by: 0., pull: Motion::new(0., 420., 30.), ready: Motion::new(0., 700., 24.) }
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
        if event.touch_phase == TouchPhase::Started {
            // What the last one still does by itself ends here.
            (self.swipe.held, self.swipe.open, self.swipe.by) = (false, true, 0.);
        }
        if self.swipe.open && x.abs().max(y.abs()) >= 1. {
            self.swipe.open = false;
            let message = self.message_at(event.position, window).filter(|it| it.kind != Kind::Call && x < 0. && x.abs() > y.abs() * 1.5);
            self.swipe.id = message.filter(|_| self.closed.is_none() && !self.picks.on()).map(|it| it.id.clone());
            self.swipe.held = self.swipe.id.is_some();
        }
        if self.swipe.id.is_none() {
            return false;
        }
        if self.swipe.held {
            self.swipe.by = (self.swipe.by + x).min(0.);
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

    pub(crate) fn swiped(&self, id: &str) -> f32 {
        if self.swipe.id.as_deref() == Some(id) { self.swipe.pull.get() } else { 0. }
    }

    /// The arrow that comes out from behind it.
    pub(crate) fn swipe_mark(&self, row: &Row, bounds: Bounds<Pixels>) -> Option<AnyElement> {
        let pull = -self.swiped(&row.message.id);
        let laid = row.laid.as_ref().filter(|_| pull > 1.)?;
        let (ready, theme) = (self.swipe.ready.get(), laid.theme);
        let side = 30. * ((pull / 36.).min(1.) * 0.7 + 0.3 * ready);
        let middle = bounds.right() + px(pull / 2. + 6.);
        let (rest, lit) = (theme.card, theme.accent_fill);
        let t = ready.clamp(0., 1.);
        let arrow = svg().path(icon::REPLY).size(ui::half(side * 0.6)).text_color(ui::mix(theme.muted, gpui::rgb(0xFFFFFF), t));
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
