//! Where a list is, along its right edge.

use std::time::Duration;
use std::time::Instant;

use gpui::App;
use gpui::Bounds;
use gpui::DispatchPhase;
use gpui::HitboxBehavior;
use gpui::IntoElement;
use gpui::MouseButton;
use gpui::MouseDownEvent;
use gpui::MouseMoveEvent;
use gpui::MouseUpEvent;
use gpui::Pixels;
use gpui::Rgba;
use gpui::ScrollHandle;
use gpui::Window;
use gpui::canvas;
use gpui::fill;
use gpui::point;
use gpui::prelude::*;
use gpui::px;
use gpui::size;

use crate::Theme;

const TRACK: f32 = 12.;
const SHORTEST: f32 = 28.;
/// How long it stays after the last move, and how long it takes to go.
const STAYS: Duration = Duration::from_millis(900);
const GOES: Duration = Duration::from_millis(250);

#[derive(Default)]
struct Bar {
    at:      Pixels,
    moved:   Option<Instant>,
    /// How far below its top the thumb is held.
    grabbed: Option<Pixels>,
}

/// Goes after the list, in the same parent.
pub fn scrollbar(id: &'static str, scroll: &ScrollHandle, window: &mut Window, cx: &mut App) -> impl IntoElement + use<> {
    let bar = window.use_keyed_state(id, cx, |_, _| Bar { at: scroll.offset().y, ..Bar::default() });
    let (scroll, ink) = (scroll.clone(), Theme::of(window).text);
    let place = move |bounds: Bounds<Pixels>, scroll: &ScrollHandle| {
        let (most, view) = (scroll.max_offset().y, bounds.size.height);
        let tall = (view * (view / (view + most))).max(px(SHORTEST));
        let top = (view - tall) * (-scroll.offset().y / most).clamp(0., 1.);
        (most > px(1.) && view > tall).then(|| Bounds::new(bounds.origin + point(px(0.), top), size(bounds.size.width, tall)))
    };
    let prepaint = {
        let (scroll, bar) = (scroll.clone(), bar.clone());
        move |bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App| {
            let bar = bar.read(cx);
            let shows = !cx.should_auto_hide_scrollbars() || bar.moved.is_some() || bar.at != scroll.offset().y;
            place(bounds, &scroll).filter(|_| shows).map(|thumb| (thumb, window.insert_hitbox(thumb, HitboxBehavior::BlockMouseExceptScroll)))
        }
    };
    let paint = move |track: Bounds<Pixels>, thumb: Option<(Bounds<Pixels>, gpui::Hitbox)>, window: &mut Window, cx: &mut App| {
        let Some((thumb, hitbox)) = thumb else { return };
        let (now, at, over) = (cx.background_executor().now(), scroll.offset().y, hitbox.is_hovered(window));
        let (shown, held, went) = bar.update(cx, |bar, cx| {
            let went = bar.at != at;
            if went || bar.grabbed.is_some() || over && bar.moved.is_some() {
                (bar.at, bar.moved) = (at, Some(now));
            }
            let since = bar.moved.map_or(STAYS + GOES, |moved| now - moved);
            let left = 1. - since.saturating_sub(STAYS).as_secs_f32() / GOES.as_secs_f32();
            if left <= 0. {
                bar.moved = None;
            }
            (if cx.should_auto_hide_scrollbars() { left.max(0.) } else { 1. }, bar.grabbed.is_some(), went)
        });
        // Whoever shows where the list is hears of it a frame late.
        if went || shown > 0. && !over && !held && cx.should_auto_hide_scrollbars() {
            window.request_animation_frame();
        }
        if shown == 0. {
            return;
        }
        let wide = px(if over || held { 7. } else { 5. });
        let shape = Bounds::new(point(thumb.right() - wide - px(2.5), thumb.top() + px(2.)), size(wide, thumb.size.height - px(4.)));
        let ink = Rgba { a: shown * if over || held { 0.45 } else { 0.28 }, ..ink };
        window.paint_quad(fill(shape, ink).corner_radii(wide / 2.));

        window.on_mouse_event({
            let (bar, hitbox) = (bar.clone(), hitbox.clone());
            move |_: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble && hitbox.is_hovered(window) != over {
                    bar.update(cx, |bar, cx| {
                        // It rested under the pointer without being drawn.
                        bar.moved = bar.moved.map(|_| cx.background_executor().now());
                        cx.notify();
                    });
                }
            }
        });
        window.on_mouse_event({
            let bar = bar.clone();
            move |event: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble && event.button == MouseButton::Left && hitbox.is_hovered(window) {
                    window.prevent_default();
                    cx.stop_propagation();
                    bar.update(cx, |bar, cx| {
                        bar.grabbed = Some(event.position.y - thumb.top());
                        cx.notify();
                    });
                }
            }
        });
        if !held {
            return;
        }
        window.on_mouse_event({
            let bar = bar.clone();
            move |event: &MouseMoveEvent, phase, _, cx| {
                let Some(held) = bar.read(cx).grabbed.filter(|_| phase == DispatchPhase::Capture) else { return };
                cx.stop_propagation();
                if !event.dragging() {
                    return bar.update(cx, |bar, cx| {
                        bar.grabbed = None;
                        cx.notify();
                    });
                }
                let part = (event.position.y - held - track.top()) / (track.size.height - thumb.size.height);
                scroll.set_offset(point(scroll.offset().x, -scroll.max_offset().y * part.clamp(0., 1.)));
                bar.update(cx, |_, cx| cx.notify());
            }
        });
        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture {
                bar.update(cx, |bar, cx| {
                    bar.grabbed = None;
                    cx.notify();
                });
            }
        });
    };
    canvas(prepaint, paint).absolute().top_0().bottom_0().right_0().w(px(TRACK))
}
