//! An open chat.

mod bubble;
mod composer;
mod message;
mod stage;

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;
use std::time::Instant;

use async_channel::Receiver;
use async_channel::Sender;
use common::proto::client_rel::ACTIVITY_TYPING;
use gpui::AnyElement;
use gpui::ClipboardItem;
use gpui::Context;
use gpui::CursorStyle;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FocusHandle;
use gpui::Focusable as _;
use gpui::KeyDownEvent;
use gpui::MouseButton;
use gpui::MouseDownEvent;
use gpui::MouseMoveEvent;
use gpui::MouseUpEvent;
use gpui::Pixels;
use gpui::Point;
use gpui::Render;
use gpui::Rgba;
use gpui::Role;
use gpui::ScrollDelta;
use gpui::ScrollEvent;
use gpui::SharedString;
use gpui::Task;
use gpui::Window as Frame;
use gpui::canvas;
use gpui::div;
use gpui::point;
use gpui::prelude::*;
use gpui::px;
use pz::api::messaging;
use session::Change;
use session::Session;
use ui::FieldEvent;
use ui::Motion;
use ui::TextField;
use ui::Theme;
use ui::avatar;
use ui::frame_time;
use ui::surface;
use unicode_segmentation::UnicodeSegmentation as _;

use crate::bubble::Look;
use crate::bubble::PICTURE;
use crate::message::Ask;
pub use crate::message::Id;
use crate::message::Kind;
use crate::message::Loaded;
use crate::message::Message;
pub use crate::message::Sent;
use crate::message::Window;
use crate::message::day;
pub use crate::message::event_line;
use crate::message::load;
pub use crate::message::one_line;
pub use crate::message::words;
use crate::stage::From;
use crate::stage::LINE;
use crate::stage::Stage;

/// Wider windows leave the sides empty, so that an answer stays near its question.
const COLUMN: f32 = 820.;
const SIDES: f32 = 14.;
/// Where a message goes that was jumped to.
const SHOWN: f32 = 90.;
const TYPING: Duration = Duration::from_secs(6);
/// How long a message stays lit.
const LIT: Duration = Duration::from_millis(1600);

/// Escape, with nothing left to cancel.
pub struct Leave;

/// What a chat left behind gets back when it is opened again.
#[derive(Default)]
pub struct Kept {
    draft:  SharedString,
    window: Window,
    place:  Option<(String, f32)>,
    /// What couldn't be sent after it was left.
    unsent: Unsent,
}

type Unsent = Rc<RefCell<Vec<SharedString>>>;

enum Job {
    Show(Ask),
    Send(SharedString, From),
}

pub struct Conversation {
    pub chat:  Id,
    /// Its place on screen. Whoever shows it says so before every frame.
    pub size:  (f32, f32),
    window:    Window,
    stage:     Stage,
    jobs:      Sender<Job>,
    /// A page is on its way.
    paging:    bool,
    loaded:    bool,
    unread:    u32,
    closed:    Option<&'static str>,
    /// The newest one that core was told was seen.
    seen:      String,
    typing:    HashMap<Id, Task<()>>,
    composer:  composer::Composer,
    focus:     FocusHandle,
    /// In which message, from where to where.
    selected:  Option<(String, usize, usize)>,
    selecting: bool,
    /// The link that is pressed.
    pressed:   Option<String>,
    /// Lights up after it was jumped to, and when that was.
    lit:       Option<(String, Instant)>,
    /// The button that goes to the newest message.
    down:      Motion,
    /// The day that floats above while scrolling, and when that was.
    day:       Motion,
    scrolled:  Option<Instant>,
    came:      Motion,
    column:    f32,
    clock:     f32,
    drawn:     Option<Instant>,
    /// The place to go back to once something is loaded.
    place:     Option<(String, f32)>,
    /// Another chat is open. This one only fades out.
    left:      bool,
    unsent:    Unsent,
}

impl EventEmitter<Leave> for Conversation {}

/// What is under the pointer.
enum Hit {
    Text { id: String, index: usize, link: Option<String> },
    Quote(String),
    Bubble,
}

