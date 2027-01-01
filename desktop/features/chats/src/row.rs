//! One chat in the list.

use std::time::Duration;

use gpui::AnyElement;
use gpui::AppContext as _;
use gpui::Context;
use gpui::Div;
use gpui::ElementId;
use gpui::FontWeight;
use gpui::MouseButton;
use gpui::MouseDownEvent;
use gpui::PathBuilder;
use gpui::Rgba;
use gpui::Role;
use gpui::StyledText;
use gpui::canvas;
use gpui::div;
use gpui::point;
use gpui::prelude::*;
use gpui::px;
use gpui::rgb;
use gpui::svg;
use session::when;
use ui::Cue;
use ui::Theme;
use ui::Tooltip;
use ui::avatar;
use ui::clear;
use ui::clip;
use ui::icon;
use ui::mix;
use ui::play;
use ui::saved_avatar;
use ui::surface;

use crate::ChatsScreen;
use crate::Frame;
use crate::PICTURE;
use crate::chat::Sent;
use crate::chat::Tone;
use crate::list::Live;
use crate::INSET;
use crate::list::ROW;
use crate::list::Row;

/// Rows arrive one after another.
pub fn delay(place: usize) -> f32 {
    place.min(12) as f32 * 0.045
}

impl ChatsScreen {
    pub(crate) fn row(&self, row: Row, frame: &Frame, cx: &mut Context<Self>) -> AnyElement {
        let (theme, chat) = (frame.theme, row.chat);
        let typing = self.typing_line(chat);
        let draft = self.draft_line(chat).filter(|_| typing.is_none());
        let (line, tone) = match (&typing, &draft) {
            (Some(typing), _) => (format!("{typing}…").into(), Tone::Accent),
            (_, Some(draft)) => (format!("Draft: {draft}").into(), Tone::Quiet),
            _ => (chat.line.clone(), chat.tone),
        };
        let said = StyledText::new(line.clone()).with_highlights(draft.as_ref().map(|_| (0..6, theme.danger.into())));
        let time = if chat.locked { String::new() } else { when(chat.at) };
        let live = |of: fn(&Live) -> f32, rest: f32| row.live.map_or(rest, of);
        let fresh = live(|live| live.line.get(), 1.).clamp(0., 1.);
        let badge = live(|live| live.badge.get(), (chat.unread > 0) as u8 as f32).max(0.);
        let count = if chat.unread > 0 { chat.unread } else { row.live.map_or(0, |live| live.count) };
        let alert = chat.unread > 0 && !chat.muted;

        let selected = self.list.selected.as_ref() == Some(&chat.id);
        let (card, over, rises, menu) =
            (theme.card, theme.card_high, row.rises(), self.menu_of.as_ref() == Some(&chat.id));
        let back = surface(18., move |hovered, _| {
            let fill = match () {
                _ if selected && rises => over,
                _ if selected => clear(over),
                _ if hovered || menu => mix(card, over, 0.55),
                _ if rises => card,
                _ => clear(card),
            };
            (fill, clear(card))
        });

        let come = frame.part(delay(row.place), 0.6);
        let flying = come < 1. && self.is_flying(&chat.key);
        let side = px(PICTURE);
        let picture = if chat.locked {
            div().size(side).flex().items_center().justify_center()
                .child(play(clip::CHAT_LOCK, Cue::Since(self.private.locked(&chat.id)), 22., theme.muted))
        } else if chat.saved { saved_avatar(side) } else { avatar(&chat.name, &chat.key, side) };
        let picture = div()
            .absolute()
            .left(px(INSET))
            .top(px(10.))
            .opacity(if flying { 0. } else { come })
            .child(picture);

        let small = |path| svg().path(path).size(px(14.)).flex_none().text_color(theme.muted);
        let color = |tone| match tone {
            Tone::Quiet => theme.muted,
            Tone::Accent => theme.accent,
            Tone::Danger => theme.danger,
        };
        let name = div().flex_1().min_w_0().truncate().text_size(px(15.)).line_height(px(21.));
        let first = div()
            .h(px(21.))
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                name.font_weight(if chat.unread > 0 { FontWeight::BOLD } else { FontWeight::MEDIUM })
                    .child(chat.name.clone()),
            )
            .children(chat.muted.then(|| small(icon::media::filled::VOLUME_OFF)))
            .children(chat.sent.filter(|_| typing.is_none() && draft.is_none()).map(|sent| ticks(sent, theme)))
            .child(
                div()
                    .flex_none()
                    .text_size(px(12.))
                    .text_color(if alert { theme.accent } else { theme.muted })
                    .child(time.clone()),
            );
        let second = div()
            .h(px(21.))
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .relative()
                    .top(px((1. - fresh) * 6.))
                    .opacity(fresh)
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(color(tone))
                    .child(said),
            )
            .children(chat.pinned.then(|| small(icon::chat::filled::PIN)))
            .children((badge > 0.).then(|| self::badge(count, chat.muted, badge, theme)));
        let start = 0.4 + delay(row.place);
        let shown = frame.part(start + 0.05, 0.25) * (1. - frame.shut * 1.6).max(0.);
        let text = div()
            .absolute()
            .left(px(72. + (1. - frame.part(start, 0.35)) * 10.))
            .right(px(18.))
            .top(px(11.))
            .opacity(shown)
            .child(first)
            .child(second);

        let corner = (frame.shut * 2. - 1.).clamp(0., 1.);
        let corner_shown = corner * badge.min(1.);
        let corner = (corner > 0. && badge > 0.).then(|| {
            div()
                .absolute()
                .right(px(frame.side - 1. - INSET - PICTURE - 8.))
                .top(px(36.))
                .p(px(2.))
                .opacity(corner)
                .child(surface(10., move |_, _| (card, clear(card))))
                .child(self::badge(count, chat.muted, badge, theme))
        });

        let ring = if selected { over } else { card };
        // The strip's unread badge takes its place.
        let here = live(|live| live.here.get(), chat.here as u8 as f32).max(0.) * come;
        let here = here * (1. - corner_shown);
        let dot = (here > 0. && !flying).then(|| {
            let (side, success) = (14. * here, theme.success);
            div()
                .absolute()
                .left(px(INSET + PICTURE - 5. - side / 2.))
                .top(px(49. - side / 2.))
                .size(px(side))
                .p(px(2.5 * here))
                .child(surface(side / 2., move |_, _| (ring, clear(ring))))
                .child(div().relative().size_full().child(surface(4.5 * here, move |_, _| (success, clear(success)))))
        });

        // Its random half. The other one is mostly the time it was made.
        let random = chat.id.iter().rev().take(8).fold(0, |id, byte| id << 8 | *byte as u64);
        let unread = if chat.unread > 0 { format!(", {} unread", chat.unread) } else { String::new() };
        let (open, menu, tip) = (chat.id.clone(), chat.id.clone(), chat.name.clone());
        div()
            .id(ElementId::NamedInteger("chat".into(), random))
            .role(Role::ListBoxOption)
            .aria_label(format!("{}{}, {line}, {time}{unread}", chat.name, if chat.here { ", online" } else { "" }))
            .aria_selected(selected)
            .when(selected && frame.reads, |row| row.aria_active_descendant())
            .absolute()
            .top(px(row.y))
            .left_0()
            .w_full()
            .h(px(ROW))
            .opacity(live(|live| live.shown.get(), 1.).clamp(0., 1.))
            .child(div().absolute().left(px(8.)).right(px(8.)).h_full().child(back))
            .child(picture)
            .when(shown > 0., |row| row.child(text))
            .children(dot)
            .children(corner)
            // Repaints when the pointer comes and goes.
            .hover(|style| style)
            .on_click(cx.listener(move |this, _, window, cx| {
                // Not one that is fading out.
                if this.list.place(&open).is_some() {
                    // The row it passes over would take it too.
                    cx.stop_propagation();
                    this.select(open.clone(), window, cx);
                    this.end_search(window, cx);
                    this.write(window, cx);
                }
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                // The list would take the keyboard back from the menu.
                window.prevent_default();
                if this.list.place(&menu).is_some() {
                    cx.stop_propagation();
                    this.open_menu(menu.clone(), event.position, false, window, cx);
                }
            }))
            .when(frame.shut > 0.5, |row| {
                row.tooltip_show_delay(Duration::from_millis(300)).tooltip(move |_, cx| cx.new(|_| Tooltip(tip.clone())).into())
            })
            .into_any_element()
    }
}

