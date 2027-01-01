//! What can be done with a message: react, answer, copy, edit, delete.

use gpui::Bounds;
use session::kept::DEVELOPER;
use session::kept::quick_reactions;
use ui::Choice;
use ui::Popup;
use ui::icon;
use ui::Tooltip;
use ui::clear;
use ui::mix;

use super::*;
use crate::bubble::CHIP;
use crate::media::State;
use crate::picks::can_forward;

/// How long a given reaction flies.
pub const BURST: Duration = Duration::from_millis(900);

type Act = Box<dyn FnOnce(&mut Conversation, Rc<Message>, &mut Frame, &mut Context<Conversation>)>;

/// The message that is answered or edited.
#[derive(Clone)]
pub struct About {
    pub edit:     bool,
    pub id:       String,
    pub dispatch: Id,
    pub name:     SharedString,
    /// All of it.
    pub text:     SharedString,
}

impl Conversation {
    /// The message at a place, on its bubble or beside it.
    pub(crate) fn message_at(&self, at: Point<Pixels>, window: &Frame) -> Option<&Rc<Message>> {
        let (row, _) = self.row_at(at, window)?;
        (!matches!(row.message.kind, Kind::Event | Kind::Typing)).then_some(&row.message)
    }

    pub(crate) fn about(&self, edit: bool, message: &Message) -> About {
        let name = match &message.from {
            _ if message.ours => "yourself".into(),
            Some(from) => from.name.clone(),
            None => self.name.clone(),
        };
        let text = if edit { message.text.clone() } else { one_line(&message.said()).into() };
        About { edit, id: message.id.clone(), dispatch: message.dispatch.clone(), name, text }
    }

    /// As it is now, unless it has gone.
    fn message(&self, id: &str) -> Option<Rc<Message>> {
        self.stage.rows.iter().find(|row| !row.leaving && *row.message.id == *id).map(|row| row.message.clone())
    }

    pub(crate) fn open_menu(&mut self, event: &MouseDownEvent, window: &mut Frame, cx: &mut Context<Self>) {
        let Some(message) = self.message_at(event.position, window).cloned() else { return };
        // The one that is pressed keeps the keyboard.
        window.prevent_default();
        cx.stop_propagation();
        if self.picks.on() {
            return self.picks_menu(event.position, window, cx);
        }
        self.menu_of(message, event.position, window, cx);
    }

    /// Whether the menu of a message is open.
    pub fn has_menu(&self, cx: &gpui::App) -> bool {
        self.menu.as_ref().and_then(|(_, menu)| menu.upgrade()).is_some_and(|menu| !menu.read(cx).closing)
    }

    /// Opens the menu of the last message in view, then that of the one before or after.
    pub fn step_menu(&mut self, up: bool, window: &mut Frame, cx: &mut Context<Self>) {
        let open = self.menu.take().filter(|(_, menu)| menu.upgrade().is_some_and(|menu| !menu.read(cx).closing));
        if self.picks.on() || self.left {
            return;
        }
        let rows = &self.stage.rows;
        let has = |at: &usize| !rows[*at].leaving && !matches!(rows[*at].message.kind, Kind::Event | Kind::Typing);
        let from = open.as_ref().and_then(|(id, _)| rows.iter().position(|row| row.message.id == *id));
        let next = match from {
            Some(from) if up => (0..from).rev().find(has),
            Some(from) => (from + 1..rows.len()).find(has),
            None => (0..rows.len()).rev().find(|at| has(at) && self.seen(*at).is_some()),
        };
        let Some(next) = next else {
            self.menu = open;
            return;
        };
        let (message, seen) = (rows[next].message.clone(), self.seen(next));
        let at = seen.map_or(point(px(self.column / 3.), px(SHOWN)), |it| it.bottom_left() + point(px(16.), px(-6.)));
        if seen.is_none() {
            self.stage.show(&message.id, SHOWN, Some(self.height()));
        }
        if let Some(menu) = open.and_then(|(_, menu)| menu.upgrade()) {
            menu.update(cx, |menu, cx| menu.close(window, cx));
        }
        let at = at - self.local(Point::default(), window);
        self.menu_of(message, at, window, cx);
    }

    /// Where this row is, if its end can be seen.
    fn seen(&self, at: usize) -> Option<Bounds<Pixels>> {
        let (_, y) = self.stage.placed.iter().find(|(i, _)| *i == at)?;
        Some(self.stage.rows[at].bounds(*y)).filter(|it| it.bottom() > px(24.) && it.bottom() <= px(self.height() + 1.))
    }