impl Conversation {
    pub fn new(chat: Id, kept: Option<Kept>, window: &mut Frame, cx: &mut Context<Self>) -> Self {
        let (jobs, todo) = async_channel::unbounded();
        let kept = kept.unwrap_or_default();
        let again = kept.place.is_some();
        let unsent = kept.unsent.take();
        let draft = unsent.iter().chain([&kept.draft]).map(|it| &**it).collect::<Vec<_>>().join("\n");
        jobs.try_send(Job::Show(if again { Ask::Again } else { Ask::Open(0) })).ok();
        cx.subscribe(&Session::get(cx).clone(), |this, _, change, cx| match change {
            Change::Data(tables) if tables.iter().any(|table| table != "partials") => this.ask(Ask::Again),
            Change::Data(_) => {},
            Change::Activity { chat, person, bits } if *chat == this.chat => this.activity(person, *bits, cx),
            Change::Activity { .. } => {},
        })
        .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.window.fresh = None;
                this.stop_typing(cx);
            }
            this.ask(Ask::Again);
            cx.notify();
        })
        .detach();
        let this = Self {
            chat,
            size: (0., 0.),
            window: kept.window,
            stage: Stage::default(),
            jobs,
            paging: false,
            loaded: false,
            unread: 0,
            closed: None,
            seen: String::new(),
            typing: HashMap::new(),
            composer: composer::Composer::new(draft.trim_end().to_string().into(), window, cx),
            focus: cx.focus_handle(),
            selected: None,
            selecting: false,
            pressed: None,
            lit: None,
            down: Motion::new(0., 420., 34.),
            day: Motion::new(0., 260., 32.),
            scrolled: None,
            came: Motion::new(0., 300., 34.),
            column: 0.,
            clock: 0.,
            drawn: None,
            place: kept.place,
            left: false,
            unsent: kept.unsent,
        };
        this.work(todo, cx);
        this
    }

    /// What to give `new` when this chat is opened again.
    pub fn keep(&mut self, cx: &mut Context<Self>) -> Kept {
        self.stop_typing(cx);
        self.left = true;
        self.window.fresh = None;
        let place = self.place.take().or_else(|| self.stage.place_now());
        Kept { draft: self.composer.field.read(cx).text().clone(), window: self.window.clone(), place, unsent: self.unsent.clone() }
    }

    /// The keyboard goes to the text field.
    pub fn focus(&self, window: &mut Frame, cx: &mut Context<Self>) {
        match self.closed {
            Some(_) => self.focus.focus(window, cx),
            None => self.composer.field.focus_handle(cx).focus(window, cx),
        }
    }

    /// Where what is typed goes, wherever the keyboard is.
    pub fn field(&self) -> Option<&Entity<TextField>> {
        self.closed.is_none().then_some(&self.composer.field)
    }

    /// Whether the keyboard is somewhere in here.
    pub fn is_focused(&self, window: &Frame, cx: &Context<Self>) -> bool {
        self.focus.is_focused(window) || self.composer.field.focus_handle(cx).is_focused(window)
    }

    fn ask(&self, ask: Ask) {
        self.jobs.try_send(Job::Show(ask)).ok();
    }

    /// Reads and sends one after the other, so that a message is always sent before it is read.
    /// What was sent goes out even when the chat was left right after.
    fn work(&self, todo: Receiver<Job>, cx: &mut Context<Self>) {
        let (chat, unsent) = (self.chat.clone(), self.unsent.clone());
        cx.spawn(async move |this, cx| {
            let mut calm = Instant::now();
            while let Ok(mut job) = todo.recv().await {
                // While core keeps changing things this mostly rests.
                while let Job::Show(Ask::Again) = job {
                    match todo.try_recv() {
                        Ok(next) => job = next,
                        Err(_) if Instant::now() < calm => cx.background_executor().timer(Duration::from_millis(8)).await,
                        Err(_) => break,
                    }
                }
                let start = Instant::now();
                let (mut ask, sent) = match job {
                    Job::Show(ask) => (ask, None),
                    Job::Send(text, from) => {
                        let (chat, words) = (chat.clone(), text.trim().to_string());
                        let sent = cx.background_spawn(async move { messaging::send_message(chat, words, None) }).await;
                        if sent.is_err() {
                            let here = this.update(cx, |this, cx| {
                                if !this.left {
                                    this.give_back(&text, cx);
                                }
                                !this.left
                            });
                            if !here.unwrap_or(false) {
                                unsent.borrow_mut().push(text);
                            }
                        }
                        (Ask::Again, sent.ok().map(|_| from))
                    },
                };
                let state = this.read_with(cx, |this, _| {
                    let mut window = this.window.clone();
                    window.back = this.place.is_some() || !this.stage.at_end();
                    (window, this.typing.keys().min().cloned())
                });
                let Ok((window, typing)) = state else { continue };
                if sent.is_some() && !window.at_end() {
                    ask = Ask::End;
                }
                let loaded = cx.background_spawn({
                    let (chat, ask) = (chat.clone(), ask.clone());
                    async move { load(&chat, window, ask, typing) }
                });
                let loaded = loaded.await;
                this.update(cx, |this, cx| this.show(ask, loaded, sent, cx)).ok();
                calm = Instant::now() + (start.elapsed() * 3).max(Duration::from_millis(30));
            }
        })
        .detach();
    }

    fn show(&mut self, ask: Ask, loaded: Loaded, from: Option<From>, cx: &mut Context<Self>) {
        let Loaded { messages, mut window, unread, closed } = loaded;
        let first = !std::mem::replace(&mut self.loaded, true);
        if !first {
            // It may be gone since this was asked for.
            window.fresh = self.window.fresh.take();
        }
        // What arrives while nobody looks starts below the line too.
        let newest = self.stage.rows.iter().rev().find(|row| row.message.kind != Kind::Typing).map(|row| &row.message.id);
        if let (Some(newest), false, true, None) = (newest, self.composer.active, self.window.at_end(), &window.fresh) {
            let new = |message: &&Message| message.id > *newest && !message.ours && !matches!(message.kind, Kind::Event | Kind::Typing);
            window.fresh = messages.iter().find(new).map(|message| message.id.clone());
        }
        if from.is_some() {
            window.fresh = None;
        }
        let height = self.height();
        let moved = ask == Ask::Again && !first;
        self.stage.set(messages, window.fresh.as_deref(), moved, from);
        match &ask {
            Ask::Open(_) => {
                if let Some(fresh) = &window.fresh {
                    self.stage.show(fresh, SHOWN, None);
                }
            },
            // Of several pictures sent together only the first one has a row.
            Ask::To(id) => {
                let row = self.stage.rows.iter().rev().find(|row| row.message.id <= *id);
                if let Some(id) = row.map(|row| row.message.id.clone()) {
                    self.jump(id, cx);
                }
            },
            Ask::End => self.stage.glide_to_end(height),
            Ask::Again if from.is_some() => self.stage.glide_to_end(height),
            _ => {},
        }
        if let Some((id, hang)) = self.place.take() {
            self.stage.resume(&id, hang);
        }
        self.window = window;
        self.unread = unread;
        self.closed = closed;
        self.paging &= !matches!(ask, Ask::Older | Ask::Newer);
        cx.notify();
    }

    fn activity(&mut self, person: &[u8], bits: u16, cx: &mut Context<Self>) {
        let was = self.typing.keys().min().cloned();
        if bits & ACTIVITY_TYPING == 0 {
            self.typing.remove(person);
        } else {
            let over = person.to_vec();
            let task = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(TYPING).await;
                this.update(cx, |this, cx| this.activity(&over, 0, cx)).ok();
            });
            self.typing.insert(person.to_vec(), task);
        }
        if was.as_ref() != self.typing.keys().min() {
            self.ask(Ask::Again);
        }
    }

    /// Where the messages end and the text field begins.
    fn height(&self) -> f32 {
        (self.size.1 - self.composer.space()).max(1.)
    }

    /// The left of the messages, from the left of the screen this fills.
    fn left(&self) -> f32 {
        (self.size.0 - self.column) / 2.
    }

    fn jump(&mut self, id: String, cx: &mut Context<Self>) {
        match self.stage.rows.iter().any(|row| row.message.id == id) {
            true => {
                self.stage.show(&id, SHOWN, Some(self.height()));
                self.lit = Some((id, cx.background_executor().now()));
            },
            false => self.ask(Ask::To(id)),
        }
        cx.notify();
    }

    fn go_down(&mut self, cx: &mut Context<Self>) {
        match self.window.at_end() {
            true => self.stage.glide_to_end(self.height()),
            false => self.ask(Ask::End),
        }
        cx.notify();
    }

    fn wheel(&mut self, event: &ScrollEvent, _: &mut Frame, cx: &mut Context<Self>) {
        match event.delta {
            ScrollDelta::Pixels(by) => self.stage.scroll(by.y.into()),
            ScrollDelta::Lines(by) => self.stage.glide(by.y * 48.),
        }
        self.scrolled = Some(cx.background_executor().now());
        cx.notify();
    }

    fn key(&mut self, event: &KeyDownEvent, _: &mut Frame, cx: &mut Context<Self>) {
        let page = self.height() * 0.85;
        match event.keystroke.key.as_str() {
            "pageup" => self.stage.glide(page),
            "pagedown" => self.stage.glide(-page),
            "end" => self.go_down(cx),
            "escape" => cx.emit(Leave),
            _ => return,
        }
        self.scrolled = Some(cx.background_executor().now());
        cx.stop_propagation();
        cx.notify();
    }

    /// From the top left of the messages.
    fn local(&self, at: Point<Pixels>, window: &Frame) -> Point<Pixels> {
        let view = window.viewport_size();
        at - point(view.width - px(self.size.0 - self.left()), view.height - px(self.size.1))
    }

    /// `None` over the text field too, which covers the messages below it.
    fn hit(&self, at: Point<Pixels>, window: &Frame) -> Option<Hit> {
        let at = self.local(at, window);
        if self.left || at.y > px(self.height() + composer::ABOVE) {
            return None;
        }
        let (row, bounds) = self.stage.placed.iter().find_map(|(i, y)| {
            let row = self.stage.rows.get(*i).filter(|row| !row.leaving)?;
            Some((row, row.bounds(*y))).filter(|(_, bounds)| bounds.contains(&at))
        })?;
        let (laid, at) = (row.laid.as_ref()?, at - bounds.origin);
        if let Some(id) = row.message.quote.as_ref().filter(|_| laid.quote().is_some_and(|it| it.contains(&at))) {
            return Some(id.id.clone().map_or(Hit::Bubble, Hit::Quote));
        }
        if matches!(row.message.kind, Kind::Event | Kind::Typing) {
            return Some(Hit::Bubble);
        }
        let under = laid.text.under(at - laid.at);
        let link = under.and_then(|index| row.message.links.iter().find(|(range, _)| range.contains(&index)));
        let link = link.map(|(_, link)| link.clone());
        Some(Hit::Text { id: row.message.id.clone(), index: laid.text.index_at(at - laid.at), link })
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Frame, cx: &mut Context<Self>) {
        if self.left {
            return;
        }
        self.focus(window, cx);
        window.prevent_default();
        self.composer.field.update(cx, |field, cx| field.deselect(cx));
        (self.selected, self.pressed) = (None, None);
        cx.notify();
        match self.hit(event.position, window) {
            Some(Hit::Quote(id)) => self.jump(id, cx),
            Some(Hit::Text { id, index, link }) => {
                let text = self.text(&id);
                let word = text.split_word_bound_indices().find(|(start, word)| (*start..start + word.len()).contains(&index));
                self.selected = Some(match (event.click_count, word) {
                    (2, Some((start, word))) => (id, start, start + word.len()),
                    (3.., _) => (id, 0, text.len()),
                    _ => (id, index, index),
                });
                self.selecting = event.click_count == 1;
                self.pressed = link.filter(|_| self.selecting);
            },
            _ => {},
        }
    }

    /// A link opens when it is let go of where it was pressed, with nothing selected on the way.
    fn mouse_up(&mut self, event: &MouseUpEvent, window: &mut Frame, cx: &mut Context<Self>) {
        self.selecting = false;
        let still = self.selected.as_ref().is_some_and(|(_, from, to)| from == to);
        if let (Some(pressed), Some(Hit::Text { link: Some(link), .. }), true) = (self.pressed.take(), self.hit(event.position, window), still)
            && pressed == link
        {
            cx.open_url(&link);
        }
    }

    fn drag(&mut self, event: &MouseMoveEvent, window: &Frame, cx: &mut Context<Self>) {
        self.selecting &= event.dragging();
        let at = self.local(event.position, window);
        let Some((id, _, head)) = self.selected.as_mut().filter(|_| self.selecting) else { return };
        let row = self.stage.placed.iter().find_map(|(i, y)| Some((self.stage.rows.get(*i)?, *y)).filter(|(row, _)| row.message.id == *id));
        if let Some((row, y)) = row
            && let Some(laid) = &row.laid
        {
            *head = laid.text.index_at(at - row.bounds(y).origin - laid.at);
            cx.notify();
        }
    }

    fn text(&self, id: &str) -> SharedString {
        self.stage.rows.iter().find(|row| row.message.id == id).map(|row| row.message.text.clone()).unwrap_or_default()
    }

    /// The selected part of a message.
    fn part(&self, id: &str) -> Range<usize> {
        let part = self.selected.as_ref().filter(|(of, ..)| of == id).map(|(_, a, b)| *a.min(b)..*a.max(b));
        // The message may have been edited since.
        part.filter(|part| self.text(id).get(part.clone()).is_some()).unwrap_or_default()
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        let Some((id, ..)) = &self.selected else { return };
        let part = self.part(id);
        if !part.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.text(id)[part].to_string()));
        }
    }

    /// Asks for more messages near the ends, and tells core what was seen.
    fn follow(&mut self, window: &Frame, cx: &mut Context<Self>) {
        if !self.paging && self.loaded {
            let ask = match () {
                _ if !self.stage.down && self.stage.near_start() && !self.window.start => Some(Ask::Older),
                _ if self.stage.down && self.stage.near_end() && !self.window.at_end() => Some(Ask::Newer),
                _ => None,
            };
            if let Some(ask) = ask {
                self.paging = true;
                self.ask(ask);
            }
        }
        if !window.is_window_active() || self.left {
            return;
        }
        // Core goes by when they arrived, and one that took long isn't the lowest. At the end all are seen.
        let all = self.window.at_end() && self.stage.at_end() && self.unread > 0;
        if let Some(seen) = self.stage.lowest_seen().filter(|it| it.id > self.seen || all) {
            self.seen.clone_from(&seen.id);
            self.unread = if all { 0 } else { self.unread };
            let (chat, upto) = (self.chat.clone(), seen.dispatch.clone());
            cx.background_spawn(async move {
                if all { messaging::mark_conversation_read(chat) } else { messaging::mark_read(chat, upto) }
            })
            .detach();
        }
    }

    /// Moves everything on to this frame.
    fn step(&mut self, window: &mut Frame, cx: &mut Context<Self>) {
        let dt = frame_time(self.drawn, cx);
        let column = (self.size.0 - 2. * SIDES).clamp(1., COLUMN);
        self.column = column;
        let mut moving = self.composer.step(column, self.closed.is_some(), dt, window, cx);
        moving |= self.stage.place((column, self.height()), self.composer.space(), dt, window);
        moving |= self.loaded && self.came.step(1., dt);
        let far = self.loaded && !(self.stage.at_end() && self.window.at_end());
        let far = far && (self.stage.hang > 60. || !self.stage.at_last() || !self.window.at_end());
        moving |= self.down.step(far as u8 as f32, dt);
        let now = cx.background_executor().now();
        self.lit.take_if(|(_, at)| now - *at > LIT);
        moving |= self.lit.is_some();
        let scrolling = self.scrolled.is_some_and(|at| now - at < Duration::from_millis(1200));
        moving |= scrolling | self.day.step(scrolling as u8 as f32, dt);
        // The dots hop while they are in view.
        let dots = self.stage.placed.last().and_then(|(i, _)| self.stage.rows.get(*i)).is_some_and(|row| row.message.kind == Kind::Typing);
        if dots && self.composer.active && !cx.reduce_motion() {
            self.clock += dt;
            moving = true;
        }
        self.drawn = moving.then_some(now);
        if moving {
            window.request_animation_frame();
        }
        self.follow(window, cx);
    }

    fn row(&self, i: usize, y: f32) -> Vec<AnyElement> {
        let row = &self.stage.rows[i];
        let (Some(laid), message) = (&row.laid, &row.message) else { return vec![] };
        let come = row.come.get().clamp(0., 1.);
        let bounds = row.bounds(y);
        // The light goes out at the end.
        let lit = self.lit.as_ref().filter(|(id, _)| *id == message.id).zip(self.drawn);
        let lit = lit.map_or(0., |((_, at), now)| 1. - ((now - *at).as_secs_f32() / LIT.as_secs_f32() * 2. - 1.).clamp(0., 1.));
        let look = Look {
            laid: laid.clone(),
            near: [0, 1].map(|i: usize| row.near[i].get()),
            ticks: [0, 1, 2].map(|i: usize| row.ticks[i].get()),
            sent: message.sent,
            selected: self.part(&message.id),
            lit,
            field: if row.from.is_some_and(|from| from.field) { 1. - come } else { 0. },
            clock: self.clock,
        };
        let (back, time) = (look.clone(), look.clone());
        // One that flies takes over what is already there, so only its words may come in.
        let (all, inside) = match row.from {
            Some(from) if !row.leaving => (1., if from.field { 1. } else { come }),
            _ => (come, 1.),
        };
        // The time would lie over the words until the bubble has its size.
        let off = (bounds.size.width - px(laid.size.0)).abs() + (bounds.size.height - px(laid.size.1)).abs();
        let settled = (1. - f32::from(off) / 24.).clamp(0., 1.);
        let mut said = vec![];
        said.extend(message.from.as_ref().map(|from| from.name.to_string()));
        said.extend([message.text.to_string(), message.time.to_string()]);
        let bubble = div()
            .id(SharedString::from(message.id.clone()))
            .role(Role::ListItem)
            .aria_label(said.join(", "))
            .absolute()
            .left(bounds.left())
            .top(bounds.top())
            .w(bounds.size.width)
            .h(bounds.size.height)
            .opacity(all)
            .child(canvas(|_, _, _| (), move |bounds, _, window, _| back.paint_box(bounds, window)).absolute().size_full())
            .child(
                div().absolute().size_full().opacity(inside).child(
                    canvas(|_, _, _| (), move |bounds, _, window, cx| look.paint(bounds, window, cx)).size_full(),
                ),
            )
            .child(
                div().absolute().size_full().opacity(inside * settled).child(
                    canvas(|_, _, _| (), move |bounds, _, window, cx| time.paint_time(bounds, window, cx)).size_full(),
                ),
            );
        let mut parts = vec![bubble.into_any_element()];
        if let Some(from) = message.from.as_ref().filter(|_| !row.joined.1) {
            let top = bounds.bottom() - px(PICTURE);
            let picture = div().absolute().left_0().top(top).opacity(come).child(avatar(&from.name, &from.key, px(PICTURE)));
            parts.push(picture.into_any_element());
        }
        let mut top = y + 10.;
        if let Some(day) = &row.day {
            // The floating one takes over at the top.
            let hidden = if top < 8. { self.day.get().clamp(0., 1.) } else { 0. };
            parts.push(self.pill(day.clone(), top, come * (1. - hidden)));
            top += LINE;
        }
        let line = row.line.get().clamp(0., 1.);
        if line > 0. {
            parts.push(self.fresh(top - (1. - line) * 12., come * line));
        }
        parts
    }

    fn pill(&self, text: SharedString, top: f32, shown: f32) -> AnyElement {
        let pill = div().relative().px(px(11.)).py(px(4.)).text_size(px(12.)).line_height(px(16.)).child(
            surface(12., |_, window| {
                let theme = Theme::of(window);
                (Rgba { a: 0.92, ..theme.bubble_in }, Rgba { a: 0., ..theme.divider })
            }),
        );
        let pill = pill.child(div().relative().child(text));
        div().absolute().top(px(top)).left_0().right_0().flex().justify_center().opacity(shown).child(pill).into_any_element()
    }

    /// The line above the first unread message.
    fn fresh(&self, top: f32, shown: f32) -> AnyElement {
        let line = || {
            canvas(|_, _, _| (), |bounds, _, window, _| {
                window.paint_quad(gpui::fill(bounds, Rgba { a: 0.35, ..Theme::of(window).accent }).corner_radii(px(0.75)));
            })
            .flex_1()
            .h(px(1.5))
        };
        let accent = self.stage.rows.iter().find_map(|row| row.laid.as_ref()).map_or(gpui::rgb(0), |laid| laid.theme.accent);
        div()
            .absolute()
            .top(px(top))
            .left_0()
            .right_0()
            .h(px(24.))
            .flex()
            .items_center()
            .gap(px(10.))
            .opacity(shown)
            .text_size(px(12.))
            .text_color(accent)
            .child(line())
            .child("New messages")
            .child(line())
            .into_any_element()
    }

    /// The day of what is at the top while it scrolls, pushed away by the next one.
    fn floating_day(&self) -> Option<AnyElement> {
        let shown = self.day.get().clamp(0., 1.);
        let (first, y) = *self.stage.placed.first().filter(|_| shown > 0.)?;
        let first = self.stage.rows.get(first)?;
        if first.day.is_some() && y + 10. >= 8. || first.message.kind == Kind::Typing {
            return None;
        }
        let labels = self.stage.placed.iter().filter(|(i, _)| self.stage.rows.get(*i).is_some_and(|row| row.day.is_some()));
        let next = labels.map(|(_, y)| y + 10.).find(|y| *y >= 8.).unwrap_or(f32::INFINITY);
        Some(self.pill(day(first.message.at), (next - 30.).min(8.), shown))
    }
}

