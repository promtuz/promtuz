//! Small controls, and what keeps them moving.

use gpui::App;
use gpui::Div;
use gpui::FocusHandle;
use gpui::FontWeight;
use gpui::Role;
use gpui::SharedString;
use gpui::Window;
use gpui::div;
use gpui::prelude::*;
use gpui::px;

use crate::Motion;
use crate::Theme;
use crate::clear;
use crate::focused;
use crate::frame_time;
use crate::mix;
use crate::surface;

/// The keyboard focus of the control with this name, for as long as it is drawn.
pub fn focus(id: &str, window: &mut Window, cx: &mut App) -> FocusHandle {
    let id = SharedString::from(format!("{id} focus"));
    window.use_keyed_state(id, cx, |_, cx| cx.focus_handle().tab_stop(true)).read(cx).clone()
}

/// Moves the keyboard on without leaving `around`.
pub fn next_within(around: &FocusHandle, back: bool, window: &mut Window, cx: &mut App) {
    for _ in 0..200 {
        if back { window.focus_prev(cx) } else { window.focus_next(cx) }
        if around.contains_focused(window, cx) {
            return;
        }
    }
}

struct Glide {
    motion: Motion,
    drawn:  Option<std::time::Instant>,
}

/// `to`, on its way there. It starts out where it first is.
pub fn glide(id: &str, to: f32, motion: fn(f32, f32) -> Motion, seconds: f32, window: &mut Window, cx: &mut App) -> f32 {
    follow(id, to, false, motion, seconds, window, cx)
}

/// `stuck` to `to`, as to the pointer, it is there at once.
pub fn follow(id: &str, to: f32, stuck: bool, motion: fn(f32, f32) -> Motion, seconds: f32, window: &mut Window, cx: &mut App) -> f32 {
    let id = SharedString::from(format!("{id} glide"));
    let glide = window.use_keyed_state(id, cx, |_, _| Glide { motion: motion(to, seconds), drawn: None });
    if stuck {
        glide.update(cx, |glide, _| glide.motion.jump(to));
    }
    let (at, moving) = glide.update(cx, |glide, cx| {
        let moving = glide.motion.step(to, frame_time(glide.drawn, cx));
        glide.drawn = moving.then(|| cx.background_executor().now());
        (glide.motion.get(), moving)
    });
    if moving {
        window.request_animation_frame();
    }
    at
}

/// A few short choices side by side. `set` is told which was clicked.
pub fn segments(
    id: &'static str, choices: &[&'static str], at: usize, wide: f32, window: &mut Window, cx: &mut App,
    set: impl Fn(usize, &mut Window, &mut App) + Clone + 'static,
) -> Div {
    let theme = Theme::of(window);
    let place = glide(id, at as f32, Motion::snappy, 0.35, window, cx);
    let back = if theme.card == theme.page { theme.grouped_page } else { theme.page };
    // White on grey in the light, lighter on darker in the dark.
    let pill = if theme.text.r > 0.5 { theme.switch_off } else { theme.card };
    let pill = div()
        .absolute()
        .top(px(2.))
        .left(px(2. + place * wide))
        .w(px(wide))
        .h(px(28.))
        .child(surface(10., move |_, _| (pill, clear(pill))));
    let choices = choices.iter().enumerate().map(|(i, &label)| {
        let name = format!("{id}: {label}");
        let (ring, set, accent) = (focus(&name, window, cx), set.clone(), theme.accent);
        let edge = ring.clone();
        let near = (1. - (place - i as f32).abs()).clamp(0., 1.);
        div()
            .id(SharedString::from(name.clone()))
            .role(Role::RadioButton)
            .aria_label(name)
            .aria_selected(i == at)
            .aria_toggled((i == at).into())
            .track_focus(&ring)
            .relative()
            .w(px(wide))
            .h(px(28.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(mix(theme.muted, theme.text, near))
            .child(surface(10., move |_, window| (clear(accent), mix(clear(accent), accent, focused(&edge, window)))))
            .child(div().relative().child(label))
            .on_click(move |_, window, cx| set(i, window, cx))
    });
    let choices: Vec<_> = choices.collect();
    div().relative().flex_none().w(px(4. + wide * choices.len() as f32)).p(px(2.)).flex().child(surface(12., move |_, _| (back, clear(back)))).child(pill).children(choices)
}

/// The switch at the end of a row that turns with it.
pub fn toggle(id: &str, on: bool, ring: Option<FocusHandle>, theme: Theme, window: &mut Window, cx: &mut App) -> Div {
    let t = glide(id, on as u8 as f32, Motion::snappy, 0.3, window, cx);
    let (fill, knob, accent) = (mix(theme.switch_off, theme.accent_fill, t), mix(theme.thumb_off, gpui::rgb(0xFFFFFF), t), theme.text);
    let side = 14. + 4. * t.clamp(0., 1.);
    let track = surface(12., move |_, window| {
        let near = ring.as_ref().map_or(0., |ring| focused(ring, window));
        (fill, mix(clear(accent), accent, near))
    });
    let knob = div()
        .absolute()
        .left(px(12. + 16. * t - side / 2.))
        .top(px(12. - side / 2.))
        .size(px(side))
        .child(surface(side / 2., move |_, _| (knob, clear(knob))));
    div().relative().flex_none().w(px(40.)).h(px(24.)).child(track).child(knob)
}
