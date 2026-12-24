use gpui::Rgba;
use gpui::SpringConfig;
use gpui::SpringState;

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

    /// `true` while it still moves. An endless `dt` lands on the target.
    pub fn step(&mut self, target: f32, dt: f32) -> bool {
        let next = self.spring.step(self.state, target, dt.min(10.));
        let moving = !self.spring.is_settled(next, target, 0.002);
        self.state = if moving { next } else { SpringState { position: target, velocity: 0. } };
        moving
    }
}

pub fn mix(from: Rgba, to: Rgba, t: f32) -> Rgba {
    let at = |a: f32, b: f32| a + (b - a) * t;
    Rgba { r: at(from.r, to.r), g: at(from.g, to.g), b: at(from.b, to.b), a: at(from.a, to.a) }
}
