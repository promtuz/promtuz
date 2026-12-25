//! A QR code that acts out its own state: every block moves by itself, so any state can follow any
//! other, even halfway.

use std::collections::VecDeque;

use gpui::Bounds;
use gpui::Corners;
use gpui::Pixels;
use gpui::Rgba;
use gpui::SpringConfig;
use gpui::SvgRenderer;
use gpui::Window;
use gpui::fill;
use gpui::point;
use gpui::px;
use gpui::rgb;
use gpui::size;
use qrcodegen::QrCode;
use qrcodegen::QrCodeEcc;
use qrcodegen::QrSegment;
use qrcodegen::Version;

use crate::Squircle;
use crate::mix;

const N: usize = Qr::SIZE;
/// The drawn signs are laid out on a grid this wide.
const ART: f32 = 33.;
const SPRING: SpringConfig = SpringConfig::new(330., 26., 1.);
/// Less ink than this leaves a block a dot of the background. More makes it as large as the ink.
const FAINT: f32 = 0.12;
/// By then a change has reached every block.
const SPREAD: f32 = 0.7;

#[derive(Clone, PartialEq)]
pub enum Face {
    /// No code yet: blocks grow and shrink at random.
    Shuffle,
    /// `SIZE * SIZE` blocks by row, `true` for dark.
    Code(Vec<bool>),
    Offline,
    Tick,
    /// What `sign` drew: how much of each block is ink.
    Sign(Vec<f32>),
    /// Every block grown together into one surface of this colour.
    Filled(Rgba),
}

struct Block {
    x:      usize,
    y:      usize,
    finder: bool,
    size:   f32,
    speed:  f32,
    color:  Rgba,
    /// The face this block shows, by its number.
    face:   usize,
}

struct Shown {
    number: usize,
    face:   Face,
    since:  f32,
}

pub struct Qr {
    blocks:  Vec<Block>,
    /// Newest last. Older ones stay until the newest has reached every block.
    faces:   VecDeque<Shown>,
    finders: Rgba,
    clock:   f32,
}

impl Default for Qr {
    fn default() -> Self {
        let block = |i| {
            let (x, y) = (i % N, i / N);
            Block { x, y, finder: is_finder(x, y), size: 0., speed: 0., color: blue(x, y), face: 0 }
        };
        Self {
            blocks:  (0..N * N).map(block).collect(),
            faces:   VecDeque::from([Shown { number: 0, face: Face::Shuffle, since: 0. }]),
            finders: blue(N / 2, N / 2),
            clock:   0.,
        }
    }
}

impl Qr {
    /// Blocks per side of a version 11 code.
    pub const SIZE: usize = 61;
    /// Side of the white plate, in blocks: the code and the empty border scanners need.
    pub const PLATE: f32 = N as f32 + 8.;

    /// The blocks of a code. Always the same number, so one code can turn into the next.
    pub fn blocks(data: &[u8]) -> Option<Vec<bool>> {
        let version = Version::new((Self::SIZE as u8 - 17) / 4);
        let segments = [QrSegment::make_bytes(data)];
        let code = QrCode::encode_segments_advanced(&segments, QrCodeEcc::Low, version, version, None, true).ok()?;
        let side = 0..Self::SIZE as i32;
        Some(side.clone().flat_map(|y| side.clone().map(move |x| (x, y))).map(|(x, y)| code.get_module(x, y)).collect())
    }

    pub fn show(&mut self, face: Face) {
        let last = self.faces.back().expect("a face is always shown");
        if last.face != face {
            let number = last.number + 1;
            self.faces.push_back(Shown { number, face, since: self.clock });
        }
    }

    /// Whether every block has grown into the surface.
    pub fn is_filled(&self) -> bool {
        matches!(self.faces.back(), Some(Shown { face: Face::Filled(_), .. }))
            && self.blocks.iter().all(|b| b.size > 0.9)
    }

