//! Who is here, and the line under the open chat's name that says so.

use std::collections::HashMap;
use std::collections::HashSet;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use gpui::Context;
use gpui::Div;
use gpui::FontWeight;
use gpui::Role;
use gpui::SharedString;
use gpui::div;
use gpui::prelude::*;
use gpui::px;
use pz::api::messaging;
use pz::data::conversation::KIND_DIRECT;
use session::Presence;
use ui::Motion;
use ui::Theme;
use ui::clear;
use ui::surface;

use crate::ChatsScreen;
use crate::chat::Chat;
use crate::chat::Known;
use crate::chat::when;

type Person = Vec<u8>;

pub struct People {
    pub names: HashMap<Person, SharedString>,
    here:  HashMap<Person, Presence>,
    /// Whom core was asked for. It asks the relay again after every reconnect.
    asked: Option<HashSet<Person>>,
    /// What the header says, and what it said before that.
    says:  (Status, Status),
    turn:  Motion,
    /// Seconds the dots have been hopping.
    beat:  f32,
}

#[derive(Default, PartialEq)]
pub struct Status {
    pub text: SharedString,
    typing:   bool,
    pub here: bool,
}

impl People {
    pub fn new() -> Self {
        let (names, here) = Default::default();
        Self { names, here, asked: None, says: Default::default(), turn: Motion::new(1., 260., 30.), beat: 0. }
    }

    pub fn is_here(&self, person: &Person) -> bool {
        matches!(self.here.get(person), Some(Presence::Online))
    }
}

impl ChatsScreen {
    pub(crate) fn know(&mut self, Known { names, ask }: Known) {
        self.people.names = names;
        let asked = Some(ask.iter().cloned().collect());
        if self.people.asked != asked {
            self.people.asked = asked;
            messaging::subscribe_presence(ask).ok();
        }
    }

    pub(crate) fn presence(&mut self, person: &Person, state: &Presence, cx: &mut Context<Self>) {
        self.people.here.insert(person.clone(), state.clone());
        self.list.set_here(person, self.people.is_here(person));
        cx.notify();
    }

    /// Without a connection nobody is known to be here.
    pub(crate) fn lose_sight(&mut self) {
        self.people.here.retain(|_, state| matches!(state, Presence::Offline { .. }));
        for chat in 0..self.list.chats.len() {
            let person = self.list.chats[chat].key.clone();
            self.list.set_here(&person, false);
        }
    }

    pub(crate) fn typing_line(&self, chat: &Chat) -> Option<String> {
        let who: Vec<_> = self.typing.keys().filter(|(id, _)| *id == chat.id).map(|(_, person)| person).collect();
        match who[..] {
            _ if chat.locked => None,
            [] => None,
            [_] if chat.members == 0 => Some("typing".into()),
            [one] => {
                let name = self.people.names.get(one).and_then(|name| name.split_whitespace().next());
                Some(format!("{} is typing", name.unwrap_or("Someone")))
            },
            _ => Some(format!("{} people are typing", who.len())),
        }
    }

    fn shows_chat(&self) -> bool {
        self.list.selected.is_some() || self.open.get() > 0.
    }

    fn status(&self) -> Status {
        let Some(chat) = self.list.marked().filter(|chat| !chat.locked && !chat.saved && self.shows_chat()) else { return Status::default() };
        match self.typing_line(chat) {
            Some(text) => Status { text: text.into(), typing: true, here: true },
            None => self.status_of(chat),
        }
    }

