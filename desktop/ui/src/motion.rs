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
    pub fn new(value: f32, stiffness: f32, damping: f32) -> Self {
        let state = SpringState { position: value, velocity: 0. };
        Self { spring: SpringConfig::new(stiffness, damping, 1.), state }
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

/// Seconds since the last frame, for `Motion::step`. `None` for one that starts moving now.
pub fn frame_time(drawn: Option<Instant>, cx: &App) -> f32 {
    if cx.reduce_motion() {
        return f32::INFINITY;
    }
    drawn.map_or(0., |drawn| (cx.background_executor().now() - drawn).as_secs_f32().min(0.05))
}

pub fn mix(from: Rgba, to: Rgba, t: f32) -> Rgba {
    let at = |a: f32, b: f32| a + (b - a) * t;
    Rgba { r: at(from.r, to.r), g: at(from.g, to.g), b: at(from.b, to.b), a: at(from.a, to.a) }
}