    /// Moves on by `dt` seconds. `true` while it needs another frame. `still` shows each state
    /// at rest, for people who turned motion off.
    pub fn step(&mut self, dt: f32, still: bool) -> bool {
        self.clock += dt;
        while self.faces.len() > 1 && (still || self.clock - self.faces[1].since > SPREAD) {
            self.faces.pop_front();
        }
        let newest = self.faces.back().expect("a face is always shown");
        let mut moving = !still
            && (matches!(newest.face, Face::Shuffle | Face::Offline) || self.clock - newest.since < SPREAD);
        let [[pp, pv], [vp, vv]] = SPRING.propagator(dt);
        let ease = if still { 1. } else { 1. - (-11. * dt).exp() };

        for block in &mut self.blocks {
            let reached = |s: &&Shown| still || self.clock - s.since >= s.face.delay(block.x, block.y);
            let Some(shown) = self.faces.iter().rev().find(reached) else { continue };
            let (target, color) = shown.face.look(block, self.clock - shown.since, still);
            if block.face != shown.number {
                block.face = shown.number;
                if target == 1. && matches!(shown.face, Face::Code(_) | Face::Tick | Face::Sign(_)) {
                    block.speed += 4.;
                }
            }
            block.color = mix(block.color, color, ease);
            if still {
                (block.size, block.speed) = (target, 0.);
                continue;
            }
            let away = block.size - target;
            let (next, speed) = (target + pp * away + pv * block.speed, vp * away + vv * block.speed);
            (block.size, block.speed) = if next < 0. { (0., 0.) } else { (next, speed) };
            moving |= away.abs() > 0.002 || block.speed.abs() > 0.02;
        }
        let finders = match newest.face {
            Face::Offline => rgb(0xB0B2B6),
            // The surface is rounder than the corners they sit in.
            Face::Filled(color) => Rgba { a: 0., ..color },
            Face::Sign(_) => Rgba { a: 0., ..blue(N / 2, N / 2) },
            _ => blue(N / 2, N / 2),
        };
        self.finders = mix(self.finders, finders, ease);
        moving
    }

    /// Draws the blocks, `module` wide each, centred on a plate the caller painted. They stay
    /// inside it.
    pub fn paint(&self, plate: &Squircle, module: Pixels, window: &mut Window) {
        let start = plate.bounds().center() - point(module, module) * (N as f32 / 2.);
        let place = |x: f32, y: f32, side: f32| {
            Bounds::new(start + point(module * x, module * y), size(module * side, module * side))
        };
        window.paint_layer(|window| {
            for (x, y) in [(0, 0), (N - 7, 0), (0, N - 7)] {
                let (x, y) = (x as f32, y as f32);
                let ring = fill(place(x, y, 7.), gpui::transparent_black());
                window.paint_quad(
                    ring.corner_radii(module * 1.95).border_widths(module).border_color(self.finders),
                );
                window.paint_quad(fill(place(x + 2., y + 2., 3.), self.finders).corner_radii(module * 0.8));
            }
        });
        let size_at = |x: usize, y: usize| match x < N && y < N {
            true => self.blocks[y * N + x].size,
            false => 0.,
        };
        // Overlaps hide the hairline between two joined blocks.
        let overlap = 0.5 / window.scale_factor();
        window.paint_layer(|window| {
            for b in self.blocks.iter().filter(|b| b.size > 0.02) {
                let cell = place(b.x as f32, b.y as f32, 1.);
                let grown = if b.size > 0.96 { overlap } else { 0. };
                let side = (f32::from(module) * b.size.min(1.12) + grown).min(2. * plate.depth(cell.center()));
                if side <= 0. {
                    continue;
                }
                let joined = |x, y| ((size_at(x, y).min(b.size) - 0.72) / 0.24).clamp(0., 1.);
                let (up, down) = (joined(b.x, b.y.wrapping_sub(1)), joined(b.x, b.y + 1));
                let (left, right) = (joined(b.x.wrapping_sub(1), b.y), joined(b.x + 1, b.y));
                let round = |a: f32, b: f32| px(side * 0.45 * (1. - a.max(b)));
                let quad = fill(Bounds::centered_at(cell.center(), size(px(side), px(side))), b.color);
                window.paint_quad(quad.corner_radii(Corners {
                    top_left:     round(up, left),
                    top_right:    round(up, right),
                    bottom_right: round(down, right),
                    bottom_left:  round(down, left),
                }));
            }
        });
    }
}

impl Face {
    /// Seconds until this face reaches a block.
    fn delay(&self, x: usize, y: usize) -> f32 {
        let (u, v) = art(x, y);
        let from = |cx: f32, cy: f32| (u - cx).hypot(v - cy) / 23.;
        let chance = |salt| noise(y * N + x, salt);
        match self {
            Self::Shuffle => chance(3) * 0.25,
            Self::Code(_) => from(16.5, 16.5) * 0.25 + chance(5) * 0.3,
            Self::Offline => from(16.5, 16.5) * 0.4,
            Self::Tick if tick(u, v) <= 0. => 0.1 + (u - 9.) / 15. * 0.28,
            Self::Tick => from(16.5, 16.5) * 0.16,
            Self::Sign(_) => from(16.5, 16.5) * 0.2 + chance(5) * 0.06,
            Self::Filled(_) => from(15.5, 18.5) * 0.34,
        }
    }

