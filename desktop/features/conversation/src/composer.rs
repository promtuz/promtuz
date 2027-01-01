//! Where messages are written, and the button that goes to the newest one.

use std::time::Duration;
use std::time::Instant;

use gpui::App;
use gpui::Bounds;
use gpui::ClickEvent;
use gpui::Div;
use gpui::MouseButton;
use gpui::ScrollHandle;
use gpui::canvas;
use gpui::size;
use gpui::svg;
use session::kept::FACES;
use session::kept::SEND_WITH;
use session::outbox::Quality;
use ui::button;
use ui::clear;
use ui::icon;
use ui::mix;

use super::*;
use crate::suggest::face;
use crate::attach::Attached;
use crate::attach::STRIP;
use crate::bubble::PAD;
use crate::bubble::font_size;
use crate::bubble::line as stroke;
use crate::bubble::row_height;
use crate::embed::Link;
use crate::message::UNTIL;
use crate::record::Take;
use crate::suggest::Suggest;

/// Around the text, and below the box.
const INSET: (f32, f32) = (14., 10.);
/// Where the text begins, after the paperclip.
const LEFT: f32 = 44.;
const BELOW: f32 = 12.;
/// The box's height when it asks about a message request.
const ASKS: f32 = 84.;
pub const ABOVE: f32 = 8.;
const ROWS: usize = 9;
pub const BUTTON: f32 = 32.;

/// What is above the text while a message is answered or edited.
pub const BANNER: f32 = 44.;
/// Core forgets that we type unless it is told again.
const REMIND: Duration = Duration::from_secs(4);

pub struct Composer {
    pub field:  Entity<TextField>,
    text:       SharedString,
    /// The last one didn't go out.
    failed:     bool,
    /// Something else that went wrong.
    other:      Option<&'static str>,
    /// What says so, coming and going.
    why:        Motion,
    /// Whether the window is the one in use.
    pub active: bool,
    pub tall:       Option<Motion>,
    /// 1 when there is something to send.
    pub full:   Motion,
    /// Swings to 0 after something failed.
    shake:      Motion,
    /// When the others were last told that we type.
    told:       Option<Instant>,
    pub about:  Option<About>,
    /// The last one, while its banner closes.
    banner:     Option<About>,
    pub open:   Motion,
    /// What was written before a message was edited, and which one it answers.
    pub before: (SharedString, Option<About>),
    idle:       Option<Task<()>>,
    /// What goes along, above the text.
    pub attached: Vec<Attached>,
    pub quality:  Quality,
    pub scroll:   ScrollHandle,
    pub strip:    Motion,
    /// How many times files are still being looked at, and whether they are sent right after.
    pub looking:  usize,
    pub waits:    bool,
    /// Whether photos are there, go in high quality, or as files.
    pub photos:   Motion,
    pub high:     Motion,
    pub as_files: Motion,
    /// 1 while it asks what to do with a message request, and the buttons that say so.
    pub asks: Motion,
    pub answers: [FocusHandle; 3],
    /// The paper plane flies off when something is sent.
    launch:   Motion,
    /// The voice message that is recorded, and 1 while it is.
    pub take:   Option<Take>,
    pub taking: Motion,
    pub suggest: Option<Suggest>,
    /// The link that is written, what is known of links here, and the search for this one.
    pub link:   Option<String>,
    pub links:  HashMap<String, Option<Link>>,
    pub search: Option<Task<()>>,
    /// The one that is shown, also while it goes.
    pub linked: Option<Link>,
    pub link_open: Motion,
    /// Where the `:` is that Escape closed it at.
    pub shut:   Option<usize>,
}

