//! A searchable list of chats or people to pick some of.

use std::time::Instant;

use gpui::App;
use gpui::Context;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::FontWeight;
use gpui::Render;
use gpui::Role;
use gpui::SharedString;
use gpui::Window;
use gpui::div;
use gpui::prelude::*;
use gpui::px;
use gpui::rgb;
use gpui::svg;
use settings::kit;
use ui::FieldEvent;
use ui::Motion;
use ui::TextField;
use ui::Theme;
use ui::avatar;
use ui::clear;
use ui::field;
use ui::frame_time;
use ui::icon;
use ui::mix;
use ui::saved_avatar;
use ui::scrollbar;
use ui::surface;

use crate::PICTURE;
use crate::chat::Chat;
use crate::chat::Id;
use crate::list::List;
use crate::list::ROW;
use crate::list::Row;

/// The search above the list.
const TOP: f32 = 44.;

pub enum Pick {
    Changed,
    /// Where only one is wanted.
    One(Id),
    About(Id),
    Cancel,
}

pub struct Picker {
    /// Its line is who is there, not what was said.
    pub list:   List,
    pub field:  Entity<TextField>,
    query:      SharedString,
    pub picked: Vec<Id>,
    pub one:    bool,
    /// Between the search and the list.
    pub gap:    f32,
    /// No more than these.
    pub most:   usize,
    /// How far each check mark is out, in the order they came.
    pub marks:  Vec<(Id, Motion)>,
    /// Nothing can be picked meanwhile.
    pub busy:   bool,
    pub height: f32,
    empty:      &'static str,
    drawn:      Option<Instant>,
}

impl EventEmitter<Pick> for Picker {}

impl Focusable for Picker {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.field.focus_handle(cx)
    }
}

impl Picker {
    pub fn new(chats: Vec<Chat>, empty: &'static str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| TextField::new("Search", 64, window, cx));
        cx.observe(&field, |this, field, cx| {
            let text = field.read(cx).text().clone();
            if this.query != text {
                this.query = text;
                let chats = this.list.chats.clone();
                this.list.set(chats, &this.query, true);
                // What was just picked stays marked when the search is cleared.
                if !this.query.is_empty() || this.list.selected.is_none() {
                    this.list.deselect();
                    this.list.go(0).into_iter().for_each(|id| this.list.select(id));
                }
                cx.notify();
            }
        })
        .detach();
        // Losing the keyboard submits too.
        cx.subscribe_in(&field, window, |this, field, event, window, cx| match event {
            FieldEvent::Submit if field.focus_handle(cx).is_focused(window) => {
                if let Some(id) = this.list.selected.clone().filter(|id| this.list.place(id).is_some()) {
                    this.pick(id, cx);
                    this.field.update(cx, |field, cx| field.set_text(SharedString::default(), cx));
                }
            },
            FieldEvent::Submit | FieldEvent::Paste(_) => {},
            FieldEvent::Cancel if this.query.is_empty() => cx.emit(Pick::Cancel),
            FieldEvent::Cancel => this.field.update(cx, |field, cx| field.set_text(SharedString::default(), cx)),
        })
        .detach();
        let mut list = List::new();
        list.height = ROW;
        list.set(chats, "", false);
        list.go(0).into_iter().for_each(|id| list.select(id));
        Self {
            list,
            field,
            query: SharedString::default(),
            picked: vec![],
            one: false,
            gap: 0.,
            most: usize::MAX,
            marks: vec![],
            busy: false,
            height: 0.,
            empty,
            drawn: None,
        }
    }

    /// Others, in the same place.
    pub fn show(&mut self, chats: Vec<Chat>, cx: &mut Context<Self>) {
        self.list.set(chats, &self.query, false);
        if self.list.current().is_none() {
            self.list.go(0).into_iter().for_each(|id| self.list.select(id));
        }
        cx.notify();
    }

    pub fn pick(&mut self, id: Id, cx: &mut Context<Self>) {
        if self.one {
            return cx.emit(Pick::One(id));
        }
        let at = self.picked.iter().position(|it| *it == id);
        if self.busy || at.is_none() && self.picked.len() >= self.most {
            return;
        }
        match at {
            Some(at) => drop(self.picked.remove(at)),
            None => {
                self.picked.push(id.clone());
                if !self.marks.iter().any(|(it, _)| *it == id) {
                    self.marks.push((id, Motion::bouncy(0., 0.3)));
                }
            },
        }
        cx.emit(Pick::Changed);
        cx.notify();
    }

    pub fn go(&mut self, by: isize, cx: &mut Context<Self>) {
        if let Some(id) = self.list.go(by) {
            if let Some(chat) = self.list.chats.iter().find(|chat| chat.id == id) {
                self.field.update(cx, |field, cx| field.tell(chat.name.clone(), cx));
            }
            self.list.select(id);
            cx.notify();
        }
    }

