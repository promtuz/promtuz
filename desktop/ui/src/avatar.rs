//! The picture of a person or a group.

use gpui::App;
use gpui::Bounds;
use gpui::Div;
use gpui::FontWeight;
use gpui::Pixels;
use gpui::Rgba;
use gpui::SharedString;
use gpui::Window;
use gpui::canvas;
use gpui::div;
use gpui::linear_color_stop;
use gpui::linear_gradient;
use gpui::prelude::*;
use gpui::rgb;
use gpui::svg;

use crate::Squircle;
use crate::Theme;
use crate::faces::face;
use crate::icon;
use crate::mix;

/// A picture in the window, for the next screen to take over from there.
#[derive(Clone)]
pub struct Portrait {
    pub name:   SharedString,
    /// What its colour comes from: the person's key, or the group's id.
    pub key:    Vec<u8>,
    pub bounds: Bounds<Pixels>,
}

/// How many times a picture's side is its radius.
pub(crate) const ROUND: f32 = 2.875;

pub fn avatar_radius(side: Pixels) -> Pixels {
    side / ROUND
}

pub fn avatar(name: &str, key: &[u8], side: Pixels) -> Div {
    div().relative().flex_none().size(side).child(Face { name: name.to_string().into(), key: key.to_vec(), side })
}

#[derive(IntoElement)]
struct Face {
    name: SharedString,
    key:  Vec<u8>,
    side: Pixels,
}

impl RenderOnce for Face {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { name, key, side } = self;
        let photo = face(&key, f32::from(side) * window.scale_factor(), window, cx);
        let covered = photo.as_ref().is_some_and(|(_, shown)| *shown >= 1.);
        let letters = (!covered).then(|| {
            filled(side, move |shape, window| fill_avatar(shape, &key, window)).child(avatar_letters(&name, side))
        });
        let photo = photo.map(|(image, shown)| {
            let paint = move |bounds, _, window: &mut Window, _: &mut App| {
                window.paint_image(bounds, bounds, Default::default(), image, 0, false).ok();
            };
            canvas(|_, _, _| (), paint).absolute().top_0().left_0().size_full().opacity(shown)
        });
        div().absolute().top_0().left_0().size_full().children(letters).children(photo)
    }
}

/// The picture of Saved Messages.
pub fn saved_avatar(side: Pixels) -> Div {
    filled(side, |shape, window| shape.fill(Theme::of(window).accent_fill, window))
        .flex()
        .items_center()
        .justify_center()
        .child(svg().path(icon::chat::filled::BOOKMARK).size(side * 0.46).text_color(rgb(0xFFFFFF)))
}

fn filled(side: Pixels, paint: impl Fn(&Squircle, &mut Window) + 'static) -> Div {
    div().relative().flex_none().size(side).child(
        canvas(|_, _, _| (), move |bounds, _, window, _| paint(&Squircle::new(bounds, avatar_radius(side)), window))
            .absolute()
            .size_full(),
    )
}

pub fn initials(name: &str) -> String {
    let words = name.split_whitespace().take(2);
    words.filter_map(|word| word.chars().next()).flat_map(char::to_uppercase).collect()
}

fn avatar_letters(name: &str, side: Pixels) -> Div {
    div()
        .relative()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_color(rgb(0xFFFFFF))
        .font_weight(FontWeight::BOLD)
        .text_size(side / 2.6)
        .line_height(side)
        .child(initials(name))
}

fn fill_avatar(shape: &Squircle, key: &[u8], window: &mut Window) {
    let color = avatar_color(key);
    let light = mix(color, rgb(0xFFFFFF), 0.12);
    let (light, color) = (linear_color_stop(light, 0.), linear_color_stop(color, 1.));
    shape.fill(linear_gradient(135., light, color), window);
}

/// The colour Android gives the same account.
pub fn avatar_color(key: &[u8]) -> Rgba {
    const PALETTE: [u32; 8] =
        [0xB74459, 0x9A5527, 0x387A51, 0x237A80, 0x376FB0, 0x7355AC, 0xA24882, 0x546A83];
    let hash = key
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 15])
        .fold(0i32, |hash, digit| hash.wrapping_mul(31).wrapping_add(b"0123456789abcdef"[digit as usize] as i32));
    rgb(PALETTE[hash.rem_euclid(8) as usize])
}
