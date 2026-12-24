//! The main window's root view.

use gpui::Context;
use gpui::IntoElement;
use gpui::Render;
use gpui::Window;
use gpui::div;
use gpui::img;
use gpui::prelude::*;
use gpui::px;
use pz::api::init;
use ui::Theme;

use crate::assets::LOGO;
use crate::bridge::Bridge;

pub struct Root;

impl Root {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe_window_appearance(window, |_, _, cx| cx.notify()).detach();
        cx.observe(&Bridge::get(cx).clone(), |_, _, cx| cx.notify()).detach();
        cx.observe_window_activation(window, |_, window, cx| {
            if window.is_window_active() && Bridge::running(cx) {
                init::on_foreground();
            }
        })
        .detach();
        Self
    }
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(window);
        let (title, detail) = match Bridge::get(cx).read(cx) {
            Bridge::Starting => ("Hello from Promtuz", "Starting".into()),
            Bridge::Running(state) => ("Hello from Promtuz", format!("{state:?}").into()),
            Bridge::Failed(reason) => ("Promtuz couldn't start", reason.clone()),
        };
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
            .child(div().text_2xl().child(title))
            .child(div().text_color(theme.muted).child(detail))
    }
}