pub(crate) fn badge(count: u32, muted: bool, size: f32, theme: Theme) -> Div {
    let (fill, text) = if muted { (theme.switch_off, theme.text) } else { (theme.accent_fill, rgb(0xFFFFFF)) };
    let label = if count > 99 { "99+".into() } else { count.to_string() };
    div()
        .relative()
        .flex_none()
        .min_w(px(20. * size))
        .h(px(20. * size))
        .px(px(6. * size))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12. * size))
        .line_height(px(20. * size))
        .font_weight(FontWeight::MEDIUM)
        .text_color(text)
        .child(surface(8. * size, move |_, _| (fill, clear(fill))))
        .child(div().relative().child(label))
}

fn ticks(sent: Sent, theme: Theme) -> AnyElement {
    let color = match sent {
        Sent::Waiting => return svg().path(icon::chat::outlined::CLOCK).size(px(13.)).flex_none().text_color(theme.muted).into_any_element(),
        Sent::Failed => theme.danger,
        Sent::Read => theme.accent,
        Sent::Sent | Sent::Delivered => theme.muted,
    };
    const FAILED: &[&[(f32, f32)]] = &[&[(5., 2.), (13., 10.)], &[(13., 2.), (5., 10.)]];
    const ONE: &[&[(f32, f32)]] = &[&[(4.5, 6.6), (7.6, 9.7), (13.6, 2.6)]];
    const TWO: &[&[(f32, f32)]] = &[&[(1.5, 6.6), (4.6, 9.7), (10.6, 2.6)], &[(7.6, 9.1), (8.2, 9.7), (14.4, 2.6)]];
    let lines = match sent {
        Sent::Failed => FAILED,
        Sent::Sent => ONE,
        _ => TWO,
    };
    strokes(lines, color).into_any_element()
}

fn strokes(lines: &'static [&'static [(f32, f32)]], color: Rgba) -> impl IntoElement {
    canvas(|_, _, _| (), move |bounds, _, window, _| {
        for line in lines {
            let mut path = PathBuilder::stroke(px(1.6));
            let points: Vec<_> = line.iter().map(|&(x, y)| bounds.origin + point(px(x), px(y))).collect();
            path.add_polygon(&points, false);
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
        }
    })
    .flex_none()
    .w(px(16.))
    .h(px(12.))
}
