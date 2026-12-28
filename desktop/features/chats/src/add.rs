//! The way to add someone, and into the chat with them.

use gpui::ClickEvent;
use gpui::Pixels;
use gpui::Point;
use gpui::Stateful;
use invite::AddSomeone;
use pz::api::messaging;
use ui::Choice;

use super::*;

pub(super) const SIDE: f32 = 34.;

impl ChatsScreen {
    pub(crate) fn add_someone(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_popup(window, cx);
        self.settle(window, cx);
        let adding = cx.new(|cx| AddSomeone::new(window, cx));
        cx.subscribe(&adding, |this, _, chat: &invite::Chat, cx| this.write_to(chat.0.clone(), cx)).detach();
        let popup = cx.new(|cx| Popup::view(None, adding, window, cx));
        self.open(popup, cx);
    }

    pub(crate) fn write_to(&mut self, person: Id, cx: &mut Context<Self>) {
        let chat = cx.background_spawn(async move { messaging::conversation_with(person) });
        cx.spawn(async move |this, cx| match chat.await {
            Ok(id) => drop(this.update(cx, |this, cx| this.go_to(id, cx))),
            Err(error) => eprintln!("no chat with them: {error}"),
        })
        .detach();
    }

    fn add_menu(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let screen = cx.weak_entity();
        let someone = screen.clone();
        let choices = vec![
            Choice::new("Add someone", move |window, cx| drop(someone.update(cx, |this, cx| this.add_someone(window, cx)))).icon(icon::people::outlined::USER_ADD),
            Choice::new("New group", move |window, cx| drop(screen.update(cx, |this, cx| this.gather(None, window, cx)))).icon(icon::people::outlined::USERS),
        ];
        self.close_popup(window, cx);
        let menu = cx.new(|cx| Popup::menu(at, choices, window, cx));
        self.open(menu, cx);
    }

    pub(crate) fn add_button(&self, theme: Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let (over, edge, ring) = (theme.card_high, theme.accent, self.add[0].clone());
        div()
            .id("add")
            .role(Role::Button)
            .aria_label("Add")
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
            .child(svg().path(icon::people::outlined::USER_ADD).relative().size(px(20.)).text_color(theme.text))
            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| this.add_menu(event.position(), window, cx)))
    }
}