    fn step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dt = frame_time(self.drawn, cx);
        let mut moving = self.list.step(dt);
        let picked = &self.picked;
        self.marks.retain_mut(|(id, mark)| {
            let on = picked.contains(id);
            let moves = mark.step(on as u8 as f32, dt);
            moving |= moves;
            on || moves
        });
        self.drawn = moving.then(|| cx.background_executor().now());
        if moving {
            window.request_animation_frame();
        }
    }

    fn row(&self, row: Row, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (chat, side) = (row.chat, px(PICTURE));
        let mark = self.marks.iter().find(|(id, _)| *id == chat.id).map_or(0., |(_, mark)| mark.get());
        let picture = if chat.saved { saved_avatar(side) } else { avatar(&chat.name, &chat.key, side) };
        let (card, over, blue) = (theme.card, theme.card_high, theme.accent_fill);
        let size = 22. * mark.max(0.);
        let check = (size > 0.).then(|| {
            div()
                .absolute()
                .left(px(47. - size / 2.))
                .top(px(47. - size / 2.))
                .size(px(size))
                .flex()
                .items_center()
                .justify_center()
                .child(surface(size / 2.6, move |_, _| (blue, card)))
                .child(svg().path(icon::actions::outlined::CHECK).relative().size(px(size * 0.65)).text_color(rgb(0xFFFFFF)))
        });
        let line = (!chat.line.is_empty()).then(|| {
            div().truncate().text_color(if chat.here { theme.accent } else { theme.muted }).text_size(px(13.)).child(chat.line.clone())
        });
        let about = (self.one && !chat.saved).then(|| {
            let (id, label) = (chat.id.clone(), format!("About {}", chat.name));
            let button = kit::tool(label, icon::settings::outlined::INFO, theme, window, cx).on_click(cx.listener(move |_, _, _, cx| {
                cx.stop_propagation();
                cx.emit(Pick::About(id.clone()));
            }));
            div().absolute().right(px(10.)).top(px((ROW - 32.) / 2.)).child(button)
        });
        let id = chat.id.clone();
        div()
            .id(gpui::ElementId::Name(format!("{:x?}", chat.id).into()))
            .role(Role::ListBoxOption)
            .aria_label(format!("{}, {}", chat.name, chat.line).trim_end_matches(", ").to_string())
            .aria_selected(self.picked.contains(&chat.id))
            .absolute()
            .top(px(row.y))
            .left_0()
            .w_full()
            .h(px(ROW))
            .opacity(row.live.map_or(1., |live| live.shown.get()).clamp(0., 1.))
            .cursor_pointer()
            .hover(|style| style)
            .child(surface(18., move |hovered, _| (mix(clear(over), over, if hovered { 0.55 } else { 0. }), clear(card))))
            .child(div().absolute().left(px(8.)).top(px(10.)).child(picture))
            .children(check)
            .child(
                div()
                    .absolute()
                    .left(px(64.))
                    .right(px(if self.one { 48. } else { 10. }))
                    .h_full()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .child(div().truncate().text_size(px(15.)).font_weight(FontWeight::MEDIUM).child(chat.name.clone()))
                    .children(line),
            )
            .children(about)
            .on_click(cx.listener(move |this, _, _, cx| {
                // Not one that is fading out.
                if this.list.place(&id).is_some() {
                    cx.stop_propagation();
                    this.list.select(id.clone());
                    this.pick(id.clone(), cx);
                }
            }))
    }
}

impl Render for Picker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.step(window, cx);
        let top = TOP + self.gap;
        if self.list.height != self.height - top {
            self.list.height = self.height - top;
            // What was picked stays in view.
            self.list.go(0);
        }
        let theme = Theme::of(window);
        let over = theme.card_high;
        let highlight = self.list.highlight().map(|y| {
            div().absolute().top(px(y)).left_0().w_full().h(px(ROW)).child(surface(18., move |_, _| (over, clear(over))))
        });
        let rows: Vec<_> = self.list.visible().into_iter().map(|row| self.row(row, theme, window, cx).into_any_element()).collect();
        let empty = self.list.rows.is_empty().then(|| {
            let text = if self.list.is_empty() { self.empty } else { "Nothing found" };
            div().absolute().top(px(60.)).w_full().text_center().text_color(theme.muted).child(text)
        });
        let scroll = scrollbar("targets bar", &self.list.scroll, window, cx);
        div()
            .relative()
            .w_full()
            .h(px(self.height))
            .on_action(cx.listener(|this, _: &ui::Up, _, cx| this.go(-1, cx)))
            .on_action(cx.listener(|this, _: &ui::Down, _, cx| this.go(1, cx)))
            .child(field(&self.field, theme, window, cx).mx(px(6.)))
            .child(
                div()
                    .id("targets")
                    .role(Role::ListBox)
                    .aria_label("Choices")
                    .absolute()
                    .top(px(top))
                    .left_0()
                    .w_full()
                    .h(px(self.list.height))
                    .overflow_y_scroll()
                    .track_scroll(&self.list.scroll)
                    .child(div().relative().w_full().h(px(self.list.rows.len() as f32 * ROW)).children(highlight).children(rows))
                    .children(empty),
            )
            .child(div().absolute().top(px(top)).left_0().w_full().h(px(self.list.height)).child(scroll))
    }
}
