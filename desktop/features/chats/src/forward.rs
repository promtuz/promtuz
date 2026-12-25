//! Picks the chats that messages are forwarded to.

use std::collections::HashMap;
use std::time::Instant;

use conversation::stay;
use gpui::App;
use gpui::AppContext as _;
use gpui::Context;
use gpui::DismissEvent;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::FontWeight;
use gpui::MouseButton;
use gpui::Render;
use gpui::Rgba;
use gpui::Role;
use gpui::SharedString;
use gpui::Window;
use gpui::div;
use gpui::prelude::*;
use gpui::px;
use gpui::rgb;
use gpui::svg;
use pz::api::messaging;
use pz::data::message::Message;
use pz::platform::CoreError;
use ui::Choice;
use ui::FieldEvent;
use ui::FocusNext;
use ui::FocusPrevious;
use ui::Motion;
use ui::Popup;
use ui::TextField;
use ui::Theme;
use ui::avatar;
use ui::clear;
use ui::focused;
use ui::frame_time;
use ui::icon;
use ui::mix;
use ui::saved_avatar;
use ui::scrollbar;
use ui::surface;

use crate::ChatsScreen;
use crate::PICTURE;
use crate::chat::Chat;
use crate::chat::Id;
use crate::chat::targets;
use crate::list::List;
use crate::list::ROW;
use crate::list::Row;

const WIDE: f32 = 380.;
const TOP: f32 = 112.;
const BAR: f32 = 52.;

/// Where to, unless it went to several chats, or what went wrong.
pub struct Sent(Result<Option<Id>, SharedString>);

pub struct Forward {
    from:    Id,
    items:   Vec<Id>,
    subject: SharedString,
    /// Its line is who is there, not what was said.
    list:    List,
    query:   SharedString,
    field:   Entity<TextField>,
    comment: Entity<TextField>,
    picked:  Vec<Id>,
    /// How far each check mark is out.
    marks:   HashMap<Id, Motion>,
    bar:     Motion,
    busy:    bool,
    error:   Option<SharedString>,
    drawn:   Option<Instant>,
}

impl EventEmitter<DismissEvent> for Forward {}
impl EventEmitter<Sent> for Forward {}

impl Focusable for Forward {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.field.focus_handle(cx)
    }
}

impl ChatsScreen {
    pub(crate) fn forward(&mut self, items: Vec<Id>, subject: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        let Some(from) = self.list.selected.clone() else { return };
        cx.spawn_in(window, async move |this, cx| {
            let chat = from.clone();
            let (mut chats, items) = cx.background_spawn(async move { (targets(), still_there(&chat, items)) }).await;
            this.update_in(cx, |this, window, cx| {
                for chat in &mut chats {
                    let status = this.status_of(chat);
                    (chat.line, chat.here) = (status.text, status.here);
                }
                let forward = cx.new(|cx| Forward::new(from, items, subject, chats, window, cx));
                this.close_popup(window, cx);
                let popup = cx.new(|cx| Popup::view(None, forward.clone(), window, cx));
                let at = popup.downgrade();
                cx.subscribe_in(&forward, window, move |this, _, Sent(to), window, cx| {
                    let open = at.upgrade().is_some_and(|popup| !popup.read(cx).closing);
                    if let (Ok(_), true, Some(chat)) = (to, open, &this.chat) {
                        chat.update(cx, |chat, cx| chat.end_picks(cx));
                    }
                    match to {
                        Ok(Some(to)) if at.upgrade().is_some() => this.go_to(to.clone(), cx),
                        // It was closed before it could say so itself.
                        Err(error) if !open => {
                            this.dialog("That didn't work", error.to_string(), vec![Choice::new("OK", |_, _| ())], window, cx);
                        },
                        _ => {},
                    }
                })
                .detach();
                this.open(popup, cx);
            })
            .ok();
        })
        .detach();
    }
}

/// Leaves out what was deleted meanwhile, unless nothing is left. Core refuses all of them for one.
fn still_there(chat: &Id, items: Vec<Id>) -> Vec<Id> {
    let there = |item: &Id| Some(Message::get_live(chat.as_slice().try_into().ok()?, item.as_slice().try_into().ok()?).is_some());
    let left: Vec<Id> = items.iter().filter(|item| there(item) == Some(true)).cloned().collect();
    if left.is_empty() { items } else { left }
}

