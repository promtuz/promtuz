//! A name for someone that only we see.

use gpui::App;
use gpui::Context;
use gpui::DismissEvent;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::FontWeight;
use gpui::Render;
use gpui::Role;
use gpui::Window;
use gpui::div;
use gpui::prelude::*;
use gpui::px;
use pz::api::messaging::ConversationRecord;
use pz::api::profile;
use ui::FieldEvent;
use ui::FocusNext;
use ui::FocusPrevious;
use ui::Popup;
use ui::TextField;
use ui::Theme;
use ui::button;
use ui::surface;

use crate::ChatsScreen;

/// Core takes no more.
const CHARS: usize = 32;

struct Save(String);

struct Nickname {
    field:   Entity<TextField>,
    buttons: [FocusHandle; 2],
}

impl EventEmitter<Save> for Nickname {}
impl EventEmitter<DismissEvent> for Nickname {}

impl Focusable for Nickname {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.field.focus_handle(cx)
    }
}

impl ChatsScreen {
    pub(crate) fn ask_nickname(&mut self, chat: ConversationRecord, window: &mut Window, cx: &mut Context<Self>) {
        let Some(peer) = chat.peer else { return };
        let who = peer.clone();
        let old = cx.background_executor().spawn(async { profile::person_profile(who).map(|it| it.nickname).unwrap_or_default() });
        cx.spawn_in(window, async move |this, cx| {
            let old = old.await;
            this.update_in(cx, |this, window, cx| {
                let view = cx.new(|cx| Nickname::new(old, window, cx));
                cx.subscribe_in(&view, window, move |this, _, Save(name), window, cx| {
                    let (peer, name) = (peer.clone(), name.clone());
                    this.run(async move { profile::set_contact_nickname(peer, name) }, window, cx);
                })
                .detach();
                this.close_popup(window, cx);
                let popup = cx.new(|cx| Popup::view(None, view, window, cx));
                this.open(popup, cx);
            })
            .ok();
        })
        .detach();
    }
}

impl Nickname {
    fn new(old: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| TextField::new("Nickname", CHARS, window, cx));
        field.update(cx, |field, cx| field.set_text(old.into(), cx));
        cx.observe(&field, |_, _, cx| cx.notify()).detach();
        cx.subscribe_in(&field, window, |this, field, event, window, cx| match event {
            // Losing the keyboard submits too.
            FieldEvent::Submit if field.focus_handle(cx).is_focused(window) => this.save(cx),
            FieldEvent::Cancel => cx.emit(DismissEvent),
            FieldEvent::Submit | FieldEvent::Paste(_) => {},
        })
        .detach();
        Self { field, buttons: [0; 2].map(|_| cx.focus_handle().tab_stop(true)) }
    }

    fn turn(&self, by: usize, window: &mut Window, cx: &mut Context<Self>) {
        let all = [&self.field.focus_handle(cx), &self.buttons[0], &self.buttons[1]];
        let at = all.iter().position(|it| it.is_focused(window)).unwrap_or(0);
        all[(at + by) % 3].focus(window, cx);
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        cx.emit(Save(self.field.read(cx).text().to_string()));
        cx.emit(DismissEvent);
    }
}

impl Render for Nickname {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(window);
        let (page, edge) = (if theme.card == theme.page { theme.grouped_page } else { theme.page }, theme.divider);
        let field = div()
            .relative()
            .mt(px(12.))
            .h(px(40.))
            .px(px(12.))
            .flex()
            .items_center()
            .child(surface(15., move |_, _| (page, edge)))
            .child(div().relative().flex_1().min_w_0().child(self.field.clone()));
        let [cancel, save] = &self.buttons;
        let cancel = button("Cancel", false, cancel, theme).flex_1().on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)));
        let save = button("Save", true, save, theme).flex_1().on_click(cx.listener(|this, _, _, cx| this.save(cx)));
        div()
            .id("nickname")
            .role(Role::Dialog)
            .aria_label("Nickname")
            .on_action(cx.listener(|this, _: &FocusNext, window, cx| this.turn(1, window, cx)))
            .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| this.turn(2, window, cx)))
            .w(px(300.))
            .p(px(10.))
            .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child("Nickname"))
            .child(div().mt(px(4.)).text_color(theme.muted).child("Only you see it. Leave it empty to use their own name."))
            .child(field)
            .child(div().mt(px(14.)).flex().gap(px(8.)).child(cancel).child(save))
    }
}
