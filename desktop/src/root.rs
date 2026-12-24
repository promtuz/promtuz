//! The main window's root view.

use gpui::Context;
use gpui::IntoElement;
use gpui::Render;
use gpui::Window;
use gpui::div;
use gpui::img;
use gpui::prelude::*;
use gpui::px;
use ui::Theme;

use crate::assets::LOGO;

pub struct Root;

impl Root {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe_window_appearance(window, |_, _, cx| cx.notify()).detach();
        Self
    }
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(window);
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_6()
            .bg(theme.page)
            .text_color(theme.text)
            .child(img(LOGO).w(px(80.)).h(px(84.)))
            .child(div().text_2xl().child("Hello from Promtuz"))
    }
}
