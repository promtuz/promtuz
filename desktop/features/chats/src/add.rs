//! The way to add someone, and into the chat with them.

use gpui::Stateful;
use gpui::rgb;
use invite::AddSomeone;
use invite::invites;
use invite::invites::Invite;
use pz::api::messaging;
use ui::Tooltip;

use super::*;

/// What the list leaves below its last chat.
pub(super) const ROOM: f32 = 72.;
const SIDE: f32 = 48.;

impl ChatsScreen {
    pub(crate) fn add_someone(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.add_from(None, window, cx);
    }

    /// An invite or a contact link, from another app or a message.
    pub fn open_link(&mut self, link: String, window: &mut Window, cx: &mut Context<Self>) {
        self.add_from(Some(link), window, cx);
    }

    fn add_from(&mut self, link: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.close_popup(window, cx);
        self.settle(window, cx);
        let adding = cx.new(|cx| AddSomeone::new(link, window, cx));
        cx.subscribe_in(&adding, window, |this, _, chat: &invite::Chat, window, cx| this.write_to(chat.0.clone(), window, cx)).detach();
        let popup = cx.new(|cx| Popup::view(None, adding, window, cx));
        self.open(popup, cx);
    }

    /// Who is on a card, without asking first: nothing is sent.
    pub(crate) fn meet(&mut self, invite: Invite, window: &mut Window, cx: &mut Context<Self>) {
        let person = invite.key.clone();
        let met = cx.background_spawn(async move { invite.known || invites::meet(invite) });
        cx.spawn_in(window, async move |this, cx| {
            let met = met.await;
            this.update_in(cx, |this, window, cx| match met {
                true => this.write_to(person, window, cx),
                false => this.failed("Try again in a moment.".into(), window, cx),
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn write_to(&mut self, person: Id, window: &mut Window, cx: &mut Context<Self>) {
        let chat = cx.background_spawn(async move {
            let id = messaging::conversation_with(person).ok()?;
            (!messaging::list_conversations().iter().any(|chat| chat.id == id && chat.hidden)).then_some(id)
        });
        cx.spawn_in(window, async move |this, cx| {
            let chat = chat.await;
            this.update_in(cx, |this, window, cx| match chat {
                Some(id) => this.go_to_new(id, cx),
                None => this.failed("Try again in a moment.".into(), window, cx),
            })
            .ok();
        })
        .detach();
    }

    /// It may not be listed yet.
    pub(crate) fn go_to_new(&mut self, id: Id, cx: &mut Context<Self>) {
        self.go_to(id, cx);
        self.wake.try_send(()).ok();
    }

    /// Theirs, if it is listed, and whether it is locked now.
    pub(crate) fn chat_with(&self, person: &Id) -> Option<(crate::chat::Chat, bool)> {
        let chat = self.list.chats.iter().find(|chat| chat.key == *person && !chat.saved)?;
        Some((chat.clone(), chat.locked && !self.private.allows(&chat.id)))
    }

    /// Over the end of the list, which leaves `ROOM` for it.
    pub(crate) fn compose(&self, frame: &Frame, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let shown = self.compose.get().max(0.) * frame.part(0.45, 0.25);
        let (theme, ring) = (frame.theme, self.add[0].clone());
        let (fill, over) = (theme.accent_fill, mix(theme.accent_fill, rgb(0xFFFFFF), 0.12));
        let side = SIDE * shown;
        let right = 16. + ((frame.side - 1. - SIDE) / 2. - 16.) * frame.shut;
        let open = self.new.upgrade().is_some_and(|menu| !menu.read(cx).closing);
        (shown > 0.01).then(|| {
            div()
                .id("compose")
                .role(Role::Button)
                .aria_label("New message")
                .track_focus(&self.add[0])
                .when(!open, |it| it.tooltip(|_, cx| cx.new(|_| Tooltip("New message".into())).into()))
                .absolute()
                .right(px(right + (SIDE - side) / 2.))
                .bottom(px(16. + (SIDE - side) / 2.))
                .size(px(side))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|style| style)
                .occlude()
                .child(surface(side / 2.7, move |hovered, window| {
                    (if hovered || open { over } else { fill }, mix(theme.card, theme.text, ui::focused(&ring, window)))
                }))
                .child(svg().path(icon::actions::outlined::COMPOSE).relative().size(px(side * 0.46)).text_color(rgb(0xFFFFFF)))
                .on_click(cx.listener(|this, _, window, cx| this.directory(window, cx)))
        })
    }
}
