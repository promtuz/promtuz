//! A dialog that asks for a few words.

use gpui::App;
use gpui::Context;
use gpui::DismissEvent;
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

use crate::FieldEvent;
use crate::FocusNext;
use crate::FocusPrevious;
use crate::TextField;
use crate::Theme;
use crate::button;
use crate::surface;

/// A field: its label, what is in it and how many characters it takes.
pub type Blank = (&'static str, SharedString, usize);

/// What was written, a text for each field.
pub struct Answer(pub Vec<String>);

pub struct Ask {
    title:   &'static str,
    note:    &'static str,
    /// The first field may stay empty.
    empty:   bool,
    fields:  Vec<Entity<TextField>>,
    labels:  Vec<&'static str>,
    buttons: [FocusHandle; 2],
}

impl EventEmitter<Answer> for Ask {}
impl EventEmitter<DismissEvent> for Ask {}

impl Focusable for Ask {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.fields[0].focus_handle(cx)
    }
}

impl Ask {
    pub fn new(
        title: &'static str, note: &'static str, empty: bool, blanks: Vec<Blank>, window: &mut Window, cx: &mut Context<Self>,
    ) -> Self {
        let labels = blanks.iter().map(|(label, ..)| *label).collect();
        let fields = blanks.into_iter().map(|(label, text, most)| {
            let field = cx.new(|cx| TextField::new(label, most, window, cx));
            field.update(cx, |field, cx| field.set_text(text, cx));
            cx.observe(&field, |_, _, cx| cx.notify()).detach();
            cx.subscribe_in(&field, window, |this, field, event, window, cx| match event {
                // Losing the keyboard submits too.
                FieldEvent::Submit if field.focus_handle(cx).is_focused(window) => this.save(cx),
                FieldEvent::Cancel => cx.emit(DismissEvent),
                FieldEvent::Submit | FieldEvent::Paste(_) => {},
            })
            .detach();
            field
        });
        let fields = fields.collect();
        Self { title, note, empty, fields, labels, buttons: [0; 2].map(|_| cx.focus_handle().tab_stop(true)) }
    }

    fn turn(&self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let all: Vec<_> = self.fields.iter().map(|field| field.focus_handle(cx)).chain(self.buttons.clone()).collect();
        let at = all.iter().position(|it| it.is_focused(window)).unwrap_or(0);
        all[(at + if back { all.len() - 1 } else { 1 }) % all.len()].focus(window, cx);
    }

    fn ready(&self, cx: &App) -> bool {
        self.empty || !self.fields[0].read(cx).text().trim().is_empty()
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if self.ready(cx) {
            cx.emit(Answer(self.fields.iter().map(|field| field.read(cx).text().trim().to_string()).collect()));
            cx.emit(DismissEvent);
        }
    }
}

impl Render for Ask {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(window);
        let (page, edge) = (if theme.card == theme.page { theme.grouped_page } else { theme.page }, theme.divider);
        // The title says enough of one alone.
        let many = self.fields.len() > 1;
        let fields = self.fields.iter().zip(&self.labels).map(|(field, label)| {
            let label = many.then(|| div().mb(px(5.)).text_size(px(12.)).text_color(theme.muted).child(*label));
            let line = div()
                .relative()
                .h(px(40.))
                .px(px(12.))
                .flex()
                .items_center()
                .child(surface(15., move |_, _| (page, edge)))
                .child(div().relative().flex_1().min_w_0().child(field.clone()));
            div().mt(px(12.)).children(label).child(line)
        });
        let [cancel, save] = &self.buttons;
        let cancel = button("Cancel", false, cancel, theme).flex_1().on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)));
        let save = button("Save", true, save, theme).flex_1().on_click(cx.listener(|this, _, _, cx| this.save(cx)));
        div()
            .id("ask")
            .role(Role::Dialog)
            .aria_label(self.title)
            .on_action(cx.listener(|this, _: &FocusNext, window, cx| this.turn(false, window, cx)))
            .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| this.turn(true, window, cx)))
            .w(px(300.))
            .p(px(10.))
            .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(self.title))
            .child(div().mt(px(4.)).text_color(theme.muted).child(self.note))
            .children(fields)
            .child(div().mt(px(14.)).flex().gap(px(8.)).child(cancel).child(save.when(!self.ready(cx), |save| save.opacity(0.5))))
    }
}