impl Composer {
    pub fn new(
        draft: SharedString, about: Option<About>, before: (SharedString, Option<About>), window: &mut Frame,
        cx: &mut Context<Conversation>,
    ) -> Self {
        let field = cx.new(|cx| {
            let mut field = TextField::new("Message", long::DRAFT_LIMIT, window, cx).rows(ROWS).reject_overflow();
            field.set_text(draft.clone(), cx);
            field.deselect(cx);
            field
        });
        cx.observe_in(&field, window, |this, field, window, cx| {
            if field.read(cx).has_selection() {
                this.selected = None;
            }
            let text = field.read(cx).text().clone();
            this.suggest(&this.composer.text.clone(), window, cx);
            this.look_up(cx);
            if this.composer.text != text {
                this.composer.text = text;
                this.composer.failed = false;
                this.typed(cx);
                // It may have been typed over the list of chats.
                this.focus(window, cx);
            }
            cx.notify();
        })
        .detach();
        cx.subscribe_in(&field, window, |this, _, _: &ui::Overflow, window, cx| {
            this.length_dialog(
                "Text not inserted",
                "A draft can contain up to 160,000 characters. Try a smaller selection or attach a text file.",
                None,
                window,
                cx,
            );
        })
        .detach();
        cx.subscribe_in(&field, window, |this, _, event: &FieldEvent, window, cx| match event {
            FieldEvent::Submit => this.send(window, cx),
            FieldEvent::Cancel => this.cancel(cx),
            FieldEvent::Paste(item) => this.paste(item, window, cx),
        })
        .detach();
        Self {
            field,
            text: draft,
            failed: false,
            other: None,
            why: Motion::snappy(0., 0.3),
            active: true,
            tall: None,
            full: Motion::snappy(0., 0.3),
            shake: Motion::shaky(0.),
            told: None,
            banner: about.clone(),
            open: Motion::smooth(about.is_some() as u8 as f32, 0.3),
            about,
            before,
            idle: None,
            attached: vec![],
            quality: Quality::preferred(),
            scroll: ScrollHandle::new(),
            strip: Motion::smooth(0., 0.3),
            looking: 0,
            waits: false,
            photos: Motion::snappy(0., 0.3),
            high: Motion::snappy(0., 0.3),
            as_files: Motion::snappy(0., 0.3),
            asks: Motion::snappy(0., 0.3),
            answers: [0; 3].map(|_| cx.focus_handle().tab_stop(true)),
            launch: Motion::smooth(1., 0.55),
            take: None,
            taking: Motion::smooth(0., 0.3),
            suggest: None,
            link: None,
            links: HashMap::new(),
            search: None,
            linked: None,
            link_open: Motion::smooth(0., 0.3),
            shut: None,
        }
    }

    /// The box's height with what is below it.
    pub fn space(&self) -> f32 {
        self.tall.as_ref().map_or(row_height() + 2. * INSET.1, Motion::get) + self.lift() + BELOW + ABOVE
    }

    /// Says that the last one didn't go out.
    pub fn fail(&mut self, other: Option<&'static str>) {
        (self.failed, self.other) = (true, other);
        self.shake.jump(9.);
    }

    pub fn fly(&mut self) {
        self.launch.jump(0.);
    }

    /// The height of what is above the text.
    fn lift(&self) -> f32 {
        self.open.get() * BANNER + self.strip.get() * STRIP + self.link_open.get() * BANNER
    }

    pub fn step(&mut self, column: f32, closed: bool, request: bool, dt: f32, window: &Frame, cx: &Context<Conversation>) -> bool {
        let width = px(column - LEFT - INSET.0 - 2. * BUTTON - if self.has_photos() { BUTTON } else { 0. });
        let rows = if closed { 1 } else { self.field.read(cx).rows_in(width, px(font_size()), window) };
        let needs = if request { ASKS } else { rows as f32 * row_height() + 2. * INSET.1 };
        let mut moving = self.tall.get_or_insert_with(|| Motion::smooth(needs, 0.3)).step(needs, dt);
        moving |= self.full.step((self.has_items() || !self.text.trim().is_empty()) as u8 as f32, dt);
        moving |= self.strip.step(self.has_items() as u8 as f32, dt);
        moving |= self.launch.step(1., dt);
        let link = self.link.as_ref().and_then(|link| self.links.get(link)?.clone());
        moving |= self.link_open.step(link.is_some() as u8 as f32, dt);
        self.linked = link.or(self.linked.take()).filter(|_| self.link_open.get() > 0.01 || moving);
        if closed && let Some(take) = &mut self.take {
            take.rest();
        }
        moving |= self.take.as_mut().is_some_and(|it| it.step(dt));
        moving |= self.taking.step(self.take.as_ref().is_some_and(Take::here) as u8 as f32, dt);
        self.take.take_if(|it| !it.here() && self.taking.get() < 0.01);
        moving |= self.asks.step(request as u8 as f32, dt);
        moving |= self.photos.step(self.has_photos() as u8 as f32, dt);
        moving |= self.high.step((self.quality == Quality::High) as u8 as f32, dt);
        moving |= self.as_files.step((self.quality == Quality::File) as u8 as f32, dt);
        moving |= self.open.step(self.about.is_some() as u8 as f32, dt);
        moving |= self.why.step(self.failed as u8 as f32, dt);
        moving | self.shake.step(0., dt)
    }
}