    pub(crate) fn status_of(&self, chat: &Chat) -> Status {
        let text = match self.people.here.get(&chat.key) {
            _ if chat.saved => String::new(),
            _ if chat.members > 0 => format!("{} members", chat.members),
            Some(Presence::Online) => return Status { text: "online".into(), typing: false, here: true },
            Some(Presence::Idle { since: at } | Presence::Offline { last_seen: at }) if *at > 0 => {
                let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |now| now.as_millis() as u64);
                format!("last seen {}", ago(*at, now))
            },
            _ => String::new(),
        };
        Status { text: text.into(), ..Status::default() }
    }

    /// `anew` is a chat that was just opened.
    pub(crate) fn step_status(&mut self, anew: bool, dt: f32) -> bool {
        let now = self.status();
        let people = &mut self.people;
        if anew {
            people.says = (now, Status::default());
            people.turn.jump(1.);
        } else if people.says.0 != now {
            people.says.1 = std::mem::replace(&mut people.says.0, now);
            people.turn.jump(0.);
        }
        let hops = people.says.0.typing && dt.is_finite();
        people.beat = if hops { people.beat + dt } else { 0. };
        people.turn.step(1., dt) | hops
    }

    pub(crate) fn name(&self, chat: &Chat, theme: &'static Theme) -> impl IntoElement + use<> {
        let turn = self.people.turn.get().clamp(0., 1.);
        let (now, was) = &self.people.says;
        let under = |status: &Status| !status.text.is_empty() as u8 as f32;
        let under = under(was) + (under(now) - under(was)) * turn;
        let line = |status: &Status, shown: f32, slid: f32| {
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(px(19. + slid))
                .opacity(shown)
                .flex()
                .items_center()
                .gap(px(5.))
                .text_size(px(12.))
                .line_height(px(16.))
                .text_color(if status.here { theme.accent } else { theme.muted })
                .when(status.typing, |line| line.child(self.dots(theme)))
                .child(div().min_w_0().truncate().child(status.text.clone()))
        };
        div()
            .id("name")
            .role(Role::Heading)
            .aria_label(format!("{} {}", chat.name, now.text).trim_end().to_string())
            .relative()
            .h(px(36.))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(8. * (1. - under)))
                    .truncate()
                    .text_size(px(15.))
                    .text_color(theme.text)
                    .font_weight(FontWeight::MEDIUM)
                    .child(chat.name.clone()),
            )
            .when(turn < 1. && !was.text.is_empty(), |name| name.child(line(was, 1. - turn, -5. * turn)))
            .when(!now.text.is_empty(), |name| name.child(line(now, turn, 5. * (1. - turn))))
    }

    /// They hop one after another, then rest.
    fn dots(&self, theme: &'static Theme) -> Div {
        let dot = |i: usize| {
            let at = (self.people.beat - i as f32 * 0.13).rem_euclid(1.1) / 0.4;
            let up = if at < 1. && self.people.beat > 0. { (at * std::f32::consts::PI).sin() } else { 0. };
            div().relative().top(px(1. - up * 3.)).size(px(3.5)).child(surface(1.75, |_, _| (theme.accent, clear(theme.accent))))
        };
        div().flex().flex_none().items_center().gap(px(2.)).children((0..3).map(dot))
    }
}

/// How long before `now`, both in milliseconds.
fn ago(at: u64, now: u64) -> String {
    let some = |count: u64, unit: &str| format!("{count} {unit}{} ago", if count == 1 { "" } else { "s" });
    match now.saturating_sub(at) / 60_000 {
        0 => "just now".into(),
        minutes @ 1..60 => some(minutes, "minute"),
        minutes @ 60..1440 => some(minutes / 60, "hour"),
        _ => match when(at / 1000) {
            day if day == "Yesterday" => "yesterday".into(),
            day => day,
        },
    }
}

/// The other person of a direct chat gets a dot, a group only its size.
pub fn members(kind: u8, others: usize) -> usize {
    if kind == KIND_DIRECT || others == 0 { 0 } else { others + 1 }
}

#[cfg(test)]
mod tests {
    use super::ago;

    #[test]
    fn last_seen_in_words() {
        const MINUTE: u64 = 60_000;
        let now = 1_800_000_000_000;
        let words = [0, 1, 59, 60, 1439].map(|minutes| ago(now - minutes * MINUTE, now));
        assert_eq!(words, ["just now", "1 minute ago", "59 minutes ago", "1 hour ago", "23 hours ago"]);
        assert_eq!(ago(now + MINUTE, now), "just now", "their clock is ahead");
    }
}
