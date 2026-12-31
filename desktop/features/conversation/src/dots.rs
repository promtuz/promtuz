//! What is still on its way, drawn in dots. Each one is a part of the file and lights up once that part is here.

use gpui::Bounds;
use gpui::Pixels;
use gpui::Point;
use gpui::Rgba;
use gpui::Window as Frame;
use gpui::fill;
use gpui::px;
use gpui::size;
use ui::noise;

/// Seconds until one that lit up has come to rest.
const RESTS: f32 = 1.4;

pub struct Dots {
    /// Where in the file each one is, from 0 to 1.
    places: Vec<f32>,
    /// Seconds since each one lit up.
    ages:   Vec<Option<f32>>,
}

/// `parts` says how much is here of each stretch of the file, all of them equally long.
fn is_here(parts: &[f32], place: f32) -> bool {
    let at = place * parts.len() as f32;
    parts.get(at as usize).is_some_and(|part| *part > at.fract())
}

impl Dots {
    /// What is here already doesn't light up again.
    pub fn new(count: usize, parts: &[f32]) -> Self {
        let mut order: Vec<_> = (0..count).collect();
        order.sort_by(|a, b| noise(*a, 3).total_cmp(&noise(*b, 3)));
        let mut places = vec![0.; count];
        for (i, dot) in order.into_iter().enumerate() {
            places[dot] = (i as f32 + 0.5) / count as f32;
        }
        let ages = places.iter().map(|place| is_here(parts, *place).then_some(RESTS)).collect();
        Self { places, ages }
    }

    /// `true` while one still lights up.
    pub fn step(&mut self, parts: &[f32], dt: f32) -> bool {
        let mut moving = false;
        for (i, (place, age)) in self.places.iter().zip(&mut self.ages).enumerate() {
            *age = is_here(parts, *place).then(|| (age.unwrap_or(-0.25 * noise(i, 4)) + dt).min(RESTS));
            moving |= age.is_some_and(|age| age < RESTS);
        }
        moving
    }

    pub fn ages(&self) -> Vec<Option<f32>> {
        self.ages.clone()
    }
}

/// How far one has lit up, with a little bounce.
pub fn lit(age: Option<f32>) -> f32 {
    let at = age.unwrap_or(0.).max(0.) * 16.;
    1. - (-at).exp() * (at.cos() + at.sin())
}

pub fn dot(at: Point<Pixels>, radius: f32, color: Rgba, window: &mut Frame) {
    if radius > 0. {
        window.paint_quad(fill(Bounds::centered_at(at, size(px(2. * radius), px(2. * radius))), color).corner_radii(px(radius)));
    }
}

/// Three across and five down, from the top left.
const LETTERS: [(char, u16); 36] = [
    ('A', 0b010_101_111_101_101), ('B', 0b110_101_110_101_110), ('C', 0b011_100_100_100_011), ('D', 0b110_101_101_101_110),
    ('E', 0b111_100_110_100_111), ('F', 0b111_100_110_100_100), ('G', 0b011_100_101_101_011), ('H', 0b101_101_111_101_101),
    ('I', 0b111_010_010_010_111), ('J', 0b001_001_001_101_010), ('K', 0b101_101_110_101_101), ('L', 0b100_100_100_100_111),
    ('M', 0b101_111_111_101_101), ('N', 0b110_101_101_101_101), ('O', 0b111_101_101_101_111), ('P', 0b111_101_111_100_100),
    ('Q', 0b111_101_101_111_001), ('R', 0b110_101_110_101_101), ('S', 0b011_100_010_001_110), ('T', 0b111_010_010_010_010),
    ('U', 0b101_101_101_101_111), ('V', 0b101_101_101_101_010), ('W', 0b101_101_111_111_101), ('X', 0b101_101_010_101_101),
    ('Y', 0b101_101_010_010_010), ('Z', 0b111_001_010_100_111), ('0', 0b111_101_101_101_111), ('1', 0b010_110_010_010_111),
    ('2', 0b111_001_111_100_111), ('3', 0b111_001_111_001_111), ('4', 0b101_101_111_001_001), ('5', 0b111_100_111_001_111),
    ('6', 0b111_100_111_101_111), ('7', 0b111_001_001_010_010), ('8', 0b111_101_111_101_111), ('9', 0b111_101_111_001_111),
];

/// What a file's name says it is, in dots, and how many those are across. Nothing where it says nothing.
pub fn kind(name: &str) -> (Vec<(usize, usize)>, usize) {
    let end = name.rsplit_once('.').map_or("", |(_, end)| end).to_uppercase();
    let letters: Option<Vec<_>> = end.chars().map(|it| LETTERS.iter().find(|(letter, _)| *letter == it)).collect();
    let letters = letters.filter(|it| it.len() <= 4).unwrap_or_default();
    let of = |(i, (_, bits)): (usize, &(char, u16))| {
        let bits = *bits;
        (0..15).filter(move |at| bits >> (14 - at) & 1 == 1).map(move |at| (i * 4 + at % 3, at / 3))
    };
    let across = (letters.len() * 4).saturating_sub(1);
    (letters.into_iter().enumerate().flat_map(of).collect(), across)
}

/// A page with a corner folded over.
pub fn sheet(across: usize, down: usize) -> impl Iterator<Item = (usize, usize)> {
    (0..down).flat_map(move |y| (0..across).map(move |x| (x, y))).filter(move |(x, y)| x - (*x).min(*y) < across - across / 3)
}

pub fn is_fold((x, y): (usize, usize), across: usize) -> bool {
    let from = across - across / 3 - 1;
    y <= x && x - y == from || x == from && y <= across / 3 || y == across / 3 && x >= from
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dot_is_lit_when_its_own_part_is_here() {
        let on = |dots: &Dots| dots.ages.iter().flatten().count();
        for count in [6, 28, 150, 1000] {
            assert_eq!(on(&Dots::new(count, &[])), 0);
            assert_eq!(on(&Dots::new(count, &[1.; 96])), count);
            let half: Vec<_> = (0..96).map(|i| (i < 48) as u8 as f32).collect();
            assert!(on(&Dots::new(count, &half)).abs_diff(count / 2) <= count / 20 + 1);
        }
        let mut dots = Dots::new(10, &[0.5]);
        assert_eq!(on(&dots), 5);
        assert!(!dots.step(&[0.5], 0.1), "what was here rests");
        assert!(dots.step(&[1.], 0.1));
        assert!(!dots.step(&[1.], f32::INFINITY));
    }

    #[test]
    fn a_name_is_read_for_its_kind() {
        assert_eq!(kind("a.ZIP").1, 11);
        assert_eq!(kind("a.docx").1, 15);
        for name in ["", "notes", "a.", "a.торрент", "a.numbers"] {
            assert!(kind(name).0.is_empty(), "{name}");
        }
    }
}
