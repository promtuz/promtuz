//! An invite or someone's contact, as a card in its bubble.

use std::time::Duration;

use gpui::AnyElement;
use gpui::Context;
use gpui::FontWeight;
use gpui::MouseButton;
use gpui::Rgba;
use gpui::Role;
use gpui::div;
use gpui::prelude::*;
use gpui::px;
use gpui::svg;
use invite::invites::Invite;
use pz::api::portable::is_app_link;
use ui::avatar;
use ui::clear;
use ui::icon;
use ui::mix;
use ui::surface;

use crate::Conversation;
use crate::Event;
use crate::composer;
use crate::embed;
use crate::stage::Row;

const PICTURE: f32 = 42.;
const BUTTON: f32 = 36.;
const GAP: f32 = 10.;
/// What an invite has left, below the rest.
const LINE: f32 = 9.;
/// How long an invite works from the start.
const LIFE: f32 = 600.;

fn acts(card: &Invite) -> bool {
    !card.is_ours() && (card.known || !card.is_over())
}

fn runs(card: &Invite) -> bool {
    !card.card && !card.known && !card.is_over()
}

/// The room it takes in a bubble.
pub fn room(card: &Invite) -> (f32, f32) {
    (264., PICTURE + if runs(card) { LINE } else { 0. })
}

/// Where the time goes: beside the note, before the button.
pub fn time(card: &Invite, wide: f32) -> (f32, f32) {
    (wide - if acts(card) { BUTTON + GAP } else { 0. }, 22.)
}

impl Conversation {
    /// The minutes an invite has left go on while it is in view.
    pub(crate) fn tick(&mut self, cx: &mut Context<Self>) {
        let mut cards = self.stage.placed.iter().filter_map(|(i, _)| self.stage.rows.get(*i)?.message.card.as_ref());
        if self.ticking.is_none() && cards.any(|card| !card.card && !card.is_over()) {
            self.ticking = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(15)).await;
                this.update(cx, |this, cx| {
                    this.ticking = None;
                    cx.notify();
                })
                .ok();
            }));
        }
    }

    pub(crate) fn card(&self, row: &Row, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (laid, message) = (row.laid.as_ref()?, row.message.clone());
        let (card, place) = (message.card.clone()?, laid.card?);
        let who = (card.name.clone(), card.key.clone());
        let there = if row.leaving { (row.come.get() * 3. - 2.).max(0.) } else { 1. };
        let ink = if message.ours { laid.theme.on_bubble_out } else { laid.theme.text };
        let tint = if message.ours { ink } else { laid.theme.accent };
        let faint = Rgba { a: 0.6, ..ink };
        let (acts, runs) = (acts(&card), runs(&card));
        let left = card.left();
        let note = match left.as_secs().div_ceil(60) {
            _ if card.card || card.known => "Contact".into(),
            0 => "Invite ended".into(),
            left => format!("Invite, {left} min left"),
        };
        let name = div().truncate().line_height(px(20.)).font_weight(FontWeight::SEMIBOLD).text_color(if card.is_over() && !acts { faint } else { ink });
        let note = div().line_height(px(16.)).truncate().text_size(px(12.)).text_color(faint).child(note);
        let words = div().flex_1().min_w_0().child(name.child(card.name.clone())).child(note);
        let add = !card.card && !card.known;
        let icon = if add { icon::people::outlined::USER_ADD } else { icon::chat::outlined::MESSAGE_TEXT };
        let blue = laid.theme.accent_fill;
        let busy = row.leaving || self.picks.on();
        let button = acts.then(|| {
            let link = message.links.iter().find(|(_, link)| is_app_link(link)).map(|(_, link)| link.clone()).unwrap_or_default();
            div()
                .id("card")
                .role(Role::Button)
                .aria_label(format!("{}: {}", if add { "Add" } else { "Message" }, card.name))
                .relative()
                .flex_none()
                .size(px(BUTTON))
                .flex()
                .items_center()
                .justify_center()
                .hover(|style| style)
                .child(surface(BUTTON / 2.6, move |over, _| (if over && !busy { mix(blue, gpui::rgb(0xFFFFFF), 0.12) } else { blue }, clear(blue))))
                .child(svg().relative().path(icon).size(px(19.)).text_color(gpui::rgb(0xFFFFFF)))
                .when(!busy, |button| {
                    button.cursor_pointer().on_mouse_down(MouseButton::Left, composer::stay).on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(if add { Event::Link(link.clone()) } else { Event::Meet(card.clone()) });
                    }))
                })
        });
        let line = runs.then(|| {
            let part = (left.as_secs_f32() / LIFE).min(1.);
            let track = div().absolute().left_0().right_0().bottom_0().h(px(3.)).rounded(px(1.5)).bg(Rgba { a: 0.12, ..ink });
            track.child(div().h_full().w(gpui::relative(part)).rounded(px(1.5)).bg(laid.theme.accent))
        });
        let who = div().h(px(PICTURE)).flex().items_center().gap(px(GAP)).child(avatar(&who.0, &who.1, px(PICTURE))).child(words).children(button);
        let all = div().absolute().left(place.left()).top(place.top()).w(place.size.width).h(place.size.height).opacity(there);
        let back = (!message.alone).then(|| embed::back(tint, tint, false).left(px(-embed::LEFT)).top(px(-embed::SIDE)).right(px(-embed::SIDE)).bottom(px(-embed::SIDE)));
        Some(all.children(back).child(who).children(line).into_any_element())
    }
}