impl Render for Conversation {
    fn render(&mut self, window: &mut Frame, cx: &mut Context<Self>) -> impl IntoElement {
        self.composer.active = window.is_window_active();
        if self.closed.is_some() && self.composer.field.focus_handle(cx).is_focused(window) {
            cx.defer_in(window, |this, window, cx| this.focus.focus(window, cx));
        }
        self.step(window, cx);
        let theme = Theme::of(window);
        let cursor = match self.hit(window.mouse_position(), window) {
            _ if self.selecting => CursorStyle::IBeam,
            Some(Hit::Text { link: Some(_), .. } | Hit::Quote(_)) => CursorStyle::PointingHand,
            Some(Hit::Text { .. }) => CursorStyle::IBeam,
            _ => CursorStyle::Arrow,
        };
        // One that leaves the text field flies above it.
        let (flying, resting): (Vec<_>, Vec<_>) =
            self.stage.placed.iter().partition(|(i, _)| self.stage.rows[*i].from.is_some_and(|from| from.field));
        let [rows, flying] = [resting, flying].map(|rows| {
            let rows = rows.into_iter().flat_map(|(i, y)| self.row(i, y));
            div().absolute().top_0().left(px(self.left())).w(px(self.column)).h_full().children(rows)
        });
        let this = cx.entity();
        let dragging = self.selecting.then(|| {
            canvas(|_, _, _| (), move |_, _, window, _| {
                window.on_mouse_event(move |event: &MouseMoveEvent, _, window, cx| {
                    this.update(cx, |this, cx| this.drag(event, window, cx));
                });
            })
            .absolute()
        });
        let messages = div()
            .id("messages")
            .role(Role::List)
            .aria_label("Messages")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .cursor(cursor)
            .on_scroll(cx.listener(Self::wheel))
            .on_mouse_move(cx.listener(|_, _, _, cx| cx.notify()))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .child(rows.opacity(self.came.get().clamp(0., 1.)).children(self.floating_day()))
            .children(dragging);
        div()
            .size_full()
            .relative()
            .overflow_hidden()
            .text_size(px(bubble::TEXT))
            .line_height(px(bubble::LINE))
            .text_color(theme.text)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_action(cx.listener(|this, _: &ui::Copy, _, cx| this.copy(cx)))
            .child(messages)
            .child(self.write_bar(theme, cx))
            .child(flying)
    }
}
