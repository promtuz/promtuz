use gpui::Div;
use gpui::FocusHandle;
use gpui::FontWeight;
use gpui::Role;
use gpui::SharedString;
use gpui::Stateful;
use gpui::div;
use gpui::prelude::*;
use gpui::px;
use gpui::rgb;

use crate::Theme;
use crate::clear;
use crate::focused;
use crate::mix;
use crate::surface;

/// A wide button. The `main` one of a page is blue.
pub fn button(label: impl Into<SharedString>, main: bool, focus: &FocusHandle, theme: &'static Theme) -> Stateful<Div> {
    let (label, ring) = (label.into(), focus.clone());
    let (fill, over, words) = match main {
        true => (theme.accent_fill, mix(theme.accent_fill, rgb(0xFFFFFF), 0.12), rgb(0xFFFFFF)),
        false => (theme.card_high, theme.divider, theme.text),
    };
    div()
        .id(label.clone())
        .role(Role::Button)
        .aria_label(label.clone())
        .track_focus(focus)
        .relative()
        .h(px(44.))
        .px(px(18.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|style| style)
        .font_weight(FontWeight::MEDIUM)
        .text_color(words)
        .child(surface(16., move |hovered, window| {
            (if hovered { over } else { fill }, mix(clear(theme.text), theme.text, focused(&ring, window)))
        }))
        .child(div().relative().child(label))
}
