//! Small controls, and what keeps them moving.

use gpui::App;
use gpui::Bounds;
use gpui::Div;
use gpui::FocusHandle;
use gpui::FontWeight;
use gpui::HitboxBehavior;
use gpui::MouseButton;
use gpui::MouseDownEvent;
use gpui::MouseMoveEvent;
use gpui::MouseUpEvent;
use gpui::Pixels;
use gpui::Rgba;
use gpui::Role;
use gpui::SharedString;
use gpui::Stateful;
use gpui::Window;
use gpui::canvas;
use gpui::div;
use gpui::fill;
use gpui::point;
use gpui::prelude::*;
use gpui::px;
use gpui::rgb;
use gpui::size;

use crate::Motion;
use crate::Squircle;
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

/// From 0 to 1. `set` hears where it is while it moves, and whether that was the end of it.
pub fn slider(
    id: &'static str, at: f32, steps: f32, track: Option<fn(f32) -> Rgba>, window: &mut Window, cx: &mut App,
    set: impl Fn(f32, bool, &mut Window, &mut App) + Clone + 'static,
) -> Stateful<Div> {
    let theme = Theme::of(window);
    let ring = focus(id, window, cx);
    let held = window.use_keyed_state(SharedString::from(format!("{id} held")), cx, |_, _| false);
    // With only a few places to stop, it glides between them.
    let stuck = *held.read(cx) && steps > 30.;
    let shown = follow(id, at, stuck, Motion::smooth, 0.25, window, cx);
    let big = glide(&format!("{id} knob"), *held.read(cx) as u8 as f32, Motion::bouncy, 0.25, window, cx);
    let (keys, by) = (set.clone(), 1. / steps);
    let focus = ring.clone();
    let line = canvas(|bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal), move |bounds, hitbox, window, _| {
        let (left, wide) = (bounds.left() + px(10.), bounds.size.width - px(20.));
        let place = move |x: Pixels| (((x - left) / wide).clamp(0., 1.) * steps).round() / steps;
        let bar = |from: f32, to: f32, color: Rgba, window: &mut Window| {
            let bounds = Bounds::from_corners(
                point(left + wide * from, bounds.center().y - px(2.)),
                point(left + wide * to, bounds.center().y + px(2.)),
            );
            window.paint_quad(fill(bounds, color).corner_radii(px(if track.is_some() { 0. } else { 2. })));
        };
        match track {
            Some(color) => (0..64).for_each(|i| bar(i as f32 / 64., (i + 1) as f32 / 64., color((i as f32 + 0.5) / 64.), window)),
            None => {
                bar(0., 1., theme.switch_off, window);
                bar(0., shown, theme.accent_fill, window);
            },
        }
        let knob = Bounds::centered_at(point(left + wide * shown, bounds.center().y), size(px(18. + 3. * big), px(18. + 3. * big)));
        let edge = mix(theme.switch_off, theme.text, focused(&focus, window));
        Squircle::new(knob.dilate(px(1.)), knob.size.width / 2. + px(1.)).fill(edge, window);
        Squircle::new(knob, knob.size.width / 2.).fill(track.map_or(rgb(0xFFFFFF), |color| color(shown)), window);
        window.on_mouse_event({
            let (held, set) = (held.clone(), set.clone());
            move |event: &MouseDownEvent, phase, window, cx| {
                if phase.bubble() && event.button == MouseButton::Left && hitbox.is_hovered(window) {
                    held.update(cx, |held, cx| {
                        *held = true;
                        cx.notify();
                    });
                    set(place(event.position.x), false, window, cx);
                }
            }
        });
        window.on_mouse_event({
            let (held, set) = (held.clone(), set.clone());
            move |event: &MouseMoveEvent, phase, window, cx| {
                if phase.capture() && *held.read(cx) && event.dragging() {
                    set(place(event.position.x), false, window, cx);
                }
            }
        });
        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
            if phase.capture() && *held.read(cx) {
                held.update(cx, |held, cx| {
                    *held = false;
                    cx.notify();
                });
                set(place(event.position.x), true, window, cx);
            }
        });
    });
    div()
        .id(id)
        .role(Role::Slider)
        .aria_label(id)
        .aria_numeric_value(at as f64)
        .aria_min_numeric_value(0.)
        .aria_max_numeric_value(1.)
        .track_focus(&ring)
        .h(px(28.))
        .cursor_pointer()
        .child(line.size_full())
        .on_key_down(move |event, window, cx| {
            let to = match event.keystroke.key.as_str() {
                "left" | "down" => at - by,
                "right" | "up" => at + by,
                _ => return,
            };
            keys(to.clamp(0., 1.), true, window, cx);
            cx.stop_propagation();
        })
}
