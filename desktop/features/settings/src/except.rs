//! The people who are left out of something others see.

use std::collections::HashSet;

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
use gpui::SharedString;
use gpui::Window;
use gpui::div;
use gpui::prelude::*;
use gpui::px;
use gpui::rgb;
use session::settings::Person;
use ui::Motion;
use ui::Theme;
use ui::avatar;
use ui::button;
use ui::clear;
use ui::focused;
use ui::icon;
use ui::mix;
use ui::scrollbar;
use ui::surface;

use ui::focus;
use ui::glide;
use crate::kit::symbol;

/// Who is left out now.
pub struct Out(pub Vec<Vec<u8>>);

pub struct Except {
    title:  &'static str,
    /// What the button says.
    done:   &'static str,
    people: Vec<Person>,
    out:    HashSet<Vec<u8>>,
    scroll: ScrollHandle,
    focus:  [FocusHandle; 2],
}

impl EventEmitter<Out> for Except {}
impl EventEmitter<DismissEvent> for Except {}

impl Focusable for Except {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus[1].clone()
    }
}

impl Except {
    pub fn new(title: &'static str, done: &'static str, people: Vec<Person>, out: &[Vec<u8>], cx: &mut Context<Self>) -> Self {
        let focus = [0; 2].map(|_| cx.focus_handle().tab_stop(true));
        Self { title, done, people, out: out.iter().cloned().collect(), scroll: ScrollHandle::new(), focus }
    }

    // ponytail: every row is built, fine for some hundred contacts; build only the visible ones past that.
    fn row(&self, i: usize, person: &Person, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (key, out) = (person.key.clone(), self.out.contains(&person.key));
        let id = format!("left out {i}");
        let ring = focus(&id, window, cx);
        let t = glide(&id, out as u8 as f32, Motion::bouncy, 0.3, window, cx).max(0.);
        let (over, accent, badge, card, edge) = (theme.card_high, theme.accent, theme.accent_fill, theme.card, ring.clone());
        let picture = div().relative().flex_none().child(avatar(&person.name, &person.key, px(32.)));
        let picture = picture.when(t > 0.01, |it| {
            let side = 18. * t;
            let mark = div().absolute().left(px(28. - side / 2.)).top(px(28. - side / 2.)).size(px(side)).flex().items_center().justify_center();
            it.child(mark.child(surface(side / 2., move |_, _| (badge, card))).child(symbol(icon::actions::outlined::CHECK, 11. * t, rgb(0xFFFFFF)).relative()))
        });
        div()
            .id(SharedString::from(id))
            .role(Role::CheckBox)
            .aria_label(person.name.clone())
            .aria_toggled(out.into())
            .track_focus(&ring)
            .relative()
            .h(px(46.))
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(11.))
            .cursor_pointer()
            .hover(|style| style)
            .child(surface(14., move |hovered, window| {
                (if hovered { over } else { clear(over) }, mix(clear(accent), accent, focused(&edge, window)))
            }))
            .child(picture)
            .child(div().relative().flex_1().min_w_0().truncate().child(person.name.clone()))
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.out.remove(&key) {
                    this.out.insert(key.clone());
                }
                cx.notify();
            }))
    }
}

impl Render for Except {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(window);
        let rows: Vec<_> = self.people.iter().enumerate().map(|(i, person)| self.row(i, person, theme, window, cx).into_any_element()).collect();
        let [cancel, save] = &self.focus;
        let cancel = button("Cancel", false, cancel, theme).flex_1().on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)));
        let save = button(self.done, true, save, theme).flex_1().on_click(cx.listener(|this, _, _, cx| {
            // First, as it gives the keyboard back, and the answer may open a question that takes it.
            cx.emit(DismissEvent);
            cx.emit(Out(this.out.iter().cloned().collect()));
        }));
        let tall = (rows.len() as f32 * 46.).min(f32::from(window.viewport_size().height) - 260.).clamp(46., 368.);
        let list = div().id("left out").size_full().overflow_y_scroll().track_scroll(&self.scroll).children(rows);
        let bar = scrollbar("left out bar", &self.scroll, window, cx);
        div()
            .id("except")
            .role(Role::Dialog)
            .aria_label(self.title)
            .on_action(|_: &ui::FocusNext, window, cx| window.focus_next(cx))
            .on_action(|_: &ui::FocusPrevious, window, cx| window.focus_prev(cx))
            .w(px(320.))
            .p(px(10.))
            .child(div().px(px(8.)).text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).mb(px(10.)).child(self.title))
            .child(div().relative().h(px(tall)).child(list).child(div().absolute().top_0().right(px(-4.)).bottom_0().w_full().child(bar)))
            .child(div().mt(px(14.)).flex().gap(px(8.)).child(cancel).child(save))
    }
}
