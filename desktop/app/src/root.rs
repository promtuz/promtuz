//! The main window's root view.

use gpui::Context;
use gpui::Entity;
use gpui::Render;
use gpui::Window;
use gpui::div;
use gpui::img;
use gpui::prelude::*;
use gpui::px;
use link::LinkScreen;
use link::Linked;
use session::Session;
use ui::LOGO;
use ui::Theme;

pub struct Root {
    link: Option<Entity<LinkScreen>>,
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
        let mut root = Self { link: None };
        root.follow(Session::get(cx).clone(), window, cx);
        root
    }

    fn follow(&mut self, session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) {
        if self.link.is_none() && matches!(session.read(cx), Session::Running(_)) && !Session::has_account() {
            let link = cx.new(|cx| LinkScreen::new(window, cx));
            cx.subscribe(&link, |root, _, _: &Linked, cx| {
                root.link = None;
                cx.notify();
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
        if let Some(link) = &self.link {
            return page.child(link.clone());
        }
        let (title, detail) = match Session::get(cx).read(cx) {
            Session::Starting => return page,
            // ponytail: stands in for the chat list until 2.1.
            Session::Running(state) => ("This computer is linked", format!("{state:?}").into()),
            Session::Failed(reason) => ("Promtuz couldn't start", reason.clone()),
        };
        page.flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_6()
            .child(img(LOGO).w(px(80.)).h(px(84.)))
            .child(div().text_2xl().child(title))
            .child(div().text_color(theme.muted).child(detail))
    }
}
