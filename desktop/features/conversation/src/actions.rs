//! What can be done with a message: react, answer, copy, edit, delete.

use anyhow::Context as _;
use gpui::Bounds;
use pz::data::message::Message as Stored;
use pz::data::message::STATUS_FAILED;
use ui::Choice;
use ui::Popup;
use ui::icon;
use ui::Tooltip;
use ui::clear;
use ui::mix;

use super::*;
use crate::bubble::CHIP;
use crate::picks::can_forward;

/// How long a given reaction flies.
pub const BURST: Duration = Duration::from_millis(900);
const QUICK: [&str; 6] = ["❤️", "👍", "👎", "😂", "🔥", "😢"];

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
        // ponytail: a call in core that sends the same message again would take files and forwarded ones, and keep its id.
        let again = message.sent == Some(Sent::Failed) && message.origin.is_none() && matches!(message.kind, Kind::Text | Kind::Emoji);
        if self.closed.is_none() && message.kind != Kind::Call {
            choices.extend(QUICK.map(|emoji| {
                let given = message.given.iter().any(|it| it.mine && it.emoji == emoji);
                Choice::new(emoji, act(Box::new(move |this, message, _, cx| this.react(&message, emoji.into(), cx)))).emoji(given)
            }));
            let at = event.position;
            choices.push(Choice::new("More reactions", act(Box::new(move |this, message, window, cx| {
                this.pick_emoji(at, window, cx, move |this, emoji, cx| {
                    // Taking one back is for the chip below it.
                    let message = this.message(&message.id).filter(|it| !it.given.iter().any(|it| it.mine && it.emoji == emoji));
                    if let Some(message) = message.filter(|_| this.closed.is_none()) {
                        this.react(&message, emoji.into(), cx);
                    }
                });
            }))).icon(icon::PLUS).emoji(false));
            if again {
                choices.push(Choice::new("Send again", act(Box::new(|this, message, window, cx| this.send_again(&message, window, cx)))).icon(icon::REFRESH));
            }
            choices.push(Choice::new("Reply", act(Box::new(|this, message, window, cx| this.begin(this.about(false, &message), window, cx)))).icon(icon::REPLY));
        }
        if message.says_something() {
            let part = self.part(&message.id);
            let (label, text) = if part.is_empty() { ("Copy", &*message.text) } else { ("Copy selected", &message.text[part]) };
            let text = text.to_string();
            choices.push(Choice::new(label, move |_, cx| cx.write_to_clipboard(ClipboardItem::new_string(text))).icon(icon::COPY));
        }
        let under = if let Some(Hit::Tile(i)) = self.hit(event.position, window) { message.media.get(i) } else { None };
        choices.extend(self.media_choices(&message.media, under, cx));
        if let Some(Hit::Text { link: Some(link), .. }) = self.hit(event.position, window) {
            choices.push(Choice::new("Copy link", move |_, cx| cx.write_to_clipboard(ClipboardItem::new_string(link))).icon(icon::LINK));
        }
        if self.closed.is_none() && message.editable() {
            choices.push(Choice::new("Edit", act(Box::new(|this, message, window, cx| this.begin(this.about(true, &message), window, cx)))).icon(icon::EDIT));
        }
        if can_forward(&message) {
            choices.push(Choice::new("Forward", act(Box::new(|this, message, _, cx| this.forward(vec![message], cx)))).icon(icon::FORWARD));
        }
        // Saved Messages have no `sent`.
        if message.kind != Kind::Call && message.sent.is_some_and(|sent| !matches!(sent, Sent::Waiting | Sent::Failed)) {
            choices.push(Choice::new("Info", act(Box::new(|this, message, window, cx| this.info(&message, window, cx)))).icon(icon::INFO));
        }
        choices.push(Choice::new("Select", act(Box::new(|this, message, window, cx| this.pick(&message, window, cx)))).icon(icon::CHECK_CIRCLE));
        choices.push(Choice::new("Delete", act(Box::new(|this, message, window, cx| this.ask_delete(vec![message], window, cx)))).icon(icon::TRASH).danger());
        let menu = cx.new(|cx| Popup::menu(event.position, choices, window, cx));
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
        let (chat, id) = (self.chat.clone(), message.dispatch.clone());
        let sent = cx.background_spawn(async move {
            let row = Stored::get_live(chat.as_slice().try_into()?, id.as_slice().try_into()?).context("It isn't there any more.")?.inner;
            // A late receipt can still say that it arrived.
            anyhow::ensure!(row.status == STATUS_FAILED, "This message has already been sent.");
            messaging::send_message(chat.clone(), row.content, row.reply_to)?;
            anyhow::Ok(messaging::delete_message(chat, id, false)?)
        });
        cx.spawn_in(window, async move |this, cx| {
            let sent = sent.await;
            this.update_in(cx, |this, window, cx| match sent {
                Ok(()) => this.ask(Ask::End),
                Err(error) => this.complain("Couldn't send", &error, window, cx),
            })
            .ok();
        })
        .detach();
    }

    fn react(&mut self, message: &Message, emoji: SharedString, cx: &mut Context<Self>) {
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
