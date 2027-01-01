//! That a new version is here, and what the versions changed.

use gpui::App;
use gpui::Context;
use gpui::DismissEvent;
use gpui::EventEmitter;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::FontWeight;
use gpui::Render;
use gpui::Role;
use gpui::ScrollHandle;
use gpui::Window;
use gpui::div;
use gpui::prelude::*;
use gpui::px;
use session::update::Update;
use ui::Theme;
use ui::button;
use ui::scrollbar;

/// Asked for from the small one above the chats.
pub struct More;

pub struct News {
    /// `None` only says that there is a new version.
    changes: Option<Vec<(String, Vec<String>)>>,
    scroll:  ScrollHandle,
    focus:   [FocusHandle; 2],
    around:  FocusHandle,
}

impl EventEmitter<More> for News {}
impl EventEmitter<DismissEvent> for News {}

impl Focusable for News {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus[1].clone()
    }
}

impl News {
    pub fn small(cx: &mut Context<Self>) -> Self {
        let focus = [0; 2].map(|_| cx.focus_handle().tab_stop(true));
        Self { changes: None, scroll: ScrollHandle::new(), focus, around: cx.focus_handle() }
    }

    pub fn full(cx: &mut Context<Self>) -> Self {
        Self { changes: Some(session::update::changes(Update::get(cx).read(cx))), ..Self::small(cx) }
    }
}

impl Render for News {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(window);
        let update = Update::get(cx).read(cx);
        let (version, here) = (update.version.clone(), update.page.is_none());
        let [other, main] = &self.focus;
        let get = version.as_ref().map(|_| {
            button(if here { "Restart now" } else { "Download" }, true, main, theme).h(px(36.)).flex_1().on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(DismissEvent);
                if here { cx.restart() } else { Update::open_page(cx) }
            }))
        });
        let (title, body, rest) = match &self.changes {
            Some(changes) => {
                let many = changes.len() > 1;
                let parts = changes.iter().map(|(version, lines)| {
                    let name = many.then(|| div().text_size(px(13.)).text_color(theme.muted).child(version.clone()));
                    let lines = lines.iter().map(|line| {
                        div().flex().gap(px(9.)).child(div().flex_none().text_color(theme.muted).child("•")).child(div().flex_1().min_w_0().child(line.clone()))
                    });
                    div().mb(px(14.)).flex().flex_col().gap(px(7.)).children(name).children(lines)
                });
                let most = f32::from(window.viewport_size().height) - 220.;
                let list = div().id("changes").pr(px(8.)).max_h(px(most.clamp(80., 420.))).overflow_y_scroll().track_scroll(&self.scroll).children(parts);
                let bar = div().absolute().top_0().right(px(-10.)).bottom_0().w_full().child(scrollbar("changes bar", &self.scroll, window, cx));
                let only = changes.first().filter(|_| !many).map_or(String::new(), |(version, _)| format!(" in {version}"));
                // The one button there is gets the keyboard.
                let close = button("Close", false, if get.is_some() { other } else { main }, theme);
                let close = close.on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)));
                (format!("What's new{only}"), div().mt(px(12.)).relative().child(list).child(bar), Some(close))
            },
            None => {
                let note = if here { "Restarting takes a few seconds." } else { "Your chats stay when you install it." };
                let more = here.then(|| button("What's new", false, other, theme).on_click(cx.listener(|_, _, _, cx| cx.emit(More))));
                let title = format!("Promtuz {} is {}", version.unwrap_or_default(), if here { "ready" } else { "out" });
                (title, div().mt(px(3.)).mb(px(14.)).text_size(px(13.)).line_height(px(18.)).text_color(theme.muted).child(note), more)
            },
        };
        let rest = rest.map(|it| it.h(px(36.)).flex_1());
        let name = div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(title.clone());
        div()
            .id("news")
            .role(Role::Dialog)
            .aria_label(title)
            .track_focus(&self.around)
            .on_action(cx.listener(|this, _: &ui::FocusNext, window, cx| ui::next_within(&this.around, false, window, cx)))
            .on_action(cx.listener(|this, _: &ui::FocusPrevious, window, cx| ui::next_within(&this.around, true, window, cx)))
            .relative()
            .w(px(if self.changes.is_some() { 400. } else { 300. }))
            .p(px(10.))
            .child(name)
            .child(body)
            .child(div().mt(px(if self.changes.is_some() { 12. } else { 0. })).flex().gap(px(8.)).children(rest).children(get))
    }
}
