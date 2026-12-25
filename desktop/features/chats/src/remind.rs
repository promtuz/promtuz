//! The way to the recovery phrase, and the card above the chats until it is written down.

use gpui::ClickEvent;
use gpui::Stateful;
use recovery::Phrase;
use ui::Choice;

use super::*;

/// The card and the space under it.
pub(crate) const REMINDER: f32 = 64.;

impl ChatsScreen {
    /// `new` right after the account was made, when nobody can have written it down.
    pub fn open_phrase(&mut self, new: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.close_popup(window, cx);
        self.settle(window, cx);
        self.due |= new;
        let phrase = cx.new(|cx| Phrase::new(self.due, window, cx));
        cx.subscribe(&phrase, |this, _, _: &recovery::Saved, cx| {
            this.due = false;
            cx.notify();
        })
        .detach();
        let popup = cx.new(|cx| Popup::view(None, phrase, window, cx));
        self.open(popup, cx);
    }

    fn account_menu(&mut self, event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.close_popup(window, cx);
        self.settle(window, cx);
        let this = cx.weak_entity();
        let phrase = Choice::new("Recovery phrase", move |window, cx| {
            this.update(cx, |this, cx| this.open_phrase(false, window, cx)).ok();
        });
        let menu = cx.new(|cx| Popup::menu(event.position(), vec![phrase.icon(icon::LOCK)], window, cx));
        self.open(menu, cx);
    }

    pub(crate) fn own_picture(&self, account: &Account, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let (ring, accent) = (self.own.clone(), theme.accent);
        let picture = div().id("account").flex_none().relative().child(avatar(&account.name, &account.key, px(OWN_PICTURE)));
        picture.when(account.main, |picture| {
            let edge = canvas(|_, _, _| (), move |bounds, _, window, _| {
                let shape = ui::Squircle::new(bounds.extend(gpui::Edges::all(px(3.))), ui::avatar_radius(bounds.size.width) + px(3.));
                shape.stroke(px(2.), mix(clear(accent), accent, ui::focused(&ring, window)), window);
            });
            picture
                .role(Role::Button)
                .aria_label("Your account")
                .track_focus(&self.own)
                .cursor_pointer()
                .child(edge.absolute().top_0().left_0().size_full())
                .on_click(cx.listener(Self::account_menu))
        })
    }

    pub(crate) fn reminder(&self, frame: &Frame, cx: &mut Context<Self>) -> Option<Div> {
        let shown = self.remind.get().clamp(0., 1.) * (1. - frame.shut);
        let (theme, ring) = (frame.theme, self.reminder.clone());
        let (fill, over, accent) = (theme.card_high, theme.divider, theme.accent);
        (shown > 0.).then(|| {
            let card = div()
                .id("reminder")
                .role(Role::Button)
                .aria_label("Save your recovery phrase")
                .track_focus(&self.reminder)
                .relative()
                .h(px(REMINDER - 8.))
                .px(px(12.))
                .flex()
                .items_center()
                .cursor_pointer()
                .hover(|style| style)
                .child(surface(16., move |hovered, window| {
                    (if hovered { over } else { fill }, mix(clear(accent), accent, ui::focused(&ring, window)))
                }))
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().font_weight(FontWeight::MEDIUM).text_color(theme.text).child("Save your recovery phrase"))
                        .child(div().truncate().text_size(px(13.)).line_height(px(18.)).text_color(theme.muted).child("Without it, this account can be lost.")),
                )
                .child(svg().path(icon::CHEVRON_RIGHT).size(px(18.)).flex_none().text_color(theme.muted))
                .on_click(cx.listener(|this, _, window, cx| this.open_phrase(false, window, cx)));
            let opacity = ((shown - 0.4) / 0.6).clamp(0., 1.) * frame.part(0.45, 0.25);
            div().absolute().top(px(LIST_TOP - (1. - shown) * 12.)).left(px(12.)).right(px(12.)).opacity(opacity).child(card)
        })
    }
}
