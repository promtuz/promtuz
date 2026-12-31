//! Adding someone: our code and link for them, or theirs for us. One plate of blocks shows it all.

pub mod invites;

use std::time::Duration;
use std::time::Instant;
use std::time::SystemTime;

use gpui::AnyElement;
use gpui::App;
use gpui::ClickEvent;
use gpui::ClipboardItem;
use gpui::Context;
use gpui::DismissEvent;
use gpui::Div;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::FontWeight;
use gpui::Render;
use gpui::Role;
use gpui::SharedString;
use gpui::Task;
use gpui::Window;
use gpui::canvas;
use gpui::div;
use gpui::prelude::*;
use gpui::px;
use gpui::rgb;
use pz::events::connection::ConnectionState;
use session::Change;
use session::Session;
use ui::Face;
use ui::FieldEvent;
use ui::FocusNext;
use ui::FocusPrevious;
use ui::Qr;
use ui::Squircle;
use ui::TextField;
use ui::Theme;
use ui::button;
use ui::clear;
use ui::frame_time;
use ui::initials;
use ui::mix;
use ui::sign;
use ui::surface;

use crate::invites::Invite;

/// A code works for ten minutes. The next one is there before that.
const RENEW: Duration = Duration::from_secs(9 * 60);
/// Timers stand still while the computer sleeps, so the clock is asked this often.
const TURN: Duration = Duration::from_secs(1);
/// How long the tick stays.
const TICK: Duration = Duration::from_millis(900);
/// How long it says that the link was copied.
const SAID: Duration = Duration::from_secs(4);
const LINK_CHARS: usize = 2048;

/// Open the chat with this person.
pub struct Chat(pub Vec<u8>);

#[derive(Clone, PartialEq)]
enum Step {
    /// Our code, and a field for their link.
    Ours,
    /// Their link is in the field.
    Theirs(Invite),
    Connecting(Invite),
    Unreachable(Invite),
    /// By us or by them.
    Added { name: SharedString, key: Vec<u8>, by_them: bool },
}

pub struct AddSomeone {
    step:    Step,
    field:   Entity<TextField>,
    link:    String,
    /// It opened with a link from somewhere else.
    came:    bool,
    /// Why the link in the field leads nowhere.
    wrong:   &'static str,
    /// Our code in blocks, once people can use it.
    code:    Option<Vec<bool>>,
    copied:  bool,
    /// Who was there when this opened.
    known:   Option<Vec<Vec<u8>>>,
    /// Their initials in blocks.
    sign:    Option<Vec<f32>>,
    qr:      Qr,
    drawn:   Option<Instant>,
    /// The left and the right button, and neither.
    focus:   [FocusHandle; 3],
    reading: Task<()>,
    adding:  Task<()>,
    looking: Task<()>,
    copying: Task<()>,
    _codes:  Task<()>,
}

impl EventEmitter<DismissEvent> for AddSomeone {}
impl EventEmitter<Chat> for AddSomeone {}

impl Focusable for AddSomeone {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        // Enter was meant for what they were typing when the link came.
        if self.came { self.focus[2].clone() } else { self.field.focus_handle(cx) }
    }
}

