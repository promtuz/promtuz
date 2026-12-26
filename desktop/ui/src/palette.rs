//! The app's coloured roles, made from any one colour.

use gpui::Rgba;

use crate::Theme;

/// Lightness, chroma and hue in OKLab, the hue in degrees.
#[derive(Clone, Copy)]
struct Lch(f32, f32, f32);

/// What a role stands on, the contrast it needs there, whether it is lighter than that, and its
/// share of the drift and of the colour's strength.
struct Role(f32, f32, bool, f32, f32);

/// Accent, fill and own bubble. Measured from the blue ones.
const LIGHT: [Role; 3] = [Role(1., 4.61, false, 0.32, 1.), Role(1., 3.82, false, 0.29, 0.98), Role(1., 1.18, false, 0.74, 1.)];
const DARK: [Role; 3] = [Role(0.0056, 9.8, true, 0.76, 1.), Role(1., 3.21, false, 0.27, 0.95), Role(1., 12.36, false, 0.53, 0.81)];

fn curve(c: f32) -> f32 {
    if c <= 0.0031308 { 12.92 * c } else { 1.055 * c.powf(1. / 2.4) - 0.055 }
}

fn linear(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn light(color: Rgba) -> f32 {
    0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
}

fn contrast(a: f32, b: f32) -> f32 {
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

impl Lch {
    fn of(color: Rgba) -> Self {
        let [r, g, b] = [color.r, color.g, color.b].map(linear);
        let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
        let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
        let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
        let a = 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s;
        let b = 0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s;
        Self(0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s, a.hypot(b), b.atan2(a).to_degrees().rem_euclid(360.))
    }

    fn linear(self) -> [f32; 3] {
        let (sin, cos) = self.2.to_radians().sin_cos();
        let (a, b) = (self.1 * cos, self.1 * sin);
        let l = (self.0 + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
        let m = (self.0 - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
        let s = (self.0 - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
        [
            4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s,
            -1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s,
            -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s,
        ]
    }

    /// The strongest a screen can show at this lightness and hue.
    fn strongest(l: f32, h: f32) -> f32 {
        let fits = |c| Self(l, c, h).linear().iter().all(|it| (-1e-4..=1.0001).contains(it));
        let (mut low, mut high) = (0., 0.4);
        for _ in 0..20 {
            let c = (low + high) / 2.;
            if fits(c) { low = c } else { high = c }
        }
        low
    }

    /// `part` of the strongest. Behind words, yellow and green would glare long before that.
    fn color(l: f32, part: f32, h: f32) -> Rgba {
        let most = if l > 0.88 { 0.075 } else { 0.4 };
        let [r, g, b] = Self(l, (part * Self::strongest(l, h)).min(most), h).linear().map(|it| curve(it.clamp(0., 1.)));
        Rgba { r, g, b, a: 1. }
    }
}

/// Lighter tones lean to the nearest hue that is bright by nature, yellow or cyan.
fn drift(hue: f32) -> f32 {
    for (far, near) in [(340f32, 465f32), (150., 105.), (150., 200.), (340., 200.)] {
        for h in [hue, hue + 360.] {
            if (far.min(near)..=far.max(near)).contains(&h) {
                return (std::f32::consts::PI * (near - h) / (near - far)).sin() * 0.3105 * (near - far);
            }
        }
    }
    0.
}

/// The lightness at which it stands out from `on` as much as it should.
fn solve(on: f32, wanted: f32, lighter: bool, hue: f32, part: f32) -> Rgba {
    let (mut low, mut high) = (0., 1.);
    for _ in 0..20 {
        let l = (low + high) / 2.;
        if (contrast(light(Lch::color(l, part, hue)), on) < wanted) == lighter { low = l } else { high = l }
    }
    Lch::color(low, part, hue)
}

/// The most vivid colour of a hue, from 0 to 1 around the wheel.
pub fn hue(at: f32) -> Rgba {
    Lch::color(0.62, 0.95, at * 360.)
}

/// Where on the wheel a colour is.
pub fn hue_of(color: Rgba) -> f32 {
    Lch::of(color).2 / 360.
}

impl Theme {
    pub(crate) fn colored(&self, color: Rgba) -> Self {
        let Lch(l, c, h) = Lch::of(color);
        let (dark, drift) = (self.text.r > 0.5, drift(h));
        let part = (c / Lch::strongest(l, h).max(1e-6)).min(1.);
        let [accent, accent_fill, bubble_out] = if dark { DARK } else { LIGHT }
            .map(|Role(on, wanted, lighter, along, strength)| solve(on, wanted, lighter, h + drift * along, part * strength));
        let on_bubble_out = solve(light(bubble_out), 11.1, dark, h + drift * 0.6, part * 0.9);
        Self { accent, accent_fill, bubble_out, on_bubble_out, ..*self }
    }
}

#[cfg(test)]
mod tests {
    use gpui::rgb;

    use super::*;

    #[test]
    fn any_color_stays_readable_and_the_blue_gives_the_blue_roles() {
        let near = |a: Rgba, b: Rgba| (a.r - b.r).abs().max((a.g - b.g).abs()).max((a.b - b.b).abs());
        for theme in Theme::both() {
            let blue = theme.colored(rgb(0x0F66FF));
            for (made, drawn) in [(blue.accent, theme.accent), (blue.accent_fill, theme.accent_fill), (blue.bubble_out, theme.bubble_out)] {
                assert!(near(made, drawn) < 0.09, "{made:?} {drawn:?}");
            }
            for at in 0..36 {
                let it = theme.colored(hue(at as f32 / 36.));
                assert!(contrast(light(it.accent), light(theme.card)) > 4., "{at}");
                assert!(contrast(light(it.accent_fill), 1.) > 3., "{at}");
                assert!(contrast(light(it.bubble_out), light(it.on_bubble_out)) > 9., "{at}");
            }
        }
    }

    #[test]
    fn the_hue_slider_stays_where_it_is_put() {
        for i in 0..=120 {
            let at = (i as f32 / 120.).clamp(0.005, 0.995);
            let kept = rgb(u32::from(hue(at)) >> 8);
            assert!((hue_of(kept) - at).abs() < 0.01, "{at} {}", hue_of(kept));
        }
    }
}