    /// Answers the newest message, then the one before it each time. Down past the newest answers none.
    pub(crate) fn step_reply(&mut self, up: bool, window: &mut Frame, cx: &mut Context<Self>) {
        let about = self.composer.about.as_ref();
        if self.closed.is_some() || about.is_some_and(|it| it.edit) || !self.composer.field.read(cx).text().is_empty() {
            return;
        }
        let rows = &self.stage.rows;
        let has = |at: &usize| !rows[*at].leaving && !matches!(rows[*at].message.kind, Kind::Event | Kind::Typing | Kind::Call);
        let next = match about.and_then(|it| rows.iter().position(|row| row.message.id == it.id)) {
            Some(from) if up => (0..from).rev().find(has),
            Some(from) => match (from + 1..rows.len()).find(has) {
                None => return self.end_about(cx),
                next => next,
            },
            None => (0..rows.len()).rev().find(has).filter(|_| up && self.window.at_end()),
        };
        let Some(next) = next else { return };
        let message = rows[next].message.clone();
        if self.seen(next).is_none() {
            self.stage.show(&message.id, SHOWN, Some(self.height()));
        }
        self.lit = Some((message.id.clone(), cx.background_executor().now()));
        self.begin(self.about(false, &message), window, cx);
    }

    fn menu_of(&mut self, message: Rc<Message>, at: Point<Pixels>, window: &mut Frame, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let act = |act: Act| {
            let (this, id) = (this.clone(), message.id.clone());
            move |window: &mut Frame, cx: &mut gpui::App| {
                this.update(cx, |this, cx| {
                    if let Some(message) = this.message(&id) {
                        act(this, message, window, cx);
                    }
                })
                .ok();
            }
        };
        let mut choices = vec![];
        let again = message.ours
            && message.sent == Some(Sent::Failed)
            && !message.media.iter().any(|media| media.state == State::Failed)
            && !matches!(message.kind, Kind::Event | Kind::Call | Kind::Typing);
        if self.closed.is_none() && message.kind != Kind::Call {
            choices.extend(quick_reactions().map(|emoji| {
                let given = message.given.iter().any(|it| it.mine && it.emoji == emoji);
                let name = emoji.clone();
                Choice::new(name, act(Box::new(move |this, message, _, cx| this.react(&message, emoji.into(), cx)))).emoji(given)
            }));
            choices.push(Choice::new("More reactions", act(Box::new(move |this, message, window, cx| {
                this.pick_emoji(at, false, window, cx, move |this, emoji, cx| {
                    // Taking one back is for the chip below it.
                    let message = this.message(&message.id).filter(|it| !it.given.iter().any(|it| it.mine && it.emoji == emoji));
                    if let Some(message) = message.filter(|_| this.closed.is_none()) {
                        this.react(&message, emoji.into(), cx);
                    }
                });
            }))).icon(icon::morph::outlined::PLUS).emoji(false));
            if again {
                choices.push(Choice::new("Send again", act(Box::new(|this, message, window, cx| this.send_again(&message, window, cx)))).icon(icon::actions::outlined::REFRESH));
            }
            choices.push(Choice::new("Reply", act(Box::new(|this, message, window, cx| this.begin(this.about(false, &message), window, cx)))).icon(icon::chat::outlined::REPLY));
        }
        if message.says_something() {
            let part = self.part(&message.id);
            let (label, text) = if part.is_empty() { ("Copy", &*message.text) } else { ("Copy selected", &message.text[part]) };
            let text = text.to_string();
            choices.push(Choice::new(label, move |_, cx| cx.write_to_clipboard(ClipboardItem::new_string(text))).icon(icon::actions::outlined::COPY));
        }
        let under = if let Some(Hit::Tile(i)) = self.hit(at, window) { message.media.get(i) } else { None };
        choices.extend(self.media_choices(&message.media, under, cx));
        if let Some(Hit::Text { link: Some(link), .. }) = self.hit(at, window) {
            choices.push(Choice::new("Copy link", move |_, cx| cx.write_to_clipboard(ClipboardItem::new_string(link))).icon(icon::actions::outlined::LINK));
        }
        if self.closed.is_none() && !self.records() && message.editable() {
            choices.push(Choice::new("Edit", act(Box::new(|this, message, window, cx| this.begin(this.about(true, &message), window, cx)))).icon(icon::actions::outlined::EDIT));
        }
        if can_forward(&message) {
            choices.push(Choice::new("Forward", act(Box::new(|this, message, _, cx| this.forward(vec![message], cx)))).icon(icon::chat::outlined::FORWARD));
        }
        // Saved Messages have no `sent`.
        if message.kind != Kind::Call && message.sent.is_some_and(|sent| !matches!(sent, Sent::Waiting | Sent::Failed)) {
            choices.push(Choice::new("Info", act(Box::new(|this, message, window, cx| this.info(&message, window, cx)))).icon(icon::settings::outlined::INFO));
        }
        if DEVELOPER.is_on() {
            let items = message.items.clone();
            choices.push(Choice::new("Inspect", act(Box::new(move |_, _, _, cx| cx.emit(Event::Inspect(items))))).icon(icon::actions::outlined::CODE));
        }
        choices.push(Choice::new("Select", act(Box::new(|this, message, window, cx| this.pick(&message, window, cx)))).icon(icon::actions::outlined::CHECK_CIRCLE));
        choices.push(Choice::new("Delete", act(Box::new(|this, message, window, cx| this.ask_delete(vec![message], window, cx)))).icon(icon::actions::outlined::TRASH).danger());
        let menu = cx.new(|cx| Popup::menu(at, choices, window, cx));
        self.menu = Some((message.id.clone(), menu.downgrade()));
        cx.emit(Event::Open(menu));
    }

