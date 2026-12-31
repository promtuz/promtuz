//! Picks the chats that messages are forwarded to.

use std::sync::Arc;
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
use pz::api::portable::contact_link;
use pz::chats::message::Message;
use pz::people::card::contact_card;
use pz::people::card::preview_contact_card;
use pz::platform::CoreError;
use session::logs;
use session::outbox;
use session::outbox::Item;
use session::outbox::Quality;
use session::outbox::Source;
use ui::FieldEvent;
use ui::FocusNext;
use ui::FocusPrevious;
use ui::Motion;
use ui::Popup;
use ui::TextField;
use ui::Theme;
use ui::clear;
use ui::field;
use ui::frame_time;
use ui::icon;
use ui::mix;
use ui::surface;

use crate::ChatsScreen;
use crate::chat::Chat;
use crate::chat::Id;
use crate::chat::cards;
use crate::chat::targets;
use crate::pick::Pick;
use crate::pick::Picker;

const WIDE: f32 = 380.;
const TOP: f32 = 68.;
const BAR: f32 = 52.;

/// Where to, unless it went to several chats, or what went wrong.
pub struct Sent(Result<Option<Id>, SharedString>);

#[derive(Clone)]
pub enum What {
    /// Messages of a chat.
    Messages(Id, Vec<Id>),
    Logs,
    /// People's contacts, into this chat.
    Contacts(Id),
}

pub struct Forward {
    what:    What,
    subject: SharedString,
    picker:  Entity<Picker>,
    comment: Entity<TextField>,
    bar:     Motion,
    busy:    bool,
    error:   Option<SharedString>,
    drawn:   Option<Instant>,
}

impl EventEmitter<DismissEvent> for Forward {}
impl EventEmitter<Sent> for Forward {}

impl Focusable for Forward {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.picker.focus_handle(cx)
    }
}

impl ChatsScreen {
    pub(crate) fn forward(&mut self, items: Vec<Id>, subject: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        let Some(from) = self.list.selected.clone() else { return };
        self.send_to(What::Messages(from, items), subject, window, cx);
    }

    pub(crate) fn share_contact(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.list.selected.clone() else { return };
        let name = self.list.current().map_or("this chat".into(), |chat| chat.name.clone());
        self.send_to(What::Contacts(id), format!("To {name}").into(), window, cx);
    }

