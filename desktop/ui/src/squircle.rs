//! A rounded box whose corners ease into its sides, which gpui's own corners don't.

use gpui::Background;
use gpui::Bounds;
use gpui::Canvas;
use gpui::FocusHandle;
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
    bounds:  Bounds<Pixels>,
    /// Clockwise from the top right.
    corners: [Corner; 4],
}

#[derive(Clone, Copy)]
struct Corner {
    /// How far it runs along each side.
    reach: f32,
    /// Of the superellipse it is a quarter of.
    power: f32,
}

impl Squircle {
    /// Cuts as much off the tip of each corner as a round one of `radius` does.
    pub fn new(bounds: Bounds<Pixels>, radius: Pixels) -> Self {
        Self::uneven(bounds, [f32::from(radius); 4])
    }

    /// A radius for each corner, clockwise from the top right.
    pub fn uneven(bounds: Bounds<Pixels>, radii: [f32; 4]) -> Self {
        let half = (f32::from(bounds.size.width.min(bounds.size.height)) / 2.).max(0.01);
        let corners = radii.map(|radius| {
            let radius = radius.clamp(0.01, half);
            let reach = (radius * 1.6).min(half);
            let cut = radius * (1. - std::f32::consts::FRAC_1_SQRT_2);
            Corner { reach, power: -std::f32::consts::LN_2 / (1. - cut / reach).ln() }
        });
        Self { bounds, corners }
    }

    pub fn bounds(&self) -> Bounds<Pixels> {
        self.bounds
    }

    /// How deep inside the edge a point is.
    pub fn depth(&self, at: Point<Pixels>) -> f32 {
        let (from, half) = (at - self.bounds.center(), self.bounds.size / 2.);
        let corner = match (from.x >= px(0.), from.y >= px(0.)) {
            (true, false) => 0,
            (true, true) => 1,
            (false, true) => 2,
            (false, false) => 3,
        };
        let Corner { reach, power } = self.corners[corner];
        let x = f32::from(from.x.abs() - half.width) + reach;
        let y = f32::from(from.y.abs() - half.height) + reach;
        let out = (x.max(0.).powf(power) + y.max(0.).powf(power)).powf(1. / power);
        reach - out - x.max(y).min(0.)
    }

    /// Clockwise from the top right corner.
    fn outline(&self) -> Vec<Point<Pixels>> {
        let half = self.bounds.size / 2.;
        let corner = |turn: usize, i: usize| {
            let Corner { reach, power } = self.corners[turn];
            let (sin, cos) = (i as f32 / STEPS as f32 * std::f32::consts::FRAC_PI_2).sin_cos();
            let along = |v: f32| px(reach * (v.max(0.).powf(2. / power) - 1.));
            (half.width + along(sin), half.height + along(cos))
        };
        let quarter = |turn: usize, i: usize| match turn {
            0 => (corner(0, i).0, -corner(0, i).1),
            1 => (corner(1, STEPS - i).0, corner(1, STEPS - i).1),
            2 => (-corner(2, i).0, corner(2, i).1),
            _ => (-corner(3, STEPS - i).0, -corner(3, STEPS - i).1),
        };
        (0..4)
            .flat_map(|turn| (0..=STEPS).map(move |i| (turn, i)))
            .map(|(turn, i)| quarter(turn, i))
            .map(|(x, y)| self.bounds.center() + point(x, y))
            .collect()
    }

    pub fn fill(&self, color: impl Into<Background>, window: &mut Window) {
        self.paint(PathBuilder::fill(), color, window);
    }

    /// All of `around` but what is inside.
    pub fn shade(&self, around: Bounds<Pixels>, color: Rgba, window: &mut Window) {
        let mut path = PathBuilder::fill();
        path.add_polygon(&[around.origin, around.top_right(), around.bottom_right(), around.bottom_left()], true);
        self.paint(path, color, window);
    }

    pub fn stroke(&self, width: Pixels, color: Rgba, window: &mut Window) {
        self.paint(PathBuilder::stroke(width), color, window);
    }

    pub fn dashes(&self, width: Pixels, dash: Pixels, color: Rgba, window: &mut Window) {
        self.paint(PathBuilder::stroke(width).dash_array(&[dash, dash]), color, window);
    }

    /// The first `part` of its edge, clockwise from the middle of the top.
    pub fn trace(&self, width: Pixels, part: f32, color: Rgba, window: &mut Window) {
        let top = point(self.bounds.center().x, self.bounds.top());
        let edge: Vec<_> = [top].into_iter().chain(self.outline()).chain([top]).collect();
        let long = |pair: &[Point<Pixels>]| (pair[1] - pair[0]).magnitude() as f32;
        let mut left = part * edge.windows(2).map(long).sum::<f32>();
        let mut path = vec![top];
        for pair in edge.windows(2) {
            if left <= 0. {
                break;
            }
            let part = (left / long(pair).max(0.001)).min(1.);
            path.push(pair[0] + (pair[1] - pair[0]) * part);
            left -= long(pair);
        }
        let mut stroke = PathBuilder::stroke(width);
        stroke.add_polygon(&path, false);
        if let Some(path) = stroke.build().ok().filter(|_| part > 0.) {
            window.paint_path(path, color);
        }
    }

    fn paint(&self, mut path: PathBuilder, color: impl Into<Background>, window: &mut Window) {
        path.add_polygon(&self.outline(), true);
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
            if fill.a > 0. {
                Squircle::new(bounds, px(radius)).fill(fill, window);
            }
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

pub fn clear(color: Rgba) -> Rgba {
    Rgba { a: 0., ..color }
}

/// 1 while the keyboard is on `handle`.
pub fn focused(handle: &FocusHandle, window: &Window) -> f32 {
    (handle.is_focused(window) && window.last_input_was_keyboard()) as u8 as f32
}