/// The button that takes away what is above the text.
pub fn cross(id: &'static str, label: &'static str, theme: Theme) -> gpui::Stateful<Div> {
    let close = canvas(|_, _, _| (), move |bounds, _, window, _| {
        let at = bounds.center() - point(px(5.), px(5.));
        stroke(&[(0.5, 0.5), (9.5, 9.5)], 1., at, theme.muted, window);
        stroke(&[(9.5, 0.5), (0.5, 9.5)], 1., at, theme.muted, window);
    });
    let high = theme.card_high;
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .relative()
        .flex_none()
        .size(px(28.))
        .cursor_pointer()
        .hover(|style| style)
        .child(surface(10., move |over, _| (if over { high } else { clear(high) }, clear(high))))
        .child(close.absolute().size_full())
        .on_mouse_down(MouseButton::Left, stay)
}

impl Conversation {
    fn length_dialog(
        &self, title: impl Into<SharedString>, body: impl Into<SharedString>, parts: Option<usize>, window: &mut Frame,
        cx: &mut Context<Self>,
    ) {
        let mut choices = vec![ui::Choice::new("Back to draft", |_, _| {})];
        if let Some(count) = parts {
            let screen = cx.weak_entity();
            let text = self.composer.text.clone();
            let reply = self.composer.about.as_ref().map(|it| it.dispatch.clone());
            choices.push(ui::Choice::new(format!("Send {count} messages"), move |_, cx| {
                screen
                    .update(cx, |this, cx| {
                        if !this.left
                            && this.composer.text == text
                            && !this.composer.has_items()
                            && this.composer.looking == 0
                            && !this.records()
                            && !this.composer.about.as_ref().is_some_and(|it| it.edit)
                            && this.composer.about.as_ref().map(|it| &it.dispatch) == reply.as_ref()
                        {
                            this.send_ready(cx);
                        }
                    })
                    .ok();
            }));
        }
        let dialog = cx.new(|cx| Popup::dialog(title, body, choices, window, cx));
        cx.emit(Event::Open(dialog));
    }

    pub(crate) fn send(&mut self, window: &mut Frame, cx: &mut Context<Self>) {
        let text = self.composer.text.trim();
        let count = text.chars().count();
        if self.records() || count <= long::LIMIT {
            let edits = self.composer.about.as_ref().is_some_and(|it| it.edit);
            let may = FACES.is_on() && !edits && !self.records() && self.composer.looking == 0;
            if let Some((range, emoji)) = face(&self.composer.text).filter(|_| may) {
                self.composer.text = [&self.composer.text[..range.start], emoji].concat().into();
            }
            return self.send_ready(cx);
        }
        let count = format!("{},{:03}", count / 1000, count % 1000);
        let limit = format!("Your message has {count} characters. Each message can have up to 16,000.");
        let reply = self.composer.about.as_ref();
        let (title, action) = if reply.is_some_and(|it| it.edit) {
            ("Edit too long", "Shorten the edit or send it as a new message.")
        } else if self.composer.has_items() || self.composer.looking > 0 {
            ("Caption too long", "Shorten the caption or send the text separately.")
        } else if let Some(parts) = long::split(text) {
            let count = parts.len();
            let note = if reply.is_some() { " Only the first message will quote the original." } else { "" };
            return self.length_dialog(format!("Split into {count} messages?"), format!("{limit}{note}"), Some(count), window, cx);
        } else {
            ("Message too long", "Shorten the text or attach it as a file.")
        };
        self.length_dialog(title, format!("{limit} {action}"), None, window, cx);
    }

