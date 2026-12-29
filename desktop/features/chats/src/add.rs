//! The way to add someone, and into the chat with them.

use gpui::Action as _;
use gpui::Pixels;
use gpui::Point;
use gpui::Stateful;
use gpui::rgb;
use invite::AddSomeone;
use pz::api::messaging;
use ui::Choice;
use ui::Tooltip;

use super::*;

/// What the list leaves below its last chat.
pub(super) const ROOM: f32 = 72.;
const SIDE: f32 = 48.;
/// Of the menu above the button.
const MENU: (f32, f32) = (222., 80.);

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
            Choice::new("Add someone", move |window, cx| drop(someone.update(cx, |this, cx| this.add_someone(window, cx))))
                .icon(icon::people::outlined::USER_ADD).keys(NewChat.name(), cx),
            Choice::new("New group", move |window, cx| drop(screen.update(cx, |this, cx| this.gather(None, window, cx))))
                .icon(icon::people::outlined::USERS).keys(NewGroup.name(), cx),
        ];
        self.close_popup(window, cx);
        let menu = cx.new(|cx| Popup::menu(at, choices, window, cx));
        self.new = menu.downgrade();
        self.open(menu, cx);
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
                .aria_label("New chat or group")
                .track_focus(&self.add[0])
                .when(!open, |it| it.tooltip(|_, cx| cx.new(|_| Tooltip("New chat or group".into())).into()))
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
                .on_click(cx.listener(move |this, _, window, cx| {
                    let view = window.viewport_size();
                    let at = f32::from(view.height) - 16. - SIDE - 8. - MENU.1;
                    let left = this.side.as_ref().map_or(0., Motion::get) - right - MENU.0;
                    this.add_menu(point(px(left.max(8.)), px(at)), window, cx);
                }))
        })
    }
}