    /// Size and colour of a block `t` seconds into this face.
    fn look(&self, block: &Block, t: f32, still: bool) -> (f32, Rgba) {
        let i = block.y * N + block.x;
        let blue = blue(block.x, block.y);
        let faded = |c, strength| mix(rgb(0xFFFFFF), c, strength);
        let (u, v) = art(block.x, block.y);
        let around = |distance: f32| if distance < 1.2 { 0. } else { 0.3 };
        match self {
            Self::Filled(color) => (1., *color),
            Self::Sign(ink) => match ink.get(i) {
                Some(&ink) if ink > FAINT => (grown(ink), blue),
                _ => (0.2, faded(blue, 0.45)),
            },
            _ if block.finder => (0., blue),
            Self::Shuffle => {
                let turn = if still { 0 } else { (t / 1.1 + noise(i, 7)) as usize };
                (if noise(i, turn + 11) < 0.42 { 0.74 } else { 0.2 }, blue)
            },
            Self::Code(dark) => (dark.get(i).is_some_and(|dark| *dark) as u8 as f32, blue),
            Self::Tick => match tick(u, v) {
                d if d <= 0. => (1., blue),
                d => (around(d), faded(blue, 0.6)),
            },
            Self::Offline => {
                let grey = rgb(0x6B6F76);
                let (d, part) = no_wifi(u, v);
                if d > 0. {
                    return (around(d), faded(grey, 0.45));
                }
                // The waves light up one after another: it is still trying.
                let pulse = (t % 1.8 - 0.5 - part * 0.2) / 0.6;
                let dim = if still || part > 2. || !(0. ..1.).contains(&pulse) {
                    0.
                } else {
                    (pulse * std::f32::consts::PI).sin()
                };
                (1., faded(grey, 1. - 0.55 * dim))
            },
        }
    }
}