    fn send_ready(&mut self, cx: &mut Context<Self>) {
        // Where the message starts its flight.
        let space = self.composer.space();
        let lift = self.composer.lift();
        let top = self.size.1 - space + ABOVE + lift;
        let corner = point(px(LEFT - PAD.0), px(top + INSET.1 - PAD.1));
        let wide = size(px(self.column - 2. * BUTTON - LEFT + INSET.0), px(space - lift - ABOVE - BELOW - 2. * (INSET.1 - PAD.1)));
        let place = Bounds::new(corner, wide);
        if self.records() {
            return self.send_take(place, cx);
        }
        let text = self.composer.text.clone();
        if text.trim().is_empty() && !self.composer.has_items() {
            return;
        }
        let about = self.composer.about.clone();
        if let Some(edited) = about.as_ref().filter(|about| about.edit) {
            if text.trim() != edited.text.trim() && !text.trim().is_empty() {
                self.jobs.try_send(Job::Send((text, about.clone(), vec![]), None, None)).ok();
            }
            self.stop_typing(cx);
            return self.end_about(cx);
        }
        if self.composer.looking > 0 {
            self.composer.waits = true;
            return;
        }
        self.lift_off();
        self.composer.fly();
        let items = self.composer.items();
        let look = self.composer.take_link();
        self.composer.attached.clear();
        self.jobs.try_send(Job::Send((text, about, items), Some(From { bounds: place, field: true, turn: self.turn }), look)).ok();
        self.stop_typing(cx);
        self.put(SharedString::default(), cx);
        self.composer.about = None;
    }

    /// Answers a message, or edits it.
    pub(crate) fn begin(&mut self, about: About, window: &mut Frame, cx: &mut Context<Self>) {
        let editing = self.composer.about.as_ref().is_some_and(|it| it.edit);
        match (editing, about.edit) {
            (false, true) => self.composer.before = (self.composer.text.clone(), self.composer.about.take()),
            (true, false) => self.end_about(cx),
            _ => {},
        }
        if about.edit && self.composer.about.as_ref().is_none_or(|it| !it.edit || it.id != about.id) {
            self.stop_typing(cx);
            self.put(about.text.clone(), cx);
        }
        self.set_about(Some(about));
        self.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn set_about(&mut self, about: Option<About>) {
        if about.is_some() {
            self.composer.banner.clone_from(&about);
        }
        self.composer.about = about;
    }

    /// What was written before an edit comes back.
    pub(crate) fn end_about(&mut self, cx: &mut Context<Self>) {
        if self.composer.about.take().is_some_and(|about| about.edit) {
            let (text, about) = std::mem::take(&mut self.composer.before);
            self.put(text, cx);
            self.set_about(about);
        }
        cx.notify();
    }

    /// The message is gone, but not what was written about it.
    pub(crate) fn drop_about(&mut self, cx: &mut Context<Self>) {
        let text = self.composer.text.clone();
        let old = self.composer.about.as_ref().is_some_and(|about| about.edit && about.text == text);
        self.end_about(cx);
        if !old && self.composer.text != text {
            let text = [&*self.composer.text, &*text].join("\n").trim().to_string();
            self.put(text.into(), cx);
        }
    }

    /// Escape.
    pub(crate) fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.end_picks(cx) || self.rest_take() {
            return;
        }
        if self.composer.about.is_some() {
            self.end_about(cx);
        } else if !self.close_find(cx) {
            cx.emit(Event::Leave);
        }
    }

    /// Changes what is written, which isn't typing.
    fn put(&mut self, text: SharedString, cx: &mut Context<Self>) {
        self.composer.text = text.clone();
        self.composer.failed = false;
        self.composer.field.update(cx, |field, cx| {
            field.set_text(text, cx);
            field.deselect(cx);
        });
    }

    /// Gives back what couldn't be sent, above what was written since.
    pub(crate) fn give_back(&mut self, (text, about, items): Draft, cx: &mut Context<Self>) {
        self.put_items(items, cx);
        let edits = |about: &Option<About>| about.as_ref().is_some_and(|about| about.edit);
        let above = |old: &str| SharedString::from([&*text, old].join("\n").trim_end().to_string());
        if edits(&self.composer.about) {
            // It waits below the edit that goes on.
            let (old, answers) = std::mem::take(&mut self.composer.before);
            self.composer.before = (above(&old), answers.or(about.filter(|about| !about.edit)));
        } else if edits(&about) {
            self.composer.before = (self.composer.text.clone(), self.composer.about.take());
            self.put(text, cx);
            self.set_about(about);
        } else {
            self.put(above(&self.composer.text), cx);
            let about = self.composer.about.take().or(about);
            self.set_about(about);
        }
        self.composer.fail(None);
    }

