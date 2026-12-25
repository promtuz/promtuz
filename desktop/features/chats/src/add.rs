//! The way to add someone, and into the chat with them.

use gpui::Stateful;
use invite::AddSomeone;
use pz::api::messaging;

use super::*;

pub(super) const SIDE: f32 = 34.;

impl ChatsScreen {
    pub(crate) fn add_someone(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_popup(window, cx);
        self.settle(window, cx);
        let adding = cx.new(|cx| AddSomeone::new(window, cx));
        cx.subscribe(&adding, |_, _, chat: &invite::Chat, cx| {
            let person = chat.0.clone();
            let chat = cx.background_spawn(async move { messaging::conversation_with(person) });
            cx.spawn(async move |this, cx| match chat.await {
                Ok(id) => drop(this.update(cx, |this, cx| this.go_to(id, cx))),
                Err(error) => eprintln!("no chat with who was added: {error}"),
            })
            .detach();
        })
        .detach();
        let popup = cx.new(|cx| Popup::view(None, adding, window, cx));
        self.open(popup, cx);
    }

    pub(crate) fn add_button(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let (over, edge, ring) = (theme.card_high, theme.accent, self.add[0].clone());
        div()
            .id("add")
            .role(Role::Button)
            .aria_label("Add someone")
            .track_focus(&self.add[0])
            .relative()
            .flex_none()
            .size(px(SIDE))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|style| style)
            .child(surface(13., move |hovered, window| {
                (if hovered { over } else { clear(over) }, mix(clear(edge), edge, ui::focused(&ring, window)))
            }))
            .child(svg().path(icon::USER_ADD).relative().size(px(20.)).text_color(theme.text))
            .on_click(cx.listener(|this, _, window, cx| this.add_someone(window, cx)))
    }
}
