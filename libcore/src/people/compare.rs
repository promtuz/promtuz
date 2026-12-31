//! What two people hold side by side to know they have each other's real key: digits, and a picture in dots.

use blake3::Hasher;

/// Cells each way. The picture fills a circle in them.
const SIDE: i32 = 19;
/// Makes each guess at a key that looks alike cost more.
const ROUNDS: usize = 1 << 16;

#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct KeyDot {
    /// From the middle.
    pub x:   i8,
    pub y:   i8,
    /// How large it is, 0 the smallest.
    pub ink: u8,
    /// In the second colour.
    pub lit: bool,
}

#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct KeyPicture {
    /// Eight groups of five.
    pub digits: Vec<String>,
    pub dots:   Vec<KeyDot>,
}

/// The same for both, whoever asks. Other versions and systems must get the same too, so this never
/// changes, and only does sums that every processor rounds alike.
pub fn picture(a: &[u8; 32], b: &[u8; 32]) -> KeyPicture {
    let mut hasher = Hasher::new_derive_key("promtuz 2027-01-01 compare two people's keys");
    hasher.update(a.min(b)).update(a.max(b));
    let mut hash = hasher.finalize();
    for _ in 0..ROUNDS {
        hash = blake3::hash(hash.as_bytes());
    }
    let mut stream = Hasher::new().update(hash.as_bytes()).finalize_xof();
    let mut next = || {
        let mut bytes = [0; 8];
        stream.fill(&mut bytes);
        u64::from_le_bytes(bytes)
    };
    let digits = (0..8).map(|_| format!("{:05}", next() % 100_000)).collect();
    let mut part = || (next() >> 32) as f64 / 4_294_967_296.;
    // x, y, width and strength.
    let shapes: Vec<[f64; 4]> = (0..9)
        .map(|i| {
            let (x, y) = (part() * 7.5, i as f64 * 2. - 8. + (part() - 0.5) * 2.);
            [x, y, 0.8 + part() * 1.3, if part() < 0.72 { 1. } else { -0.9 }]
        })
        .collect();
    let tones: Vec<[f64; 4]> = (0..3)
        .map(|i| [part() * 7., i as f64 * 6. - 6. + (part() - 0.5) * 4., 1.3 + part() * 1.2, 1.])
        .collect();
    let half = SIDE / 2;
    let cells: Vec<(i32, i32)> =
        (-half..=half).flat_map(|y| (-half..=half).map(move |x| (x, y))).filter(|(x, y)| x * x + y * y <= 88).collect();
    // Both halves are alike.
    let sum = |shapes: &[[f64; 4]], x: i32, y: i32| {
        shapes.iter().fold(0., |sum, [sx, sy, wide, strength]| {
            let (dx, dy) = (x.abs() as f64 - sx, y as f64 - sy);
            let near = (1. - (dx * dx + dy * dy) / (8. * wide * wide)).max(0.);
            sum + strength * (near * near) * (near * near)
        })
    };
    let height: Vec<f64> = cells.iter().map(|&(x, y)| sum(&shapes, x, y)).collect();
    let mut sorted = height.clone();
    sorted.sort_by(|a, b| b.total_cmp(a));
    let (low, high) = (sorted[cells.len() / 2], sorted[cells.len() / 8]);
    let dots = cells.iter().zip(height).map(|(&(x, y), height)| {
        let ink = ((height - low) / (high - low)).clamp(0., 1.);
        KeyDot { x: x as i8, y: y as i8, ink: (ink.sqrt() * 255.) as u8, lit: ink > 0.02 && sum(&tones, x, y) > 0.5 }
    });
    KeyPicture { digits, dots: dots.collect() }
}

#[cfg(test)]
mod tests {
    use super::picture;

    #[test]
    fn both_see_the_same_and_it_never_changes() {
        let (a, b) = ([7; 32], [9; 32]);
        let it = picture(&a, &b);
        assert_eq!(it, picture(&b, &a));
        assert_ne!(it.digits, picture(&a, &[8; 32]).digits);
        let dots: Vec<u8> = it.dots.iter().flat_map(|dot| [dot.x as u8, dot.y as u8, dot.ink, dot.lit as u8]).collect();
        assert_eq!(it.digits.join(" "), "71743 05409 70817 58005 10294 63175 72334 80130");
        assert_eq!(blake3::hash(&dots).to_hex().as_str(), "6a6974b20dd2f0e5e93b83d28fd74c3935bdf0e184fd318662fbcb6497218eda");
    }
}