    /// Tells the others, and again while it goes on.
    fn typed(&mut self, cx: &mut Context<Self>) {
        if self.composer.text.trim().is_empty() {
            return self.stop_typing(cx);
        }
        let now = cx.background_executor().now();
        if self.composer.told.is_none_or(|told| now - told > REMIND) {
            self.composer.told = Some(now);
            self.tell(ACTIVITY_TYPING, cx);
        }
        self.composer.idle = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TYPING).await;
            this.update(cx, |this, cx| this.stop_typing(cx)).ok();
        }));
    }

    pub(crate) fn stop_typing(&mut self, cx: &mut Context<Self>) {
        self.composer.idle = None;
        if self.composer.told.take().is_some() {
            self.tell(0, cx);
        }
    }

    fn tell(&self, bits: u16, cx: &mut Context<Self>) {
        let chat = self.chat.clone();
        cx.background_spawn(async move { messaging::set_activity(chat, bits) }).detach();
    }

    pub(crate) fn write_bar(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let composer = &self.composer;
        let space = composer.space();
        let (card, edge, why) = (theme.card, theme.divider, composer.why.get().clamp(0., 1.));
        let tall = space - ABOVE - BELOW;
        let back = surface(tall.min(40.) / 2.4, move |_, _| (card, mix(edge, theme.danger, why)));
        let bar = div().absolute().left_0().bottom(px(BELOW)).w_full().h(px(tall)).child(back);
        let bar = match self.closed {
            Some(_) if self.request => bar,
            Some(why) => bar.child(div().relative().size_full().flex().items_center().justify_center().text_color(theme.muted).child(why)),
            None => {
                // It waits until what was written has left.
                let caption = composer.has_items();
                let hint = if caption { composer.strip.get() } else { 1. - composer.full.get() - composer.asks.get() }.clamp(0., 1.);
                let written = (1. - composer.taking.get() * 2.).clamp(0., 1.);
                let hint = div().absolute().text_color(theme.muted).opacity(hint).child(if caption { "Add a caption" } else { "Message" });
                let field = div()
                    .absolute()
                    .left(px(LEFT))
                    .right(px(INSET.0 + 2. * BUTTON + if composer.has_photos() { BUTTON } else { 0. }))
                    .top(px(INSET.1 + composer.lift()))
                    .bottom(px(INSET.1))
                    .overflow_hidden()
                    .when(composer.text.is_empty(), |field| field.child(hint))
                    .child(composer.field.clone());
                let field = self.suggest_keys(field, cx).when(SEND_WITH.is_on(), |field| {
                    field.capture_action(cx.listener(|this, _: &ui::Submit, _, cx| {
                        cx.stop_propagation();
                        this.composer.field.update(cx, |field, cx| field.insert("\n", cx));
                    }))
                });
                bar.cursor_text()
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| {
                        this.selected = None;
                        this.focus(window, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                    }))
                    .children(self.banner(theme, cx))
                    .children(self.strip(theme, cx))
                    .children(self.link_strip(theme, cx))
                    .when(written > 0., |bar| {
                        let all = div().absolute().size_full().opacity(written).child(field).child(self.clip_button(theme, cx));
                        bar.child(all.children(self.quality_button(theme, cx)).child(self.smile_button(theme, cx)))
                    })
                    .children(self.take_strip(theme, cx))
                    .children(self.mic_button(theme, cx))
                    .child(self.send_button(theme, cx))
                    .children(self.plane(theme))
            },
        };
        let bar = bar.children((composer.asks.get() > 0.01).then(|| self.request_answers(theme, cx)));
        let shake = composer.shake.get();
        // Nothing shows through below the box.
        let floor = div().absolute().left(px(-self.left() - shake)).w(px(self.size.0)).bottom_0().h(px(BELOW + tall / 2.));
        let editing = composer.about.as_ref().is_some_and(|about| about.edit);
        let why = (why > 0.).then(|| {
            let text = div().relative().text_size(px(12.)).line_height(px(16.)).text_color(theme.danger);
            let pill = div().relative().px(px(11.)).py(px(4.)).child(surface(12., move |_, _| (card, edge)));
            let said = composer.other.unwrap_or(if editing { "Couldn't save the changes. Try again." } else { "Couldn't send. Try again." });
            let pill = pill.child(text.child(said));
            div().absolute().left_0().right_0().bottom(px(space + 2. - (1. - why) * 10.)).flex().justify_center().opacity(why).child(pill)
        });
        div()
            .absolute()
            .left(px(self.left() + shake))
            .bottom_0()
            .w(px(self.column))
            .h(px(space + 60.))
            .child(floor.bg(theme.wallpaper))
            .child(bar)
            .children(why)
            .children(self.suggested(theme, cx).filter(|_| self.closed.is_none()))
            .children((self.down.get() > 0.01).then(|| self.down_button(theme, cx)))
    }

    fn request_answers(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let answers = [("Block", Answer::Block), ("Delete", Answer::Delete), ("Accept", Answer::Accept)];
        let buttons = answers.into_iter().zip(&self.composer.answers).enumerate().map(|(i, ((label, answer), focus))| {
            button(label, i == 2, focus, theme)
                .h(px(36.))
                .flex_1()
                .min_w_0()
                .px(px(6.))
                .on_click(cx.listener(move |this, _, _, cx| {
                    // It fades out after the answer.
                    if this.request {
                        cx.emit(Event::Answer(answer));
                    }
                }))
        });
        div()
            .absolute()
            .left_0()
            .right_0()
            .top(px(10.))
            .px(px(INSET.1))
            .opacity(self.composer.asks.get().clamp(0., 1.))
            .child(div().h(px(20.)).truncate().text_center().text_size(px(13.)).text_color(theme.muted).child(UNTIL))
            .child(div().mt(px(8.)).w_full().max_w(px(380.)).mx_auto().flex().gap(px(8.)).children(buttons))
    }

    /// Which message is answered or edited. A click goes to it.
    fn banner(&self, theme: Theme, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let shown = self.composer.open.get();
        let about = self.composer.banner.as_ref().filter(|_| shown > 0.01)?;
        let id = about.id.clone();
        let title = if about.edit { "Edit message".into() } else { SharedString::from(format!("Reply to {}", about.name)) };
        let line = |text: SharedString| div().w_full().truncate().line_height(px(16.)).text_size(px(12.5)).child(text);
        let close = cross("end", "Cancel", theme).on_click(cx.listener(|this, _, _, cx| {
            cx.stop_propagation();
            this.end_about(cx);
        }));
        let words = div()
            .flex_1()
            .min_w_0()
            .child(line(title).text_color(theme.accent).font_weight(gpui::FontWeight::SEMIBOLD))
            .child(line(one_line(&about.text).into()).text_color(theme.muted));
        let banner = div()
            .id("about")
            .absolute()
            .top(px(8. - (1. - shown) * 12.))
            .left(px(INSET.0))
            .right(px(8.))
            .h(px(BANNER - 8.))
            .flex()
            .items_center()
            .gap(px(9.))
            .opacity(shown.clamp(0., 1.))
            .cursor_pointer()
            .child(div().flex_none().w(px(2.5)).h(px(28.)).rounded(px(1.25)).bg(theme.accent))
            .child(words)
            .child(close)
            .on_mouse_down(MouseButton::Left, stay)
            .on_click(cx.listener(move |this, _, _, cx| this.jump(id.clone(), cx)));
        Some(div().absolute().top_0().left_0().right_0().h(px(shown * BANNER + 4.)).overflow_hidden().child(banner))
    }

    /// In the corner, until the send button needs it.
    fn smile_button(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let high = theme.card_high;
        div()
            .id("emoji")
            .role(Role::Button)
            .aria_label("Emoji")
            .absolute()
            .right(px(4. + BUTTON * if platform::Mic::HERE { 1. } else { self.composer.full.get().max(0.) }))
            .bottom(px(4.))
            .size(px(BUTTON))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|style| style)
            .child(surface(BUTTON / 2.6, move |over, _| (if over { high } else { clear(high) }, clear(high))))
            .child(svg().relative().path(icon::chat::outlined::SMILE).size(px(20.)).text_color(theme.muted))
            .on_mouse_down(MouseButton::Left, stay)
            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                let above = event.position() - point(px(0.), px(20.));
                this.pick_emoji(above, true, window, cx, |this, emoji, cx| this.composer.field.update(cx, |field, cx| field.insert(emoji, cx)));
            }))
    }

    /// Grows out of the corner once there is something to send.
    fn send_button(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let full = self.composer.full.get().max(self.composer.taking.get()).max(0.);
        let side = BUTTON * (0.4 + 0.6 * full);
        let place = 4. + (BUTTON - side) / 2.;
        let blue = theme.accent_fill;
        div()
            .id("send")
            .role(Role::Button)
            .aria_label("Send")
            .absolute()
            .right(px(place))
            .bottom(px(place))
            .size(px(side))
            .flex()
            .items_center()
            .justify_center()
            .opacity(full.min(1.))
            .child(surface(side / 2.6, move |over, _| {
                let fill = if over { mix(blue, gpui::rgb(0xFFFFFF), 0.12) } else { blue };
                (fill, clear(blue))
            }))
            .child(svg().relative().path(icon::chat::filled::SEND).size(px(side * 0.5)).text_color(gpui::rgb(0xFFFFFF)))
            .when(full > 0.5, |button| {
                button.cursor_pointer().hover(|style| style).on_mouse_down(MouseButton::Left, stay).on_click(cx.listener(|this, _, window, cx| this.send(window, cx)))
            })
    }

    fn plane(&self, theme: Theme) -> Option<impl IntoElement> {
        let t = self.composer.launch.get();
        // It dips before it takes off.
        let (aside, up) = (46. * t * t - 14. * (t * std::f32::consts::PI).sin(), 74. * t * t - 4. * (t * std::f32::consts::PI).sin());
        let side = BUTTON * 0.5 * (1. + 0.25 * t);
        let ink = mix(gpui::rgb(0xFFFFFF), theme.accent_fill, (t * 5.).min(1.));
        let plane = svg().path(icon::chat::filled::SEND).size(ui::half(side)).text_color(ink);
        let plane = plane.with_transformation(gpui::Transformation::rotate(gpui::radians(-0.9 * t)));
        let place = 4. + (BUTTON - side) / 2.;
        (t < 0.99).then(|| div().absolute().right(px(place - aside)).bottom(px(place + up)).opacity(((1. - t) * 1.6).clamp(0., 1.)).child(plane))
    }

    fn down_button(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.down.get();
        let (card, high, edge) = (theme.card, theme.card_high, theme.divider);
        let arrow = canvas(|_, _, _| (), move |bounds, _, window, _| {
            let at = bounds.center() - point(px(8.), px(8.));
            stroke(&[(8., 2.5), (8., 13.5)], 1., at, theme.text, window);
            stroke(&[(3., 8.8), (8., 13.5), (13., 8.8)], 1., at, theme.text, window);
        });
        let count = (self.unread > 0).then(|| {
            let fill = theme.accent_fill;
            div()
                .absolute()
                .top(px(-7.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .relative()
                        .min_w(px(18.))
                        .h(px(18.))
                        .px(px(5.))
                        .text_size(px(11.))
                        .line_height(px(18.))
                        .text_center()
                        .text_color(gpui::rgb(0xFFFFFF))
                        .child(surface(8., move |_, _| (fill, clear(fill))))
                        .child(div().relative().child(self.unread.to_string())),
                )
        });
        div()
            .id("down")
            .role(Role::Button)
            .aria_label("Newest messages")
            .absolute()
            .right_0()
            .bottom(px(self.composer.space() + 6. - (1. - t) * 24.))
            .size(px(40.))
            .opacity(t.clamp(0., 1.))
            .cursor_pointer()
            .hover(|style| style)
            .child(surface(14., move |over, _| (if over { high } else { card }, edge)))
            .child(arrow.absolute().size_full())
            .children(count)
            .on_mouse_down(MouseButton::Left, stay)
            .on_click(cx.listener(|this, _, _, cx| this.go_down(cx)))
    }
}

/// Pressing a button leaves the keyboard where it is.
pub fn stay(_: &MouseDownEvent, window: &mut Frame, cx: &mut App) {
    window.prevent_default();
    cx.stop_propagation();
}