impl AddSomeone {
    /// `link` is one they followed here.
    pub fn new(link: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| TextField::new("Paste their link", LINK_CHARS, window, cx));
        cx.observe_in(&field, window, |this, _, window, cx| this.read(window, cx)).detach();
        cx.subscribe_in(&field, window, |this, field, event, window, cx| match event {
            FieldEvent::Submit if field.focus_handle(cx).is_focused(window) => this.go_on(window, cx),
            FieldEvent::Cancel => cx.emit(DismissEvent),
            FieldEvent::Submit | FieldEvent::Paste(_) => {},
        })
        .detach();
        cx.subscribe_in(&Session::get(cx).clone(), window, |this, _, change, window, cx| {
            if let Change::Data(_) = change {
                this.look(window, cx);
            }
        })
        .detach();
        let came = link.is_some();
        if let Some(link) = link.filter(|link| link.len() <= LINK_CHARS) {
            field.update(cx, |field, cx| field.set_text(link.into(), cx));
        }
        Self {
            step: Step::Ours,
            field,
            link: String::new(),
            came,
            wrong: "",
            code: None,
            copied: false,
            known: None,
            sign: None,
            qr: Qr::default(),
            drawn: None,
            focus: [0; 3].map(|_| cx.focus_handle().tab_stop(true)),
            reading: Task::ready(()),
            adding: Task::ready(()),
            looking: Task::ready(()),
            copying: Task::ready(()),
            _codes: cx.spawn(async move |this, cx| {
                let known = cx.background_spawn(async { invites::people() }).await;
                if this.update(cx, |this, _| this.known = Some(known)).is_err() {
                    return;
                }
                let mut made: Option<SystemTime> = None;
                loop {
                    if !made.is_some_and(|made| made.elapsed().is_ok_and(|age| age < RENEW)) {
                        let code = cx.background_spawn(async { invites::ready().then(invites::ours).flatten() }).await;
                        if let Some(code) = code.and_then(|invite| Qr::blocks(&invite)) {
                            made = Some(SystemTime::now());
                            this.update(cx, |this, _| this.code = Some(code)).ok();
                        }
                        if this.update(cx, |_, cx| cx.notify()).is_err() {
                            return;
                        }
                    }
                    cx.background_executor().timer(TURN).await;
                }
            }),
        }
    }

    /// Someone new used our code, or a try that seemed lost made it.
    fn look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (step, known) = (self.step.clone(), self.known.clone());
        let found = cx.background_spawn(async move {
            match step {
                Step::Ours => invites::newcomer(&known?).map(|(key, name)| (key, name.into())),
                Step::Unreachable(it) => invites::people().contains(&it.key).then_some((it.key, it.name)),
                _ => None,
            }
        });
        let step = self.step.clone();
        self.looking = cx.spawn_in(window, async move |this, cx| {
            let found = found.await;
            this.update_in(cx, |this, window, cx| {
                if let Some((key, name)) = found.filter(|_| this.step == step) {
                    this.end(Step::Added { name, key, by_them: step == Step::Ours }, window, cx);
                }
            })
            .ok();
        });
    }

    /// The link in the field, whenever it changes.
    fn read(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.step, Step::Ours | Step::Theirs(_)) {
            return;
        }
        // The field also tells of every blink of its caret.
        let link = self.field.read(cx).text().trim().to_string();
        if link == self.link {
            return;
        }
        self.link.clone_from(&link);
        if link.is_empty() {
            self.wrong = "";
            self.reading = Task::ready(());
            self.set(Step::Ours, cx);
            return self.look(window, cx);
        }
        // Until this one is read, nobody can be added.
        if let Step::Theirs(_) = self.step {
            self.set(Step::Ours, cx);
        }
        let svg = cx.svg_renderer();
        let read = cx.background_spawn(async move {
            let invite = invites::read(link)?;
            if invite.is_ours() {
                return Err(if invite.card { "That's your own contact link." } else { "That's your own invite." });
            }
            let sign = sign(&initials(&invite.name), &svg).or_else(|| sign("", &svg));
            Ok((invite, sign))
        });
        self.reading = cx.spawn(async move |this, cx| {
            let read = read.await;
            this.update(cx, |this, cx| match read {
                _ if !matches!(this.step, Step::Ours | Step::Theirs(_)) => {},
                Ok((invite, sign)) => {
                    (this.wrong, this.sign) = ("", sign);
                    this.set(Step::Theirs(invite), cx);
                },
                Err(wrong) => {
                    this.wrong = wrong;
                    this.set(Step::Ours, cx);
                },
            })
            .ok();
        });
    }

    fn set(&mut self, step: Step, cx: &mut Context<Self>) {
        self.step = step;
        cx.notify();
    }

    /// The field is gone, so the keyboard goes to what can be done now.
    fn end(&mut self, step: Step, window: &mut Window, cx: &mut Context<Self>) {
        let over = matches!(&step, Step::Unreachable(it) if it.is_over());
        self.focus[1 + over as usize].focus(window, cx);
        self.set(step, cx);
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        if self.code.is_none() {
            return;
        }
        // A new one, so that it works for its whole ten minutes.
        let link = cx.background_spawn(async { invites::ours().map(invites::link) });
        self.copying = cx.spawn(async move |this, cx| {
            let Some(link) = link.await else { return };
            let said = |copied: bool| {
                move |this: &mut Self, cx: &mut Context<Self>| {
                    this.copied = copied;
                    cx.notify();
                }
            };
            cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(link)));
            this.update(cx, said(true)).ok();
            cx.background_executor().timer(SAID).await;
            this.update(cx, said(false)).ok();
        });
    }

    /// The right button, and Enter in the field.
    fn go_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.step.clone() {
            Step::Theirs(invite) if invite.known => self.open(invite.key, cx),
            Step::Theirs(invite) if invite.card => {
                let key = invite.key.clone();
                let met = cx.background_spawn(async move { invites::meet(invite) });
                self.adding = cx.spawn(async move |this, cx| {
                    let met = met.await;
                    this.update(cx, |this, cx| if met {
                        this.open(key, cx)
                    } else {
                        this.wrong = "That didn't work. Try again in a moment.";
                        this.set(Step::Ours, cx)
                    })
                    .ok();
                });
            },
            Step::Theirs(invite) | Step::Unreachable(invite) if !invite.is_over() => self.add(invite, window, cx),
            Step::Added { key, .. } => self.open(key, cx),
            // It may have expired since it was drawn, which takes the button away.
            _ => {
                if self.focus[1].is_focused(window) {
                    self.focus[2].focus(window, cx);
                }
                cx.notify();
            },
        }
    }

    fn open(&mut self, key: Vec<u8>, cx: &mut Context<Self>) {
        cx.emit(Chat(key));
        cx.emit(DismissEvent);
    }

    fn add(&mut self, invite: Invite, window: &mut Window, cx: &mut Context<Self>) {
        if !online(cx) {
            return self.end(Step::Unreachable(invite), window, cx);
        }
        self.set(Step::Connecting(invite.clone()), cx);
        // Not to the button: Enter may still be down.
        self.focus[2].focus(window, cx);
        self.adding = cx.spawn_in(window, async move |this, cx| {
            let added = invites::add(&invite, cx).await;
            let Invite { name, key, .. } = invite.clone();
            let shown = this.update_in(cx, |this, window, cx| match added {
                true => this.end(Step::Added { name, key: key.clone(), by_them: false }, window, cx),
                false => this.end(Step::Unreachable(invite), window, cx),
            });
            if added && shown.is_ok() {
                cx.background_executor().timer(TICK).await;
                this.update(cx, |this, cx| this.open(key, cx)).ok();
            }
        });
    }

    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.adding = Task::ready(());
        self.step = Step::Ours;
        self.field.update(cx, |field, cx| field.set_text("".into(), cx));
        self.field.focus_handle(cx).focus(window, cx);
        self.look(window, cx);
        cx.notify();
    }

    fn next(&self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let ([left, right, _], field) = (self.focus.clone(), self.field.focus_handle(cx));
        let stops = match &self.step {
            Step::Ours => vec![field, left],
            Step::Theirs(it) if it.is_over() && !it.known => vec![field, left],
            Step::Theirs(_) => vec![field, left, right],
            Step::Connecting(_) => vec![left],
            Step::Unreachable(it) if it.is_over() => vec![left],
            Step::Unreachable(_) => vec![left, right],
            Step::Added { .. } => vec![right],
        };
        let by = if back { stops.len() - 1 } else { 1 };
        let at = stops.iter().position(|stop| stop.is_focused(window));
        stops[at.map_or(0, |at| (at + by) % stops.len())].focus(window, cx);
    }

    /// A title and what is under it, `true` for bad news.
    fn words(&self, cx: &App) -> (SharedString, SharedString, bool) {
        let plain = |title: String, text: &'static str| (title.into(), text.into(), false);
        match &self.step {
            Step::Ours if self.copied => plain("Add someone".into(), "Link copied. It works for 10 minutes."),
            Step::Ours if !self.wrong.is_empty() => ("Add someone".into(), self.wrong.into(), true),
            Step::Ours if self.code.is_none() => plain("Add someone".into(), "Connecting, so that people can add you."),
            Step::Ours => plain("Add someone".into(), "Let them scan this, or send them a link."),
            Step::Theirs(it) if it.known => plain(it.name.to_string(), "You already have a chat."),
            Step::Theirs(it) | Step::Unreachable(it) if it.is_over() => (it.name.clone(), "This invite has expired. Ask for a new one.".into(), true),
            Step::Theirs(it) if it.card => plain(it.name.to_string(), "They choose whether to answer."),
            Step::Theirs(it) => plain(it.name.to_string(), "Add them to start a chat."),
            Step::Connecting(it) => plain(format!("Connecting to {}", it.name), "This can take a few seconds."),
            Step::Unreachable(it) if !online(cx) => (it.name.clone(), "You're offline. Try again once you're connected.".into(), true),
            Step::Unreachable(it) => {
                (format!("Couldn't reach {}", it.name).into(), "They may have to open Promtuz first.".into(), true)
            },
            Step::Added { name, by_them: true, .. } => plain(format!("You and {name} are connected"), "Say hello."),
            Step::Added { name, .. } => plain(format!("Added {name}"), "They'll see it when they next open Promtuz."),
        }
    }

    fn face(&self) -> Face {
        match &self.step {
            Step::Ours => self.code.clone().map_or(Face::Shuffle, Face::Code),
            Step::Theirs(_) | Step::Unreachable(_) => self.sign.clone().map_or(Face::Shuffle, Face::Sign),
            Step::Connecting(_) => Face::Shuffle,
            Step::Added { .. } => Face::Tick,
        }
    }

    fn plate(&self, side: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let view = cx.entity();
        let label = match self.step {
            Step::Ours if self.code.is_some() => "Code for others to scan",
            Step::Ours => "Waiting for a code",
            Step::Theirs(_) | Step::Unreachable(_) => "Their initials",
            Step::Connecting(_) => "Connecting",
            Step::Added { .. } => "Done",
        };
        let blocks = canvas(|_, _, _| (), move |bounds, _, window, cx| {
            let plate = Squircle::new(bounds, px(side * 0.12));
            plate.fill(rgb(0xFFFFFF), window);
            let scale = window.scale_factor();
            view.read(cx).qr.paint(&plate, px((side / Qr::PLATE * scale).floor() / scale), window);
        });
        div().id("plate").role(Role::Image).aria_label(label).size(px(side)).child(blocks.size_full())
    }

    fn field(&self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let (field, focus) = (self.field.clone(), self.field.focus_handle(cx));
        div()
            .id("their-link")
            .relative()
            .w_full()
            .h(px(44.))
            .px(px(15.))
            .flex()
            .items_center()
            .child(surface(16., move |_, window| {
                (theme.card_high, mix(clear(theme.accent), theme.accent, focus.is_focused(window) as u8 as f32))
            }))
            .child(div().relative().flex_1().min_w_0().child(field.clone()))
            .on_click(move |_, window, cx| field.focus_handle(cx).focus(window, cx))
            .into_any_element()
    }

    fn buttons(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let left = |label: &'static str| button(label, false, &self.focus[0], theme).flex_1();
        let right = |label: &'static str| button(label, true, &self.focus[1], theme).flex_1();
        let back = listen(cx, Self::back);
        let on = listen(cx, Self::go_on);
        let row = div().w_full().flex().gap(px(8.));
        match &self.step {
            Step::Ours => {
                let copy = left("Copy a link for them").opacity(if self.code.is_some() { 1. } else { 0.5 });
                row.child(copy.on_click(listen(cx, |this, _, cx| this.copy(cx))))
            },
            Step::Theirs(it) if it.known => row.child(left("Back").on_click(back)).child(right("Open chat").on_click(on)),
            Step::Theirs(it) | Step::Unreachable(it) if it.is_over() => row.child(left("Back").on_click(back)),
            Step::Theirs(it) => row.child(left("Not now").on_click(back)).child(right(if it.card { "Message" } else { "Add" }).on_click(on)),
            Step::Connecting(_) => row.child(left("Back").on_click(back)),
            Step::Unreachable(_) => row.child(left("Back").on_click(back)).child(right("Try again").on_click(on)),
            Step::Added { .. } => row.child(right("Open chat").on_click(on)),
        }
    }
}