    pub(crate) fn forward(&self, mut messages: Vec<Rc<Message>>, cx: &mut Context<Self>) {
        messages.retain(|it| can_forward(it));
        if messages.is_empty() {
            return;
        }
        let subject = match &messages[..] {
            [message] => {
                let about = self.about(false, message);
                let name = if message.ours { "You".into() } else { about.name };
                format!("{name}: {}", about.text)
            },
            _ => format!("{} messages", messages.len()),
        };
        cx.emit(Event::Forward(messages.iter().flat_map(|it| it.items.clone()).collect(), subject.into()));
    }

    pub(crate) fn ask_delete(&mut self, messages: Vec<Rc<Message>>, window: &mut Frame, cx: &mut Context<Self>) {
        let (chat, this) = (self.chat.clone(), cx.weak_entity());
        // Who can't write can't tell the others either.
        let open = self.closed.is_none();
        let one = matches!(&messages[..], [one] if one.items.len() < 2);
        let title = match &messages[..] {
            _ if one => "Delete message?".into(),
            [one] if one.media.iter().all(|it| it.is_picture()) => format!("Delete {} photos?", one.items.len()),
            [one] => format!("Delete {} files?", one.items.len()),
            all => format!("Delete {} messages?", all.len()),
        };
        // In Saved Messages there are no others, and nobody has what failed.
        let everyone = messages.iter().filter(|it| open && it.ours && it.sent.is_some_and(|sent| sent != Sent::Failed)).count();
        let text = match everyone {
            0 if one => "It will be removed from your devices.",
            0 => "They will be removed from your devices.",
            _ if one => "It will be deleted for everyone in this chat.",
            n if n == messages.len() => "They will be deleted for everyone in this chat.",
            _ => "Yours will be deleted for everyone in this chat, the others only from your devices.",
        };
        let items: Vec<_> = messages.iter().flat_map(|it| it.items.iter().map(|item| (item.clone(), open && it.ours))).collect();
        let delete = Choice::new("Delete", move |_, cx| {
            this.update(cx, |this, cx| this.end_picks(cx)).ok();
            cx.background_spawn(async move {
                for (item, all) in items {
                    if !session::outbox::cancel(&chat, &item) {
                        messaging::delete_message(chat.clone(), item, all).ok();
                    }
                }
            })
            .detach();
        });
        let choices = vec![Choice::new("Cancel", |_, _| {}), delete.danger()];
        let dialog = cx.new(|cx| Popup::dialog(title, text, choices, window, cx));
        cx.emit(Event::Open(dialog));
    }

