//! What was changed, and the picture with that.

use std::sync::Arc;

use image::GrayImage;
use image::Rgba;
use image::RgbaImage;
use image::imageops;
use image::imageops::FilterType;

use crate::cut::Stroke;
use crate::words::SIZE;

/// The fewest pixels a side has after cropping.
const LEAST: u32 = 16;

#[derive(Clone, PartialEq, Debug)]
pub struct Text {
    pub words: String,
    pub color: [u8; 3],
    /// Its middle, as parts of the turned picture.
    pub at:    [f32; 2],
    /// Of the letters, as a part of that one's longer side.
    pub tall:  f32,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Edit {
    /// Quarter turns to the left.
    pub turns:   u8,
    pub flip:    bool,
    /// Degrees to the right.
    pub tilt:    f32,
    /// Left, top, right and bottom, as parts of the turned picture.
    pub crop:    [f32; 4],
    /// The background is removed.
    pub cut:     bool,
    pub strokes: Arc<Vec<Stroke>>,
    pub text:    Option<Text>,
    /// Seconds of a moving one.
    pub part:    [f32; 2],
}

impl Edit {
    pub fn new(seconds: f32) -> Self {
        Self { turns: 0, flip: false, tilt: 0., crop: [0., 0., 1., 1.], cut: false, strokes: Arc::default(), text: None, part: [0., seconds] }
    }

    /// A quarter to the left, with what is cropped and written.
    pub fn turn(&mut self) {
        self.turns = (self.turns + 1) % 4;
        let [left, top, right, bottom] = self.crop;
        self.crop = [top, 1. - right, bottom, 1. - left];
        if let Some(text) = &mut self.text {
            text.at = [text.at[1], 1. - text.at[0]];
        }
    }

    pub fn mirror(&mut self) {
        self.flip = !self.flip;
        self.turns = (4 - self.turns) % 4;
        self.tilt = 0. - self.tilt;
        let [left, top, right, bottom] = self.crop;
        self.crop = [1. - right, top, 1. - left, bottom];
        if let Some(text) = &mut self.text {
            text.at[0] = 1. - text.at[0];
        }
    }

    /// As it is saved.
    pub fn apply(&self, view: &View, picture: &RgbaImage, kept: Option<&GrayImage>, words: Option<&RgbaImage>) -> RgbaImage {
        let mut all = view.draw(picture, kept);
        let size = [all.width() as f32, all.height() as f32];
        if let (Some(text), Some(words)) = (&self.text, words) {
            let scale = text.tall * size[0].max(size[1]) / SIZE;
            let [wide, tall] = [words.width(), words.height()].map(|it| ((it as f32 * scale).round() as u32).max(1));
            let words = imageops::resize(words, wide, tall, FilterType::Triangle);
            let at = [(0, wide), (1, tall)].map(|(i, side)| (text.at[i] * size[i] - side as f32 / 2.).round() as i64);
            imageops::overlay(&mut all, &words, at[0], at[1]);
        }
        let side = |from: f32, to: f32, all: u32| {
            let most = all.saturating_sub(LEAST);
            let from = ((from * all as f32).round() as u32).min(most);
            (from, ((to * all as f32).round() as u32).clamp((from + LEAST).min(all), all) - from)
        };
        let [left, top, right, bottom] = self.crop;
        let ((x, wide), (y, tall)) = (side(left, right, all.width()), side(top, bottom, all.height()));
        imageops::crop_imm(&all, x, y, wide, tall).to_image()
    }
}

/// How a turned picture lies over the one it is made from.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct View {
    from: [f32; 2],
    /// In pixels of the one it is made from.
    pub size: [f32; 2],
    flip: bool,
    angle: f32,
    pub zoom: f32,
    /// Nothing is beside it, otherwise what is at its edge.
    open: bool,
}

impl View {
    /// `spin` more degrees to the right, as while it turns. One that is see-through is made smaller
    /// when it is tilted, so that nothing of it is lost. Others fill what they filled before.
    pub fn new(edit: &Edit, (wide, tall): (u32, u32), clear: bool, spin: f32) -> Self {
        let from = [wide as f32, tall as f32];
        let turned = if edit.turns % 2 == 1 { [from[1], from[0]] } else { from };
        let (sin, cos) = spin.to_radians().sin_cos();
        let size = [turned[0] * cos.abs() + turned[1] * sin.abs(), turned[0] * sin.abs() + turned[1] * cos.abs()];
        let (sin, cos) = edit.tilt.to_radians().sin_cos();
        let more = cos + sin.abs() * (from[0] / from[1]).max(from[1] / from[0]);
        let angle = (edit.tilt + spin - 90. * edit.turns as f32).to_radians();
        Self { from, size, flip: edit.flip, angle, zoom: if clear { 1. / more } else { more }, open: clear || spin != 0. }
    }

