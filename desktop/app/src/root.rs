//! The main window's root view.

use chats::ChatsScreen;
use gpui::Context;
use gpui::Entity;
use gpui::Render;
use gpui::Window;
use gpui::div;
use gpui::img;
use gpui::prelude::*;
use gpui::px;
use link::HandOver;
use link::LinkScreen;
use link::Linked;
use notices::Notices;
use session::Session;
use ui::LOGO;
use ui::Theme;

pub struct Root {
    link:  Option<Entity<LinkScreen>>,
    chats: Option<Entity<ChatsScreen>>,
}

impl Root {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe_window_appearance(window, |_, _, cx| cx.notify()).detach();
        cx.observe_in(&Session::get(cx).clone(), window, Self::follow).detach();
        cx.observe_window_activation(window, |root, window, cx| {
            if window.is_window_active() {
                Session::foreground(cx);
            }
            root.look(window, cx);
        })
        .detach();
        cx.observe_in(&Notices::get(cx).clone(), window, |root, _, window, cx| root.go(window, cx)).detach();
        cx.on_release(|_, cx| Notices::get(cx).clone().update(cx, |notices, _| notices.look(false, None))).detach();
        let mut root = Self { link: None, chats: None };
        root.follow(Session::get(cx).clone(), window, cx);
        root
    }

    fn follow(&mut self, session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) {
        if self.link.is_some() || !matches!(session.read(cx), Session::Running(_)) {
            return cx.notify();
        }
        if Session::has_account() {
            if self.chats.is_none() {
                self.chats = Some(cx.new(|cx| ChatsScreen::new(None, window, cx)));
                self.watch(window, cx);
            }
        } else {
            self.chats = None;
            let link = cx.new(|cx| LinkScreen::new(window, cx));
            cx.subscribe_in(&link, window, |root, _, event: &HandOver, window, cx| {
                let HandOver(account, chats) = event;
                let arrival = Some((account.clone(), chats.clone()));
                root.chats = Some(cx.new(|cx| ChatsScreen::new(arrival, window, cx)));
                root.watch(window, cx);
                if cx.reduce_motion() {
                    root.link = None;
                }
                cx.notify();
            })
            .detach();
            cx.subscribe_in(&link, window, |root, _, _: &Linked, window, cx| {
                root.link = None;
                root.follow(Session::get(cx).clone(), window, cx);
            })
            .detach();
            self.link = Some(link);
        }
        cx.notify();
    }

    fn watch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(chats) = &self.chats {
            cx.observe_in(chats, window, |root, _, window, cx| root.look(window, cx)).detach();
        }
        self.go(window, cx);
    }

    fn look(&self, window: &Window, cx: &mut Context<Self>) {
        let open = self.chats.as_ref().and_then(|chats| chats.read(cx).open_chat().cloned());
        Notices::get(cx).clone().update(cx, |notices, _| notices.look(window.is_window_active(), open));
    }

    /// To the chat of the notice that was clicked.
    fn go(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chats) = &self.chats else { return };
        if let Some(id) = Notices::get(cx).clone().update(cx, |notices, _| notices.clicked.take()) {
            window.activate_window();
            chats.update(cx, |chats, cx| chats.go_to(id, cx));
        }
    }
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(window);
        let page = div().size_full().bg(theme.grouped_page).text_color(theme.text);
        if self.link.is_some() || self.chats.is_some() {
            return page.relative().children(self.link.clone()).children(self.chats.clone());
        }
        let Session::Failed(reason) = Session::get(cx).read(cx) else { return page };
        page.flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_6()
            .child(img(LOGO).w(px(80.)).h(px(84.)))
            .child(div().text_2xl().child("Promtuz couldn't start"))
            .child(div().text_color(theme.muted).child(reason.clone()))
    }
}
