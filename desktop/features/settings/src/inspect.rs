//! All that is known about a message, chat or device, to read or to copy for whoever helps.

use std::time::Duration;

use gpui::AnyElement;
use gpui::App;
use gpui::ClipboardItem;
use gpui::Context;
use gpui::DismissEvent;
use gpui::EventEmitter;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::FontWeight;
use gpui::KeyDownEvent;
use gpui::Render;
use gpui::Role;
use gpui::ScrollHandle;
use gpui::Task;
use gpui::Window;
use gpui::div;
use gpui::prelude::*;
use gpui::px;
use session::Change;
use session::Session;
use session::developer;
use session::developer::Fact;
use session::developer::LATEST;
use session::developer::Part;
use ui::Theme;
use ui::icon;
use ui::scrollbar;

use crate::kit::small;
use crate::kit::switch;
use crate::kit::tool;
use crate::logs::clock;

const WIDTH: f32 = 470.;
const DONE: Duration = Duration::from_millis(1600);

pub enum What {
    /// In this chat, sent as one.
    Messages(Vec<u8>, Vec<Vec<u8>>),
    /// Whatever has this id.
    Id(String),
    Device(Part),
}

impl What {
    /// Blocks. The second is a chat and its messages, if it is about any.
    fn read(&self) -> Option<(Vec<Part>, Messages)> {
        match self {
            Self::Messages(chat, items) => {
                let found: Vec<_> = items.iter().filter_map(|item| developer::inspect(chat.clone(), item.clone()).ok()?).collect();
                let last = found.len().checked_sub(1)?;
                // They share a chat.
                let parts = found.into_iter().enumerate().flat_map(|(i, it)| it.parts.into_iter().filter(move |part| i == last || part.0 != "Chat"));
                Some((parts.collect(), Some((chat.clone(), items.clone()))))
            },
            Self::Id(id) => {
                let found = developer::look_up(id).ok()??;
                Some((found.parts, found.message.map(|it| (found.chat, vec![it]))))
            },
            Self::Device(part) => Some((vec![(part.0.clone(), part.1.clone())], None)),
        }
    }
}

type Messages = Option<(Vec<u8>, Vec<Vec<u8>>)>;

pub struct Inspect {
    what:      std::sync::Arc<What>,
    /// `None` until it is read.
    found:     Option<(Vec<Part>, Messages)>,
    /// What was written goes along with the copy.
    with_text: bool,
    copied:    bool,
    scroll:    ScrollHandle,
    focus:     FocusHandle,
    reading:   Option<Task<()>>,
    /// More changed meanwhile.
    again:     bool,
    copying:   Task<()>,
}

impl EventEmitter<DismissEvent> for Inspect {}

impl Focusable for Inspect {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Inspect {
    pub fn new(what: What, cx: &mut Context<Self>) -> Self {
        cx.subscribe(&Session::get(cx).clone(), |this, _, change, cx| {
            if matches!(change, Change::Data(tables) if tables.iter().any(|table| table != "partials" && table != "staging")) {
                this.read(cx);
            }
        })
        .detach();
        let mut this = Self {
            what: what.into(),
            found: None,
            with_text: false,
            copied: false,
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            reading: None,
            again: false,
            copying: Task::ready(()),
        };
        this.read(cx);
        this
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        if self.reading.is_some() {
            self.again = true;
            return;
        }
        let what = self.what.clone();
        let read = cx.background_spawn(async move { what.read() });
        self.reading = Some(cx.spawn(async move |this, cx| {
            let found = read.await;
            this.update(cx, |this, cx| {
                this.reading = None;
                if std::mem::take(&mut this.again) {
                    this.read(cx);
                }
                // It went, or its chat was locked.
                if found.is_none() {
                    return cx.emit(DismissEvent);
                }
                this.found = found;
                cx.notify();
            })
            .ok();
        }));
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        let (what, with_text) = (self.what.clone(), self.with_text);
        let copy = cx.background_spawn(async move {
            let (parts, messages) = what.read()?;
            let text = messages.filter(|_| with_text).map(|(chat, items)| {
                let all = items.into_iter().filter_map(|item| developer::text_of(chat.clone(), item).ok()?);
                all.collect::<Vec<_>>().join("\n")
            });
            Some(developer::copied(&parts, text.as_deref()))
        });
        self.copying = cx.spawn(async move |this, cx| {
            let Some(text) = copy.await else { return };
            let show = |copied: bool| move |this: &mut Self, cx: &mut Context<Self>| {
                this.copied = copied;
                cx.notify();
            };
            cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(text)));
            this.update(cx, show(true)).ok();
            cx.background_executor().timer(DONE).await;
            this.update(cx, show(false)).ok();
        });
    }
}

