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
        cx.observe_window_activation(window, |_, window, cx| {
            if window.is_window_active() {
                Session::foreground(cx);
            }
        })
        .detach();
        let mut root = Self { link: None, chats: None };
        root.follow(Session::get(cx).clone(), window, cx);
        root
    }

    fn follow(&mut self, session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) {
        if self.link.is_some() || !matches!(session.read(cx), Session::Running(_)) {
            return cx.notify();
        }
        if Session::has_account() {
            self.chats.get_or_insert_with(|| cx.new(|cx| ChatsScreen::new(None, window, cx)));
        } else {
            self.chats = None;
            let link = cx.new(|cx| LinkScreen::new(window, cx));
            cx.subscribe_in(&link, window, |root, _, event: &HandOver, window, cx| {
                let HandOver(account, chats) = event;
                let arrival = Some((account.clone(), chats.clone()));
                root.chats = Some(cx.new(|cx| ChatsScreen::new(arrival, window, cx)));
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
