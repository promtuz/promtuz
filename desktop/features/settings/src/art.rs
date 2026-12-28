//! The pictures at the top of a page, in dots.

use gpui::Bounds;
use gpui::Div;
use gpui::Pixels;
use gpui::Rgba;
use gpui::Window;
use gpui::canvas;
use gpui::div;
use gpui::fill;
use gpui::point;
use gpui::prelude::*;
use gpui::px;
use gpui::size;
use ui::Theme;
use ui::clear;
use ui::icon;
use ui::mix;
use ui::noise;
use ui::surface;

use crate::COLUMN;
use crate::kit::symbol;

/// For how many seconds something moves in them.
pub const LONG: f32 = 7.;
/// From one dot to the next.
const PITCH: f32 = 9.;
/// Seconds a message is on its way.
const TRIP: f32 = 1.7;

/// How a dot looks: how large, and between the quiet ink and the accent.
struct Dot {
    side: f32,
    ink:  f32,
    lit:  f32,
}

const QUIET: Dot = Dot { side: 2., ink: 0.13, lit: 0. };

/// Where the first dot is.
fn edge(long: f32) -> f32 {
    (long - ((long / PITCH) as usize - 1) as f32 * PITCH) / 2.
}

/// The dot nearest to a place.
fn on_dot(at: f32, long: f32) -> f32 {
    edge(long) + ((at - edge(long)) / PITCH).round() * PITCH
}

fn picture(tall: f32, theme: Theme, dot: impl Fn(f32, f32, f32) -> Option<Dot> + 'static) -> Div {
    let card = theme.card;
    let paint = move |bounds: Bounds<Pixels>, _, window: &mut Window, _: &mut gpui::App| {
        let (wide, tall) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        let (columns, rows) = ((wide / PITCH) as usize, (tall / PITCH) as usize);
        let edge = [edge(wide), edge(tall)];
        for i in 0..columns * rows {
            let (x, y) = (edge[0] + (i % columns) as f32 * PITCH, edge[1] + (i / columns) as f32 * PITCH);
            let Some(dot) = dot(wide, x, y) else { continue };
            let ink = Rgba { a: dot.ink, ..theme.text };
            let middle = bounds.origin + point(px(x), px(y));
            let shape = Bounds::centered_at(middle, size(px(dot.side), px(dot.side)));
            window.paint_quad(fill(shape, mix(ink, theme.accent_fill, dot.lit)).corner_radii(px(dot.side / 2.)));
        }
    };
    div()
        .relative()
        .mt(px(20.))
        .h(px(tall))
        .overflow_hidden()
        .child(surface(20., move |_, _| (card, clear(card))))
        .child(canvas(|_, _, _| (), paint).absolute().top_0().left_0().size_full())
}

/// A word under or over something, on the card's own colour.
fn label(text: &'static str, x: f32, y: f32, theme: Theme) -> Div {
    let card = theme.card;
    let text = div().relative().px(px(7.)).text_size(px(12.5)).line_height(px(19.)).text_color(theme.text).child(text);
    let text = div().relative().child(surface(6., move |_, _| (card, clear(card)))).child(text);
    div().absolute().left(px(x - 80.)).w(px(160.)).top(px(y)).flex().justify_center().child(text)
}

fn sign(path: &'static str, x: f32, y: f32, theme: Theme) -> gpui::Svg {
    symbol(path, 24., theme.text).absolute().left(px(x - 12.)).top(px(y - 12.))
}

/// Around something nine dots wide. Its own dots, and the ones it covers.
fn ring(x: f32, y: f32, lit: f32) -> Option<Option<Dot>> {
    match x.hypot(y) / PITCH {
        ..3.9 => Some(None),
        ..4.6 => Some(Some(Dot { side: 5.5, ink: 0.45, lit })),
        _ => None,
    }
}

/// A bump that goes along with each message, `u` of the way there.
fn passing(u: f32, clock: f32) -> f32 {
    let at = clock / TRIP;
    // The last one arrives before everything rests.
    if at.floor() >= (LONG / TRIP).floor() { 0. } else { (-((u - at.fract() * 1.2 + 0.1) / 0.055).powi(2)).exp() }
}