impl Forward {
    fn new(
        from: Id, items: Vec<Id>, subject: SharedString, chats: Vec<Chat>, window: &mut Window, cx: &mut Context<Self>,
    ) -> Self {
        let field = cx.new(|cx| TextField::new("Search", 64, window, cx));
        let comment = cx.new(|cx| TextField::new("Add a comment", 4096, window, cx));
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
                    this.pick(id, window, cx);
                    this.field.update(cx, |field, cx| field.set_text(SharedString::default(), cx));
                }
            },
            FieldEvent::Submit | FieldEvent::Paste(_) => {},
            FieldEvent::Cancel if this.query.is_empty() => cx.emit(DismissEvent),
            FieldEvent::Cancel => this.field.update(cx, |field, cx| field.set_text(SharedString::default(), cx)),
        })
        .detach();
        cx.subscribe_in(&comment, window, |this, comment, event, window, cx| match event {
            FieldEvent::Submit if comment.focus_handle(cx).is_focused(window) => this.send(cx),
            FieldEvent::Submit | FieldEvent::Paste(_) => {},
            FieldEvent::Cancel => cx.emit(DismissEvent),
        })
        .detach();
        let mut list = List::new();
        list.height = ROW;
        list.set(chats, "", false);
        list.go(0).into_iter().for_each(|id| list.select(id));
        Self {
            from,
            items,
            subject,
            list,
            query: SharedString::default(),
            field,
            comment,
            picked: vec![],
            marks: HashMap::new(),
            bar: Motion::new(0., 420., 36.),
            busy: false,
            error: None,
            drawn: None,
        }
    }

    fn pick(&mut self, id: Id, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.error = None;
        match self.picked.iter().position(|it| *it == id) {
            Some(at) => drop(self.picked.remove(at)),
            None => self.picked.push(id.clone()),
        }
        self.marks.entry(id).or_insert_with(|| Motion::new(0., 520., 24.));
        if self.picked.is_empty() {
            // The comment's place is going away.
            self.field.focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }

    fn go(&mut self, by: isize, cx: &mut Context<Self>) {
        if let Some(id) = self.list.go(by) {
            self.list.select(id);
            cx.notify();
        }
    }

    fn turn(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let comment = self.comment.focus_handle(cx);
        let to = if comment.is_focused(window) || self.picked.is_empty() { self.field.focus_handle(cx) } else { comment };
        to.focus(window, cx);
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.picked.is_empty() {
            return;
        }
        self.busy = true;
        self.error = None;
        let (from, items, to) = (self.from.clone(), self.items.clone(), self.picked.clone());
        let comment = self.comment.read(cx).text().to_string();
        let sent = cx.background_spawn(async move { messaging::forward_messages(from, items, to, comment) });
        let this = cx.entity();
        cx.spawn(async move |_, cx| {
            let sent = sent.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                cx.notify();
                let error: SharedString = match sent {
                    Ok(failed) if failed.is_empty() => {
                        cx.emit(Sent(Ok(this.picked.first().filter(|_| this.picked.len() == 1).cloned())));
                        return cx.emit(DismissEvent);
                    },
                    // The rest have it already, so another try goes only to these.
                    Ok(failed) => {
                        this.picked.retain(|id| failed.contains(id));
                        match failed.len() {
                            1 => "Couldn't forward to one chat. Try again.".into(),
                            n => format!("Couldn't forward to {n} chats. Try again.").into(),
                        }
                    },
                    Err(CoreError::Refused { msg }) => msg.into(),
                    Err(error) => {
                        eprintln!("forwarding failed: {error}");
                        "Couldn't forward this".into()
                    },
                };
                this.error = Some(error.clone());
                cx.emit(Sent(Err(error)));
            });
        })
        .detach();
        cx.notify();
    }

    fn step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dt = frame_time(self.drawn, cx);
        let mut moving = self.list.step(dt) | self.bar.step(!self.picked.is_empty() as u8 as f32, dt);
        for (id, mark) in &mut self.marks {
            moving |= mark.step(self.picked.contains(id) as u8 as f32, dt);
        }
        self.drawn = moving.then(|| cx.background_executor().now());
        if moving {
            window.request_animation_frame();
        }
    }

    fn row(&self, row: Row, theme: &'static Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (chat, side) = (row.chat, px(PICTURE));
        let mark = self.marks.get(&chat.id).map_or(0., Motion::get);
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
                .child(svg().path(icon::CHECK).relative().size(px(size * 0.65)).text_color(rgb(0xFFFFFF)))
        });
        let line = (!chat.line.is_empty()).then(|| {
            div().truncate().text_color(if chat.here { theme.accent } else { theme.muted }).text_size(px(13.)).child(chat.line.clone())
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
                    .right(px(10.))
                    .h_full()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .child(div().truncate().text_size(px(15.)).font_weight(FontWeight::MEDIUM).child(chat.name.clone()))
                    .children(line),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                // Not one that is fading out.
                if this.list.place(&id).is_some() {
                    cx.stop_propagation();
                    this.list.select(id.clone());
                    this.pick(id.clone(), window, cx);
                }
            }))
    }

    fn field(&self, field: &Entity<TextField>, hint: &'static str, theme: &Theme, window: &Window, cx: &App) -> gpui::Div {
        let (page, accent) = (if theme.card == theme.page { theme.grouped_page } else { theme.page }, theme.accent);
        let focus = field.focus_handle(cx);
        let ring = focused(&focus, window);
        let empty = field.read(cx).text().is_empty();
        div()
            .relative()
            .h(px(36.))
            .px(px(11.))
            .flex()
            .items_center()
            .cursor_text()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| focus.focus(window, cx))
            .child(surface(14., move |_, _| (page, mix(clear(accent), accent, ring))))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .when(empty, |it| it.child(div().absolute().text_color(theme.muted).child(hint)))
                    .child(field.clone()),
            )
    }

    fn button(&self, theme: &'static Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (blue, white): (Rgba, _) = (theme.accent_fill, rgb(0xFFFFFF));
        let count = self.picked.len();
        let count = (count > 1).then(|| {
            div()
                .absolute()
                .top(px(-5.))
                .right(px(-5.))
                .min_w(px(18.))
                .h(px(18.))
                .px(px(5.))
                .flex()
                .justify_center()
                .text_size(px(11.))
                .line_height(px(18.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(blue)
                .child(surface(7., move |_, _| (white, blue)))
                .child(div().relative().child(count.to_string()))
        });
        div()
            .id("send")
            .role(Role::Button)
            .aria_label("Send")
            .relative()
            .flex_none()
            .size(px(36.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|style| style)
            .opacity(if self.busy { 0.6 } else { 1. })
            .child(surface(14., move |over, _| (if over { mix(blue, white, 0.12) } else { blue }, clear(blue))))
            .child(svg().path(icon::SEND).relative().size(px(18.)).text_color(white))
            .children(count)
            .on_click(cx.listener(|this, _, _, cx| this.send(cx)))
    }
}

impl Render for Forward {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.step(window, cx);
        let height = (f32::from(window.viewport_size().height) - 60.).min(520.);
        let bar = self.bar.get().clamp(0., 1.);
        if self.list.height != height - TOP - BAR * bar {
            self.list.height = height - TOP - BAR * bar;
            // What was picked stays in view.
            self.list.go(0);
        }
        let theme = Theme::of(window);
        let name = |id: &Id| self.list.chats.iter().find(|chat| chat.id == *id).map(|chat| &*chat.name);
        let names = self.picked.iter().filter_map(name).collect::<Vec<_>>().join(", ");
        let under = self.error.clone().map_or((self.subject.clone(), theme.muted), |error| (error, theme.danger));
        let over = theme.card_high;
        let highlight = self.list.highlight().map(|y| {
            div().absolute().top(px(y)).left_0().w_full().h(px(ROW)).child(surface(18., move |_, _| (over, clear(over))))
        });
        let rows: Vec<_> = self.list.visible().into_iter().map(|row| self.row(row, theme, cx).into_any_element()).collect();
        let empty = self.list.rows.is_empty().then(|| {
            let text = if self.list.is_empty() { "No chats yet" } else { "Nothing found" };
            div().absolute().top(px(60.)).w_full().text_center().text_color(theme.muted).child(text)
        });
        let scroll = scrollbar("targets bar", &self.list.scroll, window, cx);
        let title = div()
            .flex()
            .gap(px(6.))
            .text_size(px(16.))
            .line_height(px(22.))
            .font_weight(FontWeight::SEMIBOLD)
            .child(div().flex_none().child("Forward to"))
            .child(div().min_w_0().truncate().text_color(theme.accent).opacity(bar).child(names));
        let foot = (bar > 0.).then(|| {
            div()
                .absolute()
                .bottom(px(-BAR * (1. - bar)))
                .left(px(6.))
                .right(px(6.))
                .h(px(BAR))
                .pt(px(10.))
                .flex()
                .gap(px(8.))
                .opacity(bar)
                .child(self.field(&self.comment, "Add a comment", theme, window, cx).flex_1().min_w_0())
                .child(self.button(theme, cx))
        });
        div()
            .id("forward")
            .role(Role::Dialog)
            .aria_label("Forward to")
            .relative()
            .w(px(WIDE.min(f32::from(window.viewport_size().width) - 40.)))
            .h(px(height))
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, stay)
            .on_action(cx.listener(|this, _: &FocusNext, window, cx| this.turn(window, cx)))
            .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| this.turn(window, cx)))
            .on_action(cx.listener(|this, _: &ui::Up, _, cx| this.go(-1, cx)))
            .on_action(cx.listener(|this, _: &ui::Down, _, cx| this.go(1, cx)))
            .child(
                div()
                    .h(px(TOP))
                    .px(px(6.))
                    .pt(px(8.))
                    .child(title)
                    .child(div().truncate().text_size(px(13.)).text_color(under.1).child(under.0))
                    .child(self.field(&self.field, "Search", theme, window, cx).mt(px(8.))),
            )
            .child(
                div()
                    .id("targets")
                    .role(Role::ListBox)
                    .aria_label("Chats")
                    .absolute()
                    .top(px(TOP))
                    .left_0()
                    .w_full()
                    .h(px(self.list.height))
                    .overflow_y_scroll()
                    .track_scroll(&self.list.scroll)
                    .child(div().relative().w_full().h(px(self.list.rows.len() as f32 * ROW)).children(highlight).children(rows))
                    .children(empty),
            )
            .child(div().absolute().top(px(TOP)).left_0().w_full().h(px(self.list.height)).child(scroll))
            .children(foot)
    }
}
