use std::f32::consts::TAU;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Instant;

use gpui::App;
use gpui::Pixels;
use gpui::Rgba;
use gpui::SpringConfig;
use gpui::SpringState;
use gpui::px;

/// A value that springs to its target. Changing the target midway keeps the speed it had.
pub struct Motion {
    spring: SpringConfig,
    state:  SpringState,
}

impl Motion {
    /// Apple's springs, by the names and numbers SwiftUI has for them.
    fn spring(value: f32, seconds: f32, bounce: f32) -> Self {
        let speed = TAU / seconds;
        let state = SpringState { position: value, velocity: 0. };
        Self { spring: SpringConfig::new(speed * speed, 2. * (1. - bounce) * speed, 1.), state }
    }

    /// Never passes its target.
    pub fn smooth(value: f32, seconds: f32) -> Self {
        Self::spring(value, seconds, 0.)
    }

    /// Passes it by a hair, which feels quicker.
    pub fn snappy(value: f32, seconds: f32) -> Self {
        Self::spring(value, seconds, 0.15)
    }

    /// For small things that pop.
    pub fn bouncy(value: f32, seconds: f32) -> Self {
        Self::spring(value, seconds, 0.3)
    }

    /// Shakes its head when it is given a push.
    pub fn shaky(value: f32) -> Self {
        Self::spring(value, 0.2, 0.77)
    }

    pub fn get(&self) -> f32 {
        self.state.position
    }

    pub fn jump(&mut self, value: f32) {
        self.state = SpringState { position: value, velocity: 0. };
    }

    /// Moves it at once, keeping its speed.
    pub fn shift(&mut self, by: f32) {
        self.state.position += by;
    }

    /// `true` while it still moves. An endless `dt` lands on the target.
    pub fn step(&mut self, target: f32, dt: f32) -> bool {
        let next = self.spring.step(self.state, target, dt.min(10.));
        let moving = !self.spring.is_settled(next, target, 0.002);
        self.state = if moving { next } else { SpringState { position: target, velocity: 0. } };
        moving
    }
}

/// Letters that grow do so in half points. The renderer keeps every size it ever drew.
pub fn half(size: f32) -> Pixels {
    px((size * 2.).round() / 2.)
}

/// Everything that moves takes five times as long, to look at it closely. Until the app quits.
pub static SLOW: AtomicBool = AtomicBool::new(false);

/// Seconds since the last frame, for `Motion::step`. `None` for one that starts moving now.
pub fn frame_time(drawn: Option<Instant>, cx: &App) -> f32 {
    if cx.reduce_motion() {
        return f32::INFINITY;
    }
    let speed = if SLOW.load(Ordering::Relaxed) { 0.2 } else { 1. };
    drawn.map_or(0., |drawn| (cx.background_executor().now() - drawn).as_secs_f32().min(0.05) * speed)
}

pub fn mix(from: Rgba, to: Rgba, t: f32) -> Rgba {
    let at = |a: f32, b: f32| a + (b - a) * t;
    Rgba { r: at(from.r, to.r), g: at(from.g, to.g), b: at(from.b, to.b), a: at(from.a, to.a) }
}
