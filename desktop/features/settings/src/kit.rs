//! What every page is made of.

use gpui::AnyElement;
use gpui::App;
use gpui::Div;
use gpui::FontWeight;
use gpui::Rgba;
use gpui::Role;
use gpui::SharedString;
use gpui::Stateful;
use gpui::Window;
use gpui::canvas;
use gpui::div;
use gpui::prelude::*;
use gpui::px;
use gpui::svg;
use ui::Motion;
use ui::Theme;
use ui::clear;
use ui::focus;
use ui::glide;
use ui::focused;
use ui::mix;
use ui::surface;

/// Rows on a card, with a title above and a remark below.
pub fn section(title: impl Into<SharedString>, rows: Vec<AnyElement>, note: impl Into<SharedString>, theme: Theme) -> Div {
    let (title, note, small) = (title.into(), note.into(), || div().px(px(16.)).text_size(px(13.)).line_height(px(18.)).text_color(theme.muted));
    div()
        .mt(px(22.))
        .when(!title.is_empty(), |it| it.child(small().mb(px(8.)).font_weight(FontWeight::MEDIUM).child(title)))
        .child(card(rows, theme))
        .when(!note.is_empty(), |it| it.child(small().mt(px(8.)).child(note)))
}

fn card(rows: Vec<AnyElement>, theme: Theme) -> Div {
    let fill = theme.card;
    let rows = rows.into_iter().enumerate().map(|(i, row)| {
        div().relative().mx(px(16.)).when(i > 0, |it| it.border_t_1().border_color(theme.divider)).child(row)
    });
    div().relative().child(surface(20., move |_, _| (fill, clear(fill)))).children(rows)
}

/// What it is about on the left, and room for a control on the right.
pub fn row(title: impl Into<SharedString>, note: impl Into<SharedString>, theme: Theme) -> Div {
    let note = note.into();
    let words = div()
        .flex_1()
        .min_w_0()
        .child(div().text_color(theme.text).child(title.into()))
        .when(!note.is_empty(), |it| it.child(div().text_size(px(13.)).line_height(px(18.)).text_color(theme.muted).child(note)));
    div().min_h(px(48.)).py(px(9.)).flex().items_center().gap(px(12.)).child(words)
}

pub fn symbol(path: &'static str, side: f32, color: Rgba) -> gpui::Svg {
    svg().path(path).size(px(side)).flex_none().text_color(color)
}

/// Something that isn't there yet. It does nothing.
pub fn soon(title: &'static str, note: &'static str, theme: Theme) -> Div {
    row(title, note, theme).opacity(0.6).child(div().flex_none().text_size(px(13.)).text_color(theme.muted).child("Soon"))
}

/// The whole row opens something, and `value` says what is in there.
pub fn way(
    title: &'static str, note: impl Into<SharedString>, value: impl Into<SharedString>, theme: Theme, window: &mut Window, cx: &mut App,
) -> Stateful<Div> {
    let ring = focus(title, window, cx);
    let (value, accent, edge) = (value.into(), theme.accent, ring.clone());
    let arrow = div().relative().flex_none().mr(px(-5.)).size(px(26.)).flex().items_center().justify_center();
    let arrow = arrow.child(surface(9., move |_, window| (clear(accent), mix(clear(accent), accent, focused(&edge, window)))));
    row(title, note, theme)
        .id(title)
        .role(Role::Button)
        .aria_label(format!("{title} {value}"))
        .track_focus(&ring)
        .gap(px(7.))
        .cursor_pointer()
        .child(div().flex_none().text_color(theme.muted).child(value))
        .child(arrow.child(symbol(ui::icon::morph::outlined::CHEVRON_RIGHT, 16., theme.muted).relative()))
}

/// The whole row turns it.
pub fn switch(
    title: &'static str, note: &'static str, on: bool, theme: Theme, window: &mut Window, cx: &mut App,
) -> Stateful<Div> {
    let ring = focus(title, window, cx);
    let track = ui::toggle(title, on, Some(ring.clone()), theme, window, cx);
    row(title, note, theme)
        .id(title)
        .role(Role::Switch)
        .aria_label(title)
        .aria_toggled(on.into())
        .track_focus(&ring)
        .cursor_pointer()
        .child(track)
}

/// One of several rows, of which one is picked.
pub fn pick(title: &'static str, note: &'static str, on: bool, theme: Theme, window: &mut Window, cx: &mut App) -> Stateful<Div> {
    let ring = focus(title, window, cx);
    let t = glide(title, on as u8 as f32, Motion::bouncy, 0.3, window, cx).max(0.);
    let (off, fill, text) = (theme.muted, theme.accent_fill, theme.text);
    let mark = {
        let ring = ring.clone();
        canvas(|_, _, _| (), move |bounds, _, window, _| {
            let around = mix(mix(off, fill, t.min(1.)), text, focused(&ring, window));
            window.paint_quad(gpui::fill(bounds, clear(fill)).corner_radii(px(10.)).border_widths(px(1.5 + 5. * t)).border_color(around));
        })
    };
    row(title, note, theme)
        .id(title)
        .role(Role::RadioButton)
        .aria_label(title)
        .aria_selected(on)
        .aria_toggled(on.into())
        .track_focus(&ring)
        .cursor_pointer()
        .child(mark.size(px(20.)).flex_none())
}

pub fn small(id: impl Into<SharedString>, label: &'static str, danger: bool, theme: Theme, window: &mut Window, cx: &mut App) -> Stateful<Div> {
    let color = if danger { theme.danger } else { theme.text };
    button(id.into(), theme.card_high, theme, window, cx).px(px(13.)).text_color(color).child(div().relative().child(label))
}

/// What a chat or person is known by, where developer mode shows it. A click copies it.
pub fn known_as(title: &'static str, id: &[u8], theme: Theme, window: &mut Window, cx: &mut App) -> Option<Stateful<Div>> {
    let id: String = id.iter().take(16).map(|byte| format!("{byte:02x}")).collect();
    session::developer::shows_ids().then(|| {
        let copy = id.clone();
        button(format!("Copy {title}").into(), clear(theme.card_high), theme, window, cx)
            .mt(px(8.)).px(px(8.)).w_full().justify_center().gap(px(6.)).text_size(px(11.)).text_color(theme.muted)
            .child(div().relative().truncate().child(format!("{title} {id}")))
            .child(symbol(ui::icon::actions::outlined::COPY, 13., theme.muted).relative())
            .on_click(move |_, _, cx: &mut App| cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy.clone())))
    })
}

/// Only an icon, quiet until the pointer is on it.
pub fn tool(id: impl Into<SharedString>, path: &'static str, theme: Theme, window: &mut Window, cx: &mut App) -> Stateful<Div> {
    button(id.into(), clear(theme.card_high), theme, window, cx).w(px(30.)).justify_center().child(symbol(path, 18., theme.muted).relative())
}

fn button(id: SharedString, fill: Rgba, theme: Theme, window: &mut Window, cx: &mut App) -> Stateful<Div> {
    let ring = focus(&id, window, cx);
    let (over, accent, edge) = (theme.divider, theme.accent, ring.clone());
    div()
        .id(id.clone())
        .role(Role::Button)
        .aria_label(id)
        .track_focus(&ring)
        .relative()
        .flex_none()
        .h(px(30.))
        .flex()
        .items_center()
        .cursor_pointer()
        .hover(|style| style)
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .child(surface(11., move |hovered, window| {
            (if hovered { over } else { fill }, mix(clear(accent), accent, focused(&edge, window)))
        }))
}