/// Someone's initials in blocks, or a person without any. Slow the first time, when it reads the
/// system's fonts.
pub fn sign(initials: &str, svg: &SvgRenderer) -> Option<Vec<f32>> {
    if initials.is_empty() {
        return drawn(r#"<circle cx="120" cy="48" r="13"/><path d="M94 90a26 22 0 0 1 52 0z"/>"#, true, svg);
    }
    let text = initials.replace('&', "&amp;").replace('<', "&lt;");
    let text = format!(r#"<text x="120" y="75" text-anchor="middle" font-family="system-ui, sans-serif" font-weight="700" font-size="40">{text}</text>"#);
    drawn(&text, false, svg)
}

/// An arrow into a tray, for what is being kept.
pub fn keep_sign(svg: &SvgRenderer) -> Option<Vec<f32>> {
    const ARROW: &str = r##"<path d="M120 24v42M101 49l19 19 19-19M88 75v7q0 9 9 9h46q9 0 9-9v-7" fill="none" stroke="#000" stroke-width="7" stroke-linecap="round" stroke-linejoin="round"/>"##;
    drawn(ARROW, true, svg)
}

/// Only `whole` blocks, or dots as large as their ink.
fn drawn(body: &str, whole_blocks: bool, svg: &SvgRenderer) -> Option<Vec<f32>> {
    /// Pixels per block, for initials that aren't too wide.
    const FINE: f32 = 2.6;
    const WIDEST: f32 = 47.;
    /// A block is looked at this many times each way, for smooth edges.
    const PARTS: usize = 4;
    let drawing = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="240" height="120">{body}</svg>"#);
    let image = svg.render_single_frame(drawing.as_bytes(), 1.).ok()?;
    let (wide, bytes) = (image.size(0).width.0 as usize, image.as_bytes(0)?);
    let ink: Vec<_> = bytes.as_chunks::<4>().0.iter().enumerate().filter(|(_, it)| it[3] > 127).map(|(i, _)| (i % wide, i / wide)).collect();
    let (left, right) = (ink.iter().map(|it| it.0).min()?, ink.iter().map(|it| it.0).max()?);
    let (top, bottom) = (ink.iter().map(|it| it.1).min()?, ink.iter().map(|it| it.1).max()?);
    let (width, height) = ((right + 1 - left) as f32, (bottom + 1 - top) as f32);
    let step = FINE.max(width / WIDEST);
    // Whole blocks from top to bottom, and from the left: straight edges stay sharp.
    let step = height / (height / step).round().max(1.);
    let first = |length: f32| ((N as f32 - length / step) / 2.).round();
    let (first_x, first_y) = (first(width), first(height));
    let part = |i: usize| (i as f32 + 0.5) / PARTS as f32;
    let ink = |x: usize, y: usize, i: usize| {
        let x = left as f32 + (x as f32 + part(i % PARTS) - first_x) * step;
        let y = top as f32 + (y as f32 + part(i / PARTS) - first_y) * step;
        let inside = x >= 0. && y >= 0. && x < wide as f32;
        bytes.get((y as usize * wide + x as usize) * 4 + 3).filter(|_| inside).map_or(0., |it| *it as f32 / 255.)
    };
    let block = |i: usize| (0..PARTS * PARTS).map(|part| ink(i % N, i / N, part)).sum::<f32>() / (PARTS * PARTS) as f32;
    let inks: Vec<_> = (0..N * N).map(block).collect();
    // Along a straight edge every block has the same ink, and a row of dots would look like a comb.
    let whole = |i: usize| {
        let same = |it: usize| inks.get(it).is_some_and(|ink| (ink - inks[i]).abs() < 0.06);
        whole_blocks || [1, N].iter().any(|&by| {
            let at = |steps: isize| same(i.wrapping_add_signed(steps * by as isize));
            at(-1) && at(1) || at(1) && at(2) || at(-1) && at(-2)
        })
    };
    Some((0..N * N).map(|i| if whole(i) { inks[i].round() } else { inks[i] }).collect())
}

fn is_finder(x: usize, y: usize) -> bool {
    let (left, top) = (x < 8, y < 8);
    (left && top) || (x >= N - 8 && top) || (left && y >= N - 8)
}

fn art(x: usize, y: usize) -> (f32, f32) {
    let at = |v: usize| (v as f32 + 0.5) * ART / N as f32;
    (at(x), at(y))
}

fn blue(x: usize, y: usize) -> Rgba {
    mix(rgb(0x3D7AB9), rgb(0x2868AA), (x + y) as f32 / (2 * N) as f32)
}

/// A fixed random number from 0 to 1.
pub fn noise(i: usize, salt: usize) -> f32 {
    let mut h = (i as u32).wrapping_mul(0x9E37_79B1) ^ (salt as u32).wrapping_mul(0x85EB_CA77);
    h = (h ^ (h >> 15)).wrapping_mul(0x2C1B_3C6D);
    h = (h ^ (h >> 12)).wrapping_mul(0x297A_2D39);
    (h ^ (h >> 15)) as f32 / u32::MAX as f32
}

/// The size of a block with this much ink. Nearly full ones fill up: a hairline would show between them.
fn grown(ink: f32) -> f32 {
    if ink > 0.8 { 1. } else { ink.sqrt() * 0.92 }
}

/// Distance to a line, negative inside its stroke.
fn stroke(u: f32, v: f32, from: (f32, f32), to: (f32, f32), half: f32) -> f32 {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let along = (((u - from.0) * dx + (v - from.1) * dy) / (dx * dx + dy * dy)).clamp(0., 1.);
    (u - from.0 - dx * along).hypot(v - from.1 - dy * along) - half
}

fn tick(u: f32, v: f32) -> f32 {
    stroke(u, v, (9.5, 16.8), (14.5, 21.8), 1.15).min(stroke(u, v, (14.5, 21.8), (24.5, 11.8), 1.15))
}

/// Distance to the sign and which part is nearest: 0 dot, 1 and 2 waves, 3 the cross.
fn no_wifi(u: f32, v: f32) -> (f32, f32) {
    let (dx, dy) = (u - 16.5, 21. - v);
    let wave = |radius: f32| {
        // Past either end of the wave, the distance is to that end.
        let angle = dx.atan2(dy).clamp(-0.85, 0.85);
        (dx - radius * angle.sin()).hypot(dy - radius * angle.cos()) - 0.95
    };
    let cross = stroke(u, v, (21.6, 20.6), (25.4, 24.4), 0.5).min(stroke(u, v, (25.4, 20.6), (21.6, 24.4), 0.5));
    [(dx.hypot(dy) - 1.6, 0.), (wave(6.2), 1.), (wave(11.2), 2.), (cross, 3.)]
        .into_iter()
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .expect("four parts")
}