/// How messages travel. `detour` is 1 when none goes directly.
pub fn travel(wide: f32, detour: f32, online: bool, clock: f32, this: &'static str, theme: Theme) -> Div {
    const TALL: f32 = 180.;
    let (high, low, direct) = (on_dot(82., TALL), on_dot(118., TALL), on_dot(21., TALL));
    let nodes = |wide: f32| [104., 390., 676.].map(|x| on_dot(x * wide / COLUMN, wide));
    let on = online as u8 as f32;
    let dot = move |wide: f32, x: f32, y: f32| {
        let [from, relay, to] = nodes(wide);
        for (node, middle) in [(from, high), (relay, low), (to, high)] {
            if let Some(dot) = ring(x - node, y - middle, on) {
                return dot;
            }
        }
        // Room for the words.
        if (x - relay).abs() < 30. && [direct, low - 52.].iter().any(|at| (y - at).abs() < 11.) {
            return None;
        }
        let u = (x - from) / (to - from);
        if !(0. ..=1.).contains(&u) {
            return Some(QUIET);
        }
        let half = 1. - (2. * u - 1.).abs();
        let straight = high - 4. * (high - direct) * u * (1. - u);
        let through = high + (low - high) * half * half * (3. - 2. * half);
        // The change runs along the way, from here to there.
        let turned = (detour * 1.6 - u * 0.6).clamp(0., 1.);
        for (line, lit) in [(straight, 1. - turned), (through, turned)] {
            let far = (y - line).abs();
            if far < PITCH {
                let near = far <= PITCH / 2.;
                let bump = passing(u, clock) * lit * on;
                let side = if near { 4.6 + 2.4 * bump } else { 2.8 + 2.4 * bump };
                return Some(Dot { side, ink: if near { 0.42 } else { 0.3 }, lit: lit * on });
            }
        }
        Some(QUIET)
    };
    let [from, relay, to] = nodes(wide);
    let here = if cfg!(target_os = "macos") { "This Mac" } else { "This computer" };
    picture(TALL, theme, dot)
        .child(sign(this, from, high, theme))
        .child(sign(icon::settings::filled::RELAY, relay, low, theme))
        .child(sign(icon::people::filled::USERS, to, high, theme))
        .child(label(here, from, high + 43., theme))
        .child(label("Relay", relay, low - 61.5, theme))
        .child(label("Your people", to, high + 43., theme))
        .child(label("Direct", relay, direct - 9.5, theme))
}

/// What is written stays readable only at both ends.
pub fn sealed(wide: f32, clock: f32, theme: Theme) -> Div {
    /// How long the three lines of the message are, in dots, and how far down.
    const LINES: [(f32, f32); 3] = [(13., -2.), (18., 0.), (9., 2.)];
    const TALL: f32 = 126.;
    let row = on_dot(50., TALL);
    let centre = |wide: f32| on_dot(wide / 2., wide);
    let dot = move |wide: f32, x: f32, y: f32| {
        let middle = centre(wide);
        if let Some(dot) = ring(x - middle, y - row, 1.) {
            return dot;
        }
        let bump = passing(x / wide, clock);
        let scale = (wide / COLUMN).min(1.);
        for start in [middle - 330. * scale, middle + 174. * scale] {
            let along = x - start;
            let line = LINES.iter().find(|(_, at)| (y - row - at * PITCH).abs() < 1.);
            if line.is_some_and(|(long, _)| (0. ..long * PITCH * scale).contains(&along)) {
                return Some(Dot { side: 4.6 + 2.4 * bump, ink: 0.42, lit: 1. });
            }
        }
        if (x - middle).abs() < 140. * scale && (y - row).abs() < 32. {
            // Each has its own moment to change.
            let i = (x / PITCH) as usize * 64 + (y / PITCH) as usize;
            let turn = (clock * 2.5 + noise(i, 1)) as usize;
            let large = noise(i, turn + 2);
            return Some(Dot { side: if large > 0.5 { 5. } else { 2.6 }, ink: if large > 0.5 { 0.42 } else { 0.2 }, lit: 0.6 * bump });
        }
        Some(QUIET)
    };
    let (middle, scale) = (centre(wide), (wide / COLUMN).min(1.));
    picture(TALL, theme, dot)
        .child(sign(icon::privacy::filled::LOCK, middle, row, theme))
        .child(label("What you write", middle - 250. * scale, 95., theme))
        .child(label(if scale < 0.7 { "Anyone else" } else { "What anyone else sees" }, middle, 95., theme))
        .child(label("What they read", middle + 250. * scale, 95., theme))
}
