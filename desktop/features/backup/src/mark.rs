//! An arrow that drops into a tray, and a tick once the backup is there.

use gpui::LineCap;
use gpui::LineJoin;
use gpui::PathBuilder;
use gpui::PathStyle;
use gpui::Pixels;
use gpui::Point;
use gpui::Rgba;
use gpui::StrokeOptions;
use gpui::Window;
use gpui::point;
use gpui::px;
use ui::Motion;

/// Seconds an arrow takes.
const DROP: f32 = 1.1;

pub struct Mark {
    kept: Motion,
    /// How far the arrow is on its way down, 0 at rest.
    fall: f32,
}

impl Mark {
    pub fn new(kept: bool) -> Self {
        Self { kept: Motion::new(kept as u8 as f32, 130., 20.), fall: 0. }
    }

    /// The tick comes after the last arrow has landed.
    pub fn step(&mut self, kept: bool, busy: bool, dt: f32, still: bool) -> bool {
        if still {
            (self.kept, self.fall) = (Motion::new((kept && !busy) as u8 as f32, 130., 20.), 0.);
            return false;
        }
        let falls = busy || self.fall > 0.;
        let moving = self.kept.step((kept && !falls) as u8 as f32, dt);
        if falls && self.kept.get() < 0.05 {
            let next = self.fall + dt / DROP;
            self.fall = if next < 1. { next } else if busy { next - 1. } else { 0. };
        }
        moving || falls
    }

    /// From its corner, `side` wide.
    pub fn paint(&self, at: Point<Pixels>, side: f32, ink: Rgba, window: &mut Window) {
        let unit = side / 24.;
        let kept = self.kept.get().clamp(0., 1.);
        let mut line = |points: &[(f32, f32)], part: f32, ink: Rgba| {
            let round = StrokeOptions { line_width: 1.9 * unit, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() };
            let mut path = PathBuilder::default().with_style(PathStyle::Stroke(round));
            path.add_polygon(&first(points, part).into_iter().map(|(x, y)| at + point(px(x * unit), px(y * unit))).collect::<Vec<_>>(), false);
            if part > 0.01 && let Ok(path) = path.build() {
                window.paint_path(path, ink);
            }
        };
        let corner = |x: f32, turn: f32| (0..=8).map(move |i| {
            let angle = (turn - i as f32 / 8.) * std::f32::consts::FRAC_PI_2;
            (x + 3.5 * angle.cos(), 16.5 + 3.5 * angle.sin())
        });
        let tray: Vec<_> = [(3.5, 14.5)].into_iter().chain(corner(7., 2.)).chain(corner(17., 1.)).chain([(20.5, 14.5)]).collect();
        line(&tray, 1., ink);

        // The next one comes in from above as this one goes.
        for turn in [0., 1.] {
            let fall = self.fall - turn;
            let down = if self.fall == 0. { 0. } else { fall.signum() * fall.abs().powi(2) * 9. };
            let there = (1. - fall.abs() * 1.6).clamp(0., 1.) * (1. - kept * 2.5).max(0.);
            let ink = Rgba { a: ink.a * there, ..ink };
            if there > 0. {
                let y = down + kept * 5.;
                line(&[(12., 3. + y), (12., 14. + y)], 1., ink);
                line(&[(7.5, 9.5 + y), (12., 14. + y), (16.5, 9.5 + y)], 1., ink);
            }
        }
        line(&[(7., 9.), (10.7, 12.7), (17.5, 5.)], (kept * 1.7 - 0.7).max(0.), ink);
    }
}

/// The first `part` of a line through these points.
fn first(points: &[(f32, f32)], part: f32) -> Vec<(f32, f32)> {
    let long = |a: (f32, f32), b: (f32, f32)| (b.0 - a.0).hypot(b.1 - a.1);
    let mut left = part * points.windows(2).map(|it| long(it[0], it[1])).sum::<f32>();
    let mut path = vec![points[0]];
    for it in points.windows(2) {
        let t = (left / long(it[0], it[1]).max(f32::EPSILON)).min(1.);
        path.push((it[0].0 + (it[1].0 - it[0].0) * t, it[0].1 + (it[1].1 - it[0].1) * t));
        left -= long(it[0], it[1]);
        if left <= 0. {
            break;
        }
    }
    path
}
