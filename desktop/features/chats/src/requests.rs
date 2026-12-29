//! First messages from people who aren't contacts. They have a list of their own behind a card above the chats.

use conversation::Answer;
use gpui::Stateful;
use pz::people::requests::accept_message_request;
use pz::people::requests::block_message_request;
use pz::people::requests::delete_message_request;
use ui::Choice;

use super::*;

/// Of the button back to the chats.
const BACK: f32 = 30.;

impl ChatsScreen {
    pub(crate) fn show_requests(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.list.requests != on && (!on || self.asks.0 > 0) {
            self.list.requests = on;
            self.list.set(self.list.chats.clone(), &self.query, true);
            // The new rows come in at the same places.
            self.list.gone.clear();
            self.find(cx);
            self.follow_connection(cx);
            cx.notify();
        }
    }

    pub(crate) fn see_requests(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.end_search(window, cx);
        self.unfold(window, cx);
        self.show_requests(true, cx);
        self.settle(window, cx);
    }

    /// Who they are from. Keeps the last ones while the card leaves.
    pub(crate) fn count_requests(&mut self, chats: &[Chat]) {
        let first = |name: &SharedString| name.split_whitespace().next().unwrap_or_default().to_string();
        let names: Vec<_> = chats.iter().filter(|chat| chat.request).map(|chat| &chat.name).collect();
        self.asks = match names[..] {
            [] => (0, self.asks.1.clone()),
            [one] => (1, one.clone()),
            [one, two] => (2, format!("{} and {}", first(one), first(two)).into()),
            [one, ..] => (names.len() as u32, format!("{} and {} others", first(one), names.len() - 1).into()),
        };
    }

    pub(crate) fn requests_card(&self, frame: &Frame, cx: &mut Context<Self>) -> Option<Div> {
        let badge = row::badge(self.asks.0.max(1), false, 1., frame.theme);
        let above = REMINDER * self.remind.get();
        let click = cx.listener(|this, _, window, cx| this.see_requests(window, cx));
        self.card((REQUESTS, self.asks.1.clone()), badge, &self.request, (self.asked.get(), above), frame, click)
    }

    /// `shown` of the way there.
    pub(crate) fn back_button(&self, shown: f32, theme: Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let (over, edge, ring) = (theme.card_high, theme.accent, self.back.clone());
        div()
            .id("back")
            .role(Role::Button)
            .aria_label("Back to chats")
            .track_focus(&self.back)
            .relative()
            .flex_none()
            .w(px(BACK * shown))
            .mr(px(-8. * (1. - shown)))
            .h(px(BACK))
            .flex()
            .items_center()
            .justify_center()
            .opacity(shown)
            .cursor_pointer()
            .hover(|style| style)
            .child(surface(13., move |hovered, window| {
                (if hovered { over } else { clear(over) }, mix(clear(edge), edge, ui::focused(&ring, window)))
            }))
            .child(svg().path(icon::morph::outlined::CHEVRON_LEFT).relative().size(px(20.)).text_color(theme.text))
            .on_click(cx.listener(|this, _, window, cx| {
                this.show_requests(false, cx);
                this.settle(window, cx);
            }))
    }

    pub(crate) fn answers(id: &Id, cx: &Context<Self>) -> Vec<Choice> {
        let choice = |label, path, answer| {
            let (screen, id) = (cx.weak_entity(), id.clone());
            let run = move |window: &mut Window, cx: &mut gpui::App| {
                screen.update(cx, |this, cx| this.answer(id, answer, window, cx)).ok();
            };
            Choice::new(label, run).icon(path)
        };
        vec![
            choice("Accept", icon::actions::outlined::CHECK, Answer::Accept),
            choice("Delete", icon::actions::outlined::TRASH, Answer::Delete).danger(),
            choice("Block", icon::people::outlined::USER_SLASH, Answer::Block).danger(),
        ]
    }

    pub(crate) fn answer(&mut self, id: Id, answer: Answer, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chat) = self.list.chats.iter().find(|chat| chat.id == id && chat.request) else { return };
        let (peer, name) = (chat.key.clone(), chat.name.clone());
        let cancel = Choice::new("Cancel", |_, _| ());
        match answer {
            Answer::Accept => self.run(async move { accept_message_request(peer) }, window, cx),
            Answer::Delete => {
                let delete = Self::sure("Delete", delete_message_request(peer), cx);
                let text = format!("The chat with {name} is deleted. They'll see that you declined.");
                self.dialog("Delete request?", text, vec![cancel, delete], window, cx);
            },
            Answer::Block => {
                let block = Self::sure("Block", block_message_request(peer), cx);
                let text = format!(
                    "{name} can't send you another request. They'll see that you declined, not that they're blocked. \
                     Groups you share aren't affected."
                );
                self.dialog("Block this person?", text, vec![cancel, block], window, cx);
            },
        }
    }
}