pub(crate) fn when(at: u64) -> String {
    let at = at.min(LATEST) / 1000;
    format!("{}, {}", platform::format_time(at as i64, platform::DateStyle::Full), clock(at))
}

/// The facts of one part, an id with a button that copies it.
pub(crate) fn facts(title: &str, facts: &[(&'static str, Fact)], theme: Theme, window: &mut Window, cx: &mut App) -> Vec<AnyElement> {
    let line = |(name, fact): &(&'static str, Fact)| {
        let value = match fact {
            Fact::Is(it) => it.clone(),
            Fact::At(at) => when(*at),
        };
        let copy = matches!(*name, "ID" | "Answers").then(|| {
            let id = value.clone();
            let button = tool(format!("Copy {name} {title} {id}"), icon::actions::outlined::COPY, theme, window, cx).my(px(-5.)).mr(px(-7.));
            button.on_click(move |_, _, cx: &mut App| cx.write_to_clipboard(ClipboardItem::new_string(id.clone())))
        });
        let name = div().flex_none().w(px(140.)).text_color(theme.muted).child(*name);
        let value = div().flex_1().min_w_0().text_color(theme.text).child(value);
        div().py(px(4.)).flex().gap(px(10.)).text_size(px(13.)).line_height(px(19.)).child(name).child(value).children(copy).into_any_element()
    };
    facts.iter().map(line).collect()
}

impl Render for Inspect {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(window);
        let found = self.found.as_ref();
        let parts: Vec<_> = found.iter().flat_map(|it| &it.0).enumerate().map(|(i, (title, known))| {
            let title_line = div().pb(px(4.)).text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).text_color(theme.text).child(title.clone());
            let part = div().py(px(12.)).child(title_line).children(facts(title, known, theme, window, cx));
            if i > 0 { part.border_t_1().border_color(theme.divider) } else { part }
        }).collect();
        let text = found.is_some_and(|it| it.1.is_some()).then(|| {
            let note = "Without it the copy holds no text, names or whole keys.";
            switch("Copy the text too", note, self.with_text, theme, window, cx).on_click(cx.listener(|this, _, _, cx| {
                this.with_text = !this.with_text;
                cx.notify();
            }))
        });
        let label = if self.copied { "Copied" } else { "Copy for debugging" };
        let copy = small("Copy for debugging", label, false, theme, window, cx).justify_center().on_click(cx.listener(|this, _, _, cx| this.copy(cx)));
        let size = window.viewport_size();
        let list = div().id("facts").max_h(size.height - px(260.)).min_h(px(40.)).overflow_y_scroll().track_scroll(&self.scroll).px(px(6.)).children(parts);
        let bar = div().absolute().top_0().bottom_0().right(px(-6.)).w_full().child(scrollbar("facts bar", &self.scroll, window, cx));
        div()
            .id("inspect")
            .role(Role::Dialog)
            .aria_label("Inspect")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    cx.emit(DismissEvent);
                }
            }))
            .relative()
            .w(px((f32::from(size.width) - 40.).min(WIDTH)))
            .p(px(12.))
            .child(div().px(px(6.)).text_size(px(16.)).line_height(px(22.)).font_weight(FontWeight::SEMIBOLD).text_color(theme.text).child("Inspect"))
            .child(div().relative().child(list).child(bar))
            .child(div().px(px(6.)).pt(px(6.)).border_t_1().border_color(theme.divider).children(text).child(div().pt(px(6.)).child(copy)))
    }
}
