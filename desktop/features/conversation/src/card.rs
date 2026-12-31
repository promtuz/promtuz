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
use invite::invites::Invite;
use ui::avatar;
use ui::clear;
use ui::surface;

use crate::Conversation;
use crate::Event;
use crate::composer;
use crate::stage::Row;

const PICTURE: f32 = 44.;
const BUTTON: f32 = 34.;

/// The room it takes in a bubble. There is nothing to do with our own.
pub fn room(card: &Invite) -> (f32, f32) {
    (240., 3. + PICTURE + if card.is_ours() { 0. } else { 10. + BUTTON })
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
        let there = if row.leaving { (row.come.get() * 3. - 2.).max(0.) } else { 1. };
        let ink = if message.ours { laid.theme.on_bubble_out } else { laid.theme.text };
        let tint = if message.ours { ink } else { laid.theme.accent };
        let (over, ours) = (card.is_over() && !card.known, card.is_ours());
        let note = match card.left().as_secs().div_ceil(60) {
            _ if card.card => if ours { "Your contact" } else { "Contact" }.into(),
            _ if over => "This invite has ended".into(),
            _ if card.is_over() => "Invite".into(),
            1 => "Invite, works for 1 more minute".into(),
            left => format!("Invite, works for {left} more minutes"),
        };
        let faint = Rgba { a: 0.6, ..ink };
        let name = div().truncate().font_weight(FontWeight::SEMIBOLD).text_color(ink).child(card.name.clone());
        let note = div().truncate().text_size(px(12.)).line_height(px(16.)).text_color(faint).child(note);
        let who = div().flex().items_center().gap(px(10.)).child(avatar(&card.name, &card.key, px(PICTURE)));
        let who = who.child(div().flex_1().min_w_0().child(name).child(note));
        let label = match () {
            _ if ours => None,
            _ if over => Some("Ask for a new one"),
            _ if card.card || card.known => Some("Message"),
            _ => Some("Add"),
        };
        let button = label.map(|label| {
            let line = div().mt(px(10.)).h(px(BUTTON)).w_full().flex().items_center().justify_center().text_size(px(13.));
            if over {
                return line.text_color(faint).child(label).into_any_element();
            }
            let busy = row.leaving || self.picks.on();
            let line = line.id("card").role(Role::Button).aria_label(format!("{label}: {}", card.name)).relative().hover(|style| style);
            let line = line.font_weight(FontWeight::SEMIBOLD).text_color(tint).child(surface(11., move |hovered, _| {
                (Rgba { a: if hovered { 0.2 } else { 0.12 }, ..tint }, clear(tint))
            }));
            let line = line.child(div().relative().child(label));
            let link = message.links.first().map(|(_, link)| link.clone()).unwrap_or_default();
            line.when(!busy, |line| {
                line.cursor_pointer().on_mouse_down(MouseButton::Left, composer::stay).on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(if card.card || card.known { Event::Meet(card.clone()) } else { Event::Link(link.clone()) });
                }))
            })
            .into_any_element()
        });
        let all = div().absolute().left(place.left()).top(place.top()).w(place.size.width).h(place.size.height).opacity(there);
        Some(all.child(who).children(button).into_any_element())
    }
}