    fn send_again(&mut self, message: &Message, window: &mut Frame, cx: &mut Context<Self>) {
        let (chat, failed) = (self.chat.clone(), message.failed.clone());
        let sent = session::run(async move {
            // One that can't go out holds none of the others back.
            let tried: Vec<_> = failed.into_iter().map(|item| messaging::retry_message(chat.clone(), item)).collect();
            tried.into_iter().collect()
        });
        cx.spawn_in(window, async move |this, cx| {
            let trouble = sent.await;
            this.update_in(cx, |this, window, cx| {
                this.ask(Ask::Again);
                if let Some(text) = trouble {
                    this.complain("Couldn't send", &anyhow::Error::msg(text), window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn react(&mut self, message: &Message, emoji: SharedString, cx: &mut Context<Self>) {
        let add = !message.given.iter().any(|it| it.mine && it.emoji == emoji);
        if add && !cx.reduce_motion() {
            self.burst = Some((message.id.clone(), emoji.clone(), cx.background_executor().now()));
        }
        let (chat, id) = (self.chat.clone(), message.dispatch.clone());
        cx.background_spawn(async move { messaging::react_message(chat, id, emoji.to_string(), add).ok() }).detach();
        cx.notify();
    }

    /// A message's reactions, and what flies out of one that was just given.
    pub(crate) fn chips(&self, row: &Row, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let (Some(laid), message) = (&row.laid, &row.message) else { return vec![] };
        let theme = laid.theme;
        let there = if row.leaving { row.come.get() * 3. - 2. } else { 1. };
        let mut parts = vec![];
        for ((it, place), (_, shown)) in message.given.iter().zip(&laid.chips).zip(&row.chips) {
            let shown = shown.get().max(0.);
            let ink = if message.ours { theme.on_bubble_out } else { theme.accent };
            let (fill, over, words) = match it.mine {
                true => (theme.accent_fill, mix(theme.accent_fill, gpui::rgb(0xFFFFFF), 0.12), gpui::rgb(0xFFFFFF)),
                false => (Rgba { a: 0.12, ..ink }, Rgba { a: 0.2, ..ink }, ink),
            };
            let bounds = Bounds::centered_at(place.center(), place.size.map(|side| side * shown));
            let count = (it.names.len() > 1).then(|| div().relative().text_size(ui::half(12. * shown)).text_color(words).child(it.names.len().to_string()));
            let who = it.names.iter().take(20).map(|name| &**name).collect::<Vec<_>>().join(", ");
            let who = if it.names.len() > 20 { format!("{who} and {} more", it.names.len() - 20) } else { who };
            let chip = div()
                .id(it.emoji.clone())
                .role(Role::Button)
                .aria_label(format!("{}, {who}", it.emoji))
                .absolute()
                .left(bounds.left())
                .top(bounds.top())
                .w(bounds.size.width)
                .h(bounds.size.height)
                .flex()
                .items_center()
                .justify_center()
                .gap(px(5.))
                .opacity(there.max(0.))
                .hover(|style| style)
                .child(surface(CHIP * shown / 2.6, move |hovered, _| (if hovered { over } else { fill }, clear(fill))))
                .child(div().relative().text_size(ui::half(14. * shown)).child(it.emoji.clone()))
                .children(count)
                .tooltip(move |_, cx| cx.new(|_| Tooltip(who.clone().into())).into())
                .when(!self.picks.on(), |chip| chip.on_mouse_down(MouseButton::Left, composer::stay));
            let (message, emoji) = (message.clone(), it.emoji.clone());
            let chip = chip.when(self.closed.is_none() && !row.leaving && !self.picks.on(), |chip| {
                chip.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| this.react(&message, emoji.clone(), cx)))
            });
            parts.push(chip.into_any_element());
        }
        let burst = self.burst.as_ref().filter(|(id, ..)| *id == message.id).zip(self.drawn);
        let at = burst.and_then(|((_, emoji, _), _)| message.given.iter().position(|it| it.emoji == *emoji));
        if let (Some(((_, emoji, since), now)), Some(place)) = (burst, at.and_then(|at| laid.chips.get(at))) {
            let t = (now.saturating_duration_since(*since).as_secs_f32() / BURST.as_secs_f32()).min(1.);
            for i in 0..7 {
                let [aside, high, late] = [0, 1, 2].map(|salt| ui::noise(i, salt));
                let t = ((t - late * 0.25) / 0.75).clamp(0., 1.);
                let side = (10. + 12. * high) * (t * 6.).min(1.);
                let (x, y) = ((i as f32 - 3. + aside - 0.5) * 16. * t.sqrt(), -(50. + 60. * high) * (1. - (1. - t).powi(2)));
                let middle = place.center() + point(px(x), px(y));
                let one = div().absolute().left(middle.x - px(side / 2.)).top(middle.y - px(side / 2.)).text_size(ui::half(side)).line_height(px(side));
                parts.push(one.opacity((1. - t) * (t * 8.).min(1.)).child(emoji.clone()).into_any_element());
            }
        }
        parts
    }

    /// The last message that can be edited.
    pub(crate) fn edit_last(&mut self, window: &mut Frame, cx: &mut Context<Self>) {
        let mut rows = self.stage.rows.iter().rev().filter(|row| !row.leaving);
        let last = rows.find(|row| row.message.editable()).map(|row| row.message.clone());
        if let Some(last) = last.filter(|_| self.window.at_end()) {
            self.begin(self.about(true, &last), window, cx);
        }
    }
}
