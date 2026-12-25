//! In dots: an arrow that drops into a tray, and a tick once the backup is there.

use gpui::Bounds;
use gpui::Pixels;
use gpui::Point;
use gpui::Rgba;
use gpui::Window;
use gpui::fill;
use gpui::point;
use gpui::px;
use gpui::size;
use ui::noise;

/// Dots each way, and from one to the next.
const N: usize = 26;
const PITCH: f32 = 3.;
const MIDDLE: f32 = 12.5;
pub const SIDE: f32 = N as f32 * PITCH;

type Line = &'static [(f32, f32)];

const TRAY: Line = &[(4.5, 15.), (4.5, 18.5), (6.5, 20.5), (18.5, 20.5), (20.5, 18.5), (20.5, 15.)];
const ARROW: [Line; 2] = [&[(12.5, 4.), (12.5, 14.5)], &[(8., 10.), (12.5, 14.5), (17., 10.)]];
const TICK: Line = &[(7., 9.), (12., 14.), (19., 7.)];

/// Seconds an arrow takes, and how many rows the next one is behind.
const DROP: f32 = 1.2;
const BEHIND: f32 = 19.;

pub struct Mark {
    /// How lit each dot is.
    lit:  Vec<f32>,
    /// How far the arrow is on its way down, 0 at rest.
    fall: f32,
}

impl Mark {
    pub fn new() -> Self {
        Self { lit: vec![0.; N * N], fall: 0. }
    }

    fn row(&self) -> f32 {
        (self.fall * self.fall * (3. - 2. * self.fall) * BEHIND).round()
    }

    /// The tick comes after the last arrow has landed.
    pub fn step(&mut self, kept: bool, busy: bool, dt: f32, still: bool) -> bool {
        self.fall += if busy || self.fall > 0. { dt / DROP } else { 0. };
        if self.fall >= 1. || still {
            self.fall = if busy && !still { self.fall % 1. } else { 0. };
        }
        let falls = self.fall > 0.;
        let row = self.row();
        let mut moving = falls || busy && !still;
        for (i, lit) in self.lit.iter_mut().enumerate() {
            let (x, y) = ((i % N) as f32, (i / N) as f32);
            // What has fallen into the tray is gone.
            let arrow = |down: f32| y < 19. && ARROW.iter().any(|line| is_on(line, x, y - down));
            let on = is_on(TRAY, x, y) || if kept && !falls { is_on(TICK, x, y) } else { arrow(row) || falls && arrow(row - BEHIND) };
            let to = on as u8 as f32;
            let most = if still { 1. } else { dt * if falls { 16. } else { 2.5 + 9. * noise(i, 0) } };
            *lit += (to - *lit).clamp(-most, most);
            moving |= *lit != to;
        }
        moving
    }

    pub fn paint(&self, at: Point<Pixels>, ink: Rgba, window: &mut Window) {
        let row = self.row() + 9.;
        let swell = 0.3 * (self.fall * std::f32::consts::PI).sin();
        for (i, &lit) in self.lit.iter().enumerate() {
            let (x, y) = (i % N, i / N);
            // The quiet ones light up where the arrow passes, and end without an edge.
            let far = (x as f32 - MIDDLE).hypot(y as f32 - MIDDLE) / MIDDLE;
            let wave = swell * (-(y as f32 - row).powi(2) / 14.).exp();
            let quiet = (0.22 + wave) * ((1.15 - far) * 2.5).clamp(0., 1.);
            let (side, a) = (1. + lit, lit.max(quiet));
            if a > 0.01 {
                let middle = at + point(px((x as f32 + 0.5) * PITCH), px((y as f32 + 0.5) * PITCH));
                window.paint_quad(fill(Bounds::centered_at(middle, size(px(side), px(side))), Rgba { a: ink.a * a, ..ink }));
            }
        }
    }
}

fn is_on(line: Line, x: f32, y: f32) -> bool {
    line.windows(2).any(|ends| {
        let ((ax, ay), (bx, by)) = (ends[0], ends[1]);
        let (dx, dy) = (bx - ax, by - ay);
        let t = (((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy)).clamp(0., 1.);
        (x - ax - t * dx).hypot(y - ay - t * dy) < 0.8
    })
}