fn online(cx: &App) -> bool {
    matches!(Session::get(cx).read(cx), Session::Running(ConnectionState::Connected | ConnectionState::Syncing))
}

/// Not for the second click of two: another button is there by then.
fn listen(
    cx: &mut Context<AddSomeone>, act: fn(&mut AddSomeone, &mut Window, &mut Context<AddSomeone>),
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    cx.listener(move |this, event: &ClickEvent, window, cx| {
        if event.click_count() < 2 {
            act(this, window, cx);
        }
    })
}

impl Render for AddSomeone {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dt = frame_time(self.drawn, cx);
        self.qr.show(self.face());
        let moving = self.qr.step(dt, cx.reduce_motion());
        self.drawn = moving.then(|| cx.background_executor().now());
        if moving {
            window.request_animation_frame();
        }
        let theme = Theme::of(window);
        let side = (f32::from(window.viewport_size().height) - 260.).clamp(200., 264.);
        let (title, text, bad) = self.words(cx);
        let writing = matches!(self.step, Step::Ours | Step::Theirs(_));
        div()
            .id("add-someone")
            .role(Role::Dialog)
            .aria_label(title.clone())
            .aria_description(text.clone())
            .track_focus(&self.focus[2])
            .on_action(cx.listener(|this, _: &FocusNext, window, cx| this.next(false, window, cx)))
            .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| this.next(true, window, cx)))
            .relative()
            .w(px(324.))
            .p(px(14.))
            .flex()
            .flex_col()
            .items_center()
            .child(self.plate(side, cx))
            .child(
                div()
                    .mt(px(12.))
                    .max_w_full()
                    .truncate()
                    .text_size(px(17.))
                    .line_height(px(24.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(div().max_w_full().truncate().text_size(px(13.)).text_color(if bad { theme.danger } else { theme.muted }).child(text))
            // The place stays, so nothing jumps.
            .child(div().mt(px(12.)).w_full().h(px(44.)).children(writing.then(|| self.field(theme, cx))))
            .child(self.buttons(theme, cx).mt(px(8.)))
    }
}