    pub(crate) fn send_to(&mut self, what: What, subject: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        let (epoch, selected) = (self.private.epoch, self.list.selected.clone());
        cx.spawn_in(window, async move |this, cx| {
            let (mut chats, what) = cx.background_spawn(async move { (what.targets(), what.still_there()) }).await;
            this.update_in(cx, |this, window, cx| {
                if this.private.epoch != epoch || this.list.selected != selected { return }
                for chat in &mut chats {
                    if !chat.line.is_empty() { continue }
                    let status = this.status_of(chat);
                    (chat.line, chat.here) = (status.text, status.here);
                }
                let forward = cx.new(|cx| Forward::new(what, subject, chats, window, cx));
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
                            this.failed(error.to_string(), window, cx);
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

impl What {
    fn targets(&self) -> Vec<Chat> {
        let Self::Contacts(chat) = self else { return targets() };
        let chat = messaging::get_conversation(chat.clone()).ok().flatten();
        cards(&chat.and_then(|chat| chat.peer).unwrap_or_default())
    }

    /// Leaves out what was deleted meanwhile, unless nothing is left. Core refuses all of them for one.
    fn still_there(self) -> Self {
        let Self::Messages(chat, items) = self else { return self };
        let there = |item: &Id| Some(Message::get_live(chat.as_slice().try_into().ok()?, item.as_slice().try_into().ok()?).is_some());
        let left: Vec<Id> = items.iter().filter(|item| there(item) == Some(true)).cloned().collect();
        Self::Messages(chat, if left.is_empty() { items } else { left })
    }

    /// Gives back the chats it didn't get to.
    fn send(self, to: Vec<Id>, comment: String) -> Result<Vec<Id>, CoreError> {
        match self {
            Self::Messages(from, items) => messaging::forward_messages(from, items, to, comment),
            Self::Contacts(chat) => {
                let send = |who: &Id| {
                    let card = contact_card(who.clone())?;
                    // As they call themselves, for apps that show no card.
                    let name = preview_contact_card(card.clone())?.name;
                    messaging::send_message(chat.clone(), format!("{name}\n{}", contact_link(card)), None)
                };
                let failed: Vec<_> = to.into_iter().filter(|who| send(who).is_err()).collect();
                if failed.is_empty() && !comment.trim().is_empty() {
                    messaging::send_message(chat, comment.trim().into(), None)?;
                }
                Ok(failed)
            },
            Self::Logs => {
                let text: Arc<[u8]> = logs::text(true).into_bytes().into();
                let item = || Item {
                    bytes: text.len() as u64,
                    source: Source::Bytes(text.clone()),
                    name: settings::logs::NAME.into(),
                    mime: "text/plain".into(),
                    size: None,
                    ms: 0,
                    thumb: None,
                    quality: Quality::File,
                    cut: None,
                };
                Ok(to.into_iter().filter(|chat| outbox::send(chat, vec![item()], comment.trim(), None).is_err()).collect())
            },
        }
    }
}

impl Forward {
    fn new(
        what: What, subject: SharedString, chats: Vec<Chat>, window: &mut Window, cx: &mut Context<Self>,
    ) -> Self {
        let picker = cx.new(|cx| Picker::new(chats, "No chats yet", window, cx));
        cx.subscribe_in(&picker, window, |this, picker, event, window, cx| match event {
            Pick::Changed => {
                this.error = None;
                if picker.read(cx).picked.is_empty() {
                    // The comment's place is going away.
                    picker.focus_handle(cx).focus(window, cx);
                }
                cx.notify();
            },
            Pick::Cancel => cx.emit(DismissEvent),
            Pick::One(_) | Pick::About(_) => {},
        })
        .detach();
        let comment = cx.new(|cx| TextField::new("Add a comment", 4096, window, cx));
        cx.subscribe_in(&comment, window, |this, comment, event, window, cx| match event {
            FieldEvent::Submit if comment.focus_handle(cx).is_focused(window) => this.send(cx),
            FieldEvent::Submit | FieldEvent::Paste(_) => {},
            FieldEvent::Cancel => cx.emit(DismissEvent),
        })
        .detach();
        Self { what, subject, picker, comment, bar: Motion::smooth(0., 0.3), busy: false, error: None, drawn: None }
    }

    fn turn(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let comment = self.comment.focus_handle(cx);
        let to = if comment.is_focused(window) || self.picker.read(cx).picked.is_empty() { self.picker.focus_handle(cx) } else { comment };
        to.focus(window, cx);
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        let to = self.picker.read(cx).picked.clone();
        if self.busy || to.is_empty() {
            return;
        }
        self.set_busy(true, cx);
        self.error = None;
        let what = self.what.clone();
        let one = to.first().filter(|_| to.len() == 1 && !matches!(what, What::Contacts(_))).cloned();
        let comment = self.comment.read(cx).text().to_string();
        let sent = cx.background_spawn(async move { what.send(to, comment) });
        let this = cx.entity();
        cx.spawn(async move |_, cx| {
            let sent = sent.await;
            this.update(cx, |this, cx| {
                this.set_busy(false, cx);
                let error: SharedString = match sent {
                    Ok(failed) if failed.is_empty() => {
                        cx.emit(Sent(Ok(one)));
                        return cx.emit(DismissEvent);
                    },
                    // The rest have it already, so another try goes only to these.
                    Ok(failed) => {
                        this.picker.update(cx, |picker, _| picker.picked.retain(|id| failed.contains(id)));
                        match failed.len() {
                            _ if matches!(this.what, What::Contacts(_)) => "Couldn't send all of them. Try again.".into(),
                            1 => "Couldn't send to one chat. Try again.".into(),
                            n => format!("Couldn't send to {n} chats. Try again.").into(),
                        }
                    },
                    Err(CoreError::Refused { msg }) => msg.into(),
                    Err(error) => {
                        eprintln!("forwarding failed: {error}");
                        "Couldn't send this".into()
                    },
                };
                this.error = Some(error.clone());
                cx.emit(Sent(Err(error)));
            });
        })
        .detach();
    }

    fn title(&self) -> &'static str {
        match self.what {
            What::Messages(..) => "Forward to",
            What::Logs => "Share with",
            What::Contacts(_) => "Share contact",
        }
    }

    fn set_busy(&mut self, busy: bool, cx: &mut Context<Self>) {
        self.busy = busy;
        self.picker.update(cx, |picker, _| picker.busy = busy);
        cx.notify();
    }

    fn button(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (blue, white): (Rgba, _) = (theme.accent_fill, rgb(0xFFFFFF));
        let count = self.picker.read(cx).picked.len();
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
            .child(svg().path(icon::chat::filled::SEND).relative().size(px(18.)).text_color(white))
            .children(count)
            .on_click(cx.listener(|this, _, _, cx| this.send(cx)))
    }
}

impl Render for Forward {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let height = (f32::from(window.viewport_size().height) - 60.).min(520.);
        let dt = frame_time(self.drawn, cx);
        let moving = self.bar.step(!self.picker.read(cx).picked.is_empty() as u8 as f32, dt);
        self.drawn = moving.then(|| cx.background_executor().now());
        if moving {
            window.request_animation_frame();
        }
        let bar = self.bar.get().clamp(0., 1.);
        self.picker.update(cx, |picker, _| picker.height = height - TOP - BAR * bar);
        let theme = Theme::of(window);
        let picker = self.picker.read(cx);
        let name = |id: &Id| picker.list.chats.iter().find(|chat| chat.id == *id).map(|chat| &*chat.name);
        let names = picker.picked.iter().filter_map(name).collect::<Vec<_>>().join(", ");
        let under = self.error.clone().map_or((self.subject.clone(), theme.muted), |error| (error, theme.danger));
        let title = div()
            .flex()
            .gap(px(6.))
            .text_size(px(16.))
            .line_height(px(22.))
            .font_weight(FontWeight::SEMIBOLD)
            .child(div().flex_none().child(self.title()))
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
                .child(field(&self.comment, theme, window, cx).flex_1().min_w_0())
                .child(self.button(theme, cx))
        });
        div()
            .id("forward")
            .role(Role::Dialog)
            .aria_label(self.title())
            .relative()
            .w(px(WIDE.min(f32::from(window.viewport_size().width) - 40.)))
            .h(px(height))
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, stay)
            // From the comment too.
            .on_action(cx.listener(|this, _: &ui::Up, _, cx| this.picker.update(cx, |picker, cx| picker.go(-1, cx))))
            .on_action(cx.listener(|this, _: &ui::Down, _, cx| this.picker.update(cx, |picker, cx| picker.go(1, cx))))
            .on_action(cx.listener(|this, _: &FocusNext, window, cx| this.turn(window, cx)))
            .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| this.turn(window, cx)))
            .child(
                div()
                    .h(px(TOP))
                    .px(px(6.))
                    .pt(px(8.))
                    .child(title)
                    .child(div().truncate().text_size(px(13.)).text_color(under.1).child(under.0)),
            )
            .child(self.picker.clone())
            .children(foot)
    }
}
