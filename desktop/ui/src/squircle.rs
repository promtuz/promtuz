//! A rounded box whose corners ease into its sides, which gpui's own corners don't.

use gpui::Background;
use gpui::Bounds;
use gpui::Canvas;
use gpui::Hitbox;
use gpui::HitboxBehavior;
use gpui::PathBuilder;
use gpui::Pixels;
use gpui::Point;
use gpui::Rgba;
use gpui::Window;
use gpui::canvas;
use gpui::point;
use gpui::prelude::*;
use gpui::px;

const STEPS: usize = 24;

pub struct Squircle {
    bounds: Bounds<Pixels>,
    /// How far a corner runs along each side.
    reach:  f32,
    /// Of the superellipse each corner is a quarter of.
    power:  f32,
}

impl Squircle {
    /// Cuts as much off the tip of each corner as a round one of `radius` does.
    pub fn new(bounds: Bounds<Pixels>, radius: Pixels) -> Self {
        let half = f32::from(bounds.size.width.min(bounds.size.height)) / 2.;
        let radius = f32::from(radius).clamp(0.01, half.max(0.01));
        let reach = (radius * 1.6).min(half.max(0.01));
        let cut = radius * (1. - std::f32::consts::FRAC_1_SQRT_2);
        Self { bounds, reach, power: -std::f32::consts::LN_2 / (1. - cut / reach).ln() }
    }

    pub fn bounds(&self) -> Bounds<Pixels> {
        self.bounds
    }

    /// How deep inside the edge a point is.
    pub fn depth(&self, at: Point<Pixels>) -> f32 {
        let (from, half) = (at - self.bounds.center(), self.bounds.size / 2.);
        let x = f32::from(from.x.abs() - half.width) + self.reach;
        let y = f32::from(from.y.abs() - half.height) + self.reach;
        let out = (x.max(0.).powf(self.power) + y.max(0.).powf(self.power)).powf(1. / self.power);
        self.reach - out - x.max(y).min(0.)
    }

    /// Clockwise from the top right corner.
    fn outline(&self) -> Vec<Point<Pixels>> {
        let half = self.bounds.size / 2.;
        let corner = |i: usize| {
            let (sin, cos) = (i as f32 / STEPS as f32 * std::f32::consts::FRAC_PI_2).sin_cos();
            let along = |v: f32| px(self.reach * (v.max(0.).powf(2. / self.power) - 1.));
            (half.width + along(sin), half.height + along(cos))
        };
        let quarter = |turn: usize, i: usize| match turn {
            0 => (corner(i).0, -corner(i).1),
            1 => (corner(STEPS - i).0, corner(STEPS - i).1),
            2 => (-corner(i).0, corner(i).1),
            _ => (-corner(STEPS - i).0, -corner(STEPS - i).1),
        };
        (0..4)
            .flat_map(|turn| (0..=STEPS).map(move |i| (turn, i)))
            .map(|(turn, i)| quarter(turn, i))
            .map(|(x, y)| self.bounds.center() + point(x, y))
            .collect()
    }

    pub fn fill(&self, color: impl Into<Background>, window: &mut Window) {
        self.paint(PathBuilder::fill(), &self.outline(), true, color, window);
    }

    pub fn stroke(&self, width: Pixels, color: Rgba, window: &mut Window) {
        self.paint(PathBuilder::stroke(width), &self.outline(), true, color, window);
    }

    /// Strokes a share `length` of the way round, starting a share `from` in.
    pub fn stroke_part(&self, from: f32, length: f32, width: Pixels, color: Rgba, window: &mut Window) {
        let mut outline = self.outline();
        outline.push(outline[0]);
        let sides: Vec<_> = outline.windows(2).map(|ends| (ends[0], ends[1] - ends[0])).collect();
        let around: f32 = sides.iter().map(|(_, side)| side.magnitude() as f32).sum();
        let at = |share: f32| {
            let mut left = share.rem_euclid(1.) * around;
            for (start, side) in &sides {
                let long = side.magnitude() as f32;
                if left <= long && long > 0. {
                    return *start + *side * (left / long);
                }
                left -= long;
            }
            outline[0]
        };
        let part: Vec<_> = (0..=96).map(|i| at(from + length * i as f32 / 96.)).collect();
        self.paint(PathBuilder::stroke(width), &part, false, color, window);
    }

    fn paint(
        &self, mut path: PathBuilder, points: &[Point<Pixels>], closed: bool, color: impl Into<Background>,
        window: &mut Window,
    ) {
        path.add_polygon(points, closed);
        if let Ok(path) = path.build() {
            window.paint_path(path, color);
        }
    }
}

/// The background of the positioned element it is the first child of. `colors` gives the fill and
/// the border, told whether the pointer is over it.
pub fn surface(radius: f32, colors: impl Fn(bool, &Window) -> (Rgba, Rgba) + 'static) -> Canvas<Hitbox> {
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |bounds, hitbox, window, _| {
            let (fill, border) = colors(hitbox.is_hovered(window), window);
            Squircle::new(bounds, px(radius)).fill(fill, window);
            if border.a > 0. {
                let inner = Squircle::new(bounds.inset(px(0.75)), px(radius - 0.75));
                inner.stroke(px(1.5), border, window);
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}