    /// The place on the first picture that is seen here. Both are parts.
    pub fn back(&self, at: [f32; 2]) -> [f32; 2] {
        let [x, y] = [0, 1].map(|i| (at[i] - 0.5) * self.size[i] / self.zoom);
        let (sin, cos) = self.angle.sin_cos();
        let (x, y) = (x * cos + y * sin, y * cos - x * sin);
        [if self.flip { -x } else { x } / self.from[0] + 0.5, y / self.from[1] + 0.5]
    }

    /// The other way.
    pub fn place(&self, at: [f32; 2]) -> [f32; 2] {
        let [x, y] = [0, 1].map(|i| (at[i] - 0.5) * self.from[i] * self.zoom);
        let x = if self.flip { -x } else { x };
        let (sin, cos) = self.angle.sin_cos();
        [(x * cos - y * sin) / self.size[0] + 0.5, (x * sin + y * cos) / self.size[1] + 0.5]
    }

    /// All of it, before it is cropped.
    pub fn draw(&self, picture: &RgbaImage, kept: Option<&GrayImage>) -> RgbaImage {
        // A tilted one that got smaller keeps its pixels.
        let scale = (1. / self.zoom).max(1.);
        let [wide, tall] = self.size.map(|it| ((it * scale).round() as u32).max(1));
        let (w, h) = (picture.width() as i32, picture.height() as i32);
        let pixel = |x: i32, y: i32| {
            if self.open && (x < 0 || y < 0 || x >= w || y >= h) {
                return [0.; 4];
            }
            let (x, y) = (x.clamp(0, w - 1) as u32, y.clamp(0, h - 1) as u32);
            let it = picture.get_pixel(x, y).0;
            let seen = it[3] as f32 * kept.map_or(1., |kept| kept.get_pixel(x, y).0[0] as f32 / 255.);
            [it[0] as f32 * seen, it[1] as f32 * seen, it[2] as f32 * seen, seen]
        };
        // It is the same step from every pixel to the next.
        let at = |x: f32, y: f32| {
            let it = self.back([(x + 0.5) / wide as f32, (y + 0.5) / tall as f32]);
            [it[0] * w as f32 - 0.5, it[1] * h as f32 - 0.5]
        };
        let (start, right, down) = (at(0., 0.), at(1., 0.), at(0., 1.));
        let step = |to: [f32; 2]| [to[0] - start[0], to[1] - start[1]];
        let (right, down) = (step(right), step(down));
        RgbaImage::from_fn(wide, tall, |x, y| {
            let [fx, fy] = [0, 1].map(|i| start[i] + right[i] * x as f32 + down[i] * y as f32);
            let (x, y) = (fx.floor(), fy.floor());
            let (dx, dy) = (fx - x, fy - y);
            let (x, y) = (x as i32, y as i32);
            let mut sum = [0.; 4];
            for (x, y, part) in [(x, y, (1. - dx) * (1. - dy)), (x + 1, y, dx * (1. - dy)), (x, y + 1, (1. - dx) * dy), (x + 1, y + 1, dx * dy)] {
                if part > 1e-3 {
                    let it = pixel(x, y);
                    (0..4).for_each(|i| sum[i] += it[i] * part);
                }
            }
            let color = |i: usize| (sum[i] / sum[3].max(1e-3)).round().min(255.) as u8;
            Rgba([color(0), color(1), color(2), sum[3].round().min(255.) as u8])
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_go_both_ways() {
        let mut edit = Edit { tilt: 12., ..Edit::new(0.) };
        edit.crop = [0.1, 0.2, 0.5, 0.9];
        for _ in 0..2 {
            edit.turn();
            edit.mirror();
            for clear in [false, true] {
                let view = View::new(&edit, (300, 200), clear, 0.);
                let there = view.back(view.place([0.2, 0.7]));
                assert!((there[0] - 0.2).abs() < 1e-4 && (there[1] - 0.7).abs() < 1e-4);
            }
        }
    }

    #[test]
    fn what_was_cropped_turns_with_it() {
        let mut picture = RgbaImage::from_pixel(60, 40, Rgba([0, 0, 0, 255]));
        (0..20).for_each(|i| picture.put_pixel(i, 20 + i % 20, Rgba([255, 0, 0, 255])));
        let mut edit = Edit { crop: [0., 0.5, 1. / 3., 1.], ..Edit::new(0.) };
        let red = |edit: &Edit| {
            let made = edit.apply(&View::new(edit, (60, 40), false, 0.), &picture, None, None);
            assert_eq!(made.dimensions(), (20, 20));
            made.pixels().filter(|it| it.0 == [255, 0, 0, 255]).count()
        };
        for _ in 0..4 {
            assert_eq!(red(&edit), 20);
            edit.turn();
            assert_eq!(red(&edit), 20);
            edit.mirror();
        }
    }
}
