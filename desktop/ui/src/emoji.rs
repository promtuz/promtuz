//! Every emoji, by kind or by its name.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::LazyLock;

use emojis::Emoji;
use emojis::Group;
use emojis::UnicodeVersion;
use gpui::App;
use gpui::ClickEvent;
use gpui::Context;
use gpui::DismissEvent;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::MouseButton;
use gpui::Render;
use gpui::Role;
use gpui::ScrollStrategy;
use gpui::UniformListScrollHandle;
use gpui::Window;
use gpui::div;
use gpui::prelude::*;
use gpui::px;
use gpui::svg;
use gpui::uniform_list;

use crate::FieldEvent;
use crate::TextField;
use crate::Theme;
use crate::clear;
use crate::icon;
use crate::scrollbar;
use crate::surface;
use crate::text_field::Left;
use crate::text_field::Right;

const CELL: f32 = 38.;
const ACROSS: usize = 9;
const TALL: f32 = 6.5 * CELL;
/// How many of the last ones are offered first.
pub const RECENT: usize = 2 * ACROSS;
/// Older systems can't draw newer ones.
const NEWEST: UnicodeVersion = UnicodeVersion::new(15, 1);

const GROUPS: [(Group, &str, &str); 9] = [
    (Group::SmileysAndEmotion, "Smileys", "😀"),
    (Group::PeopleAndBody, "People", "👋"),
    (Group::AnimalsAndNature, "Animals and nature", "🐻"),
    (Group::FoodAndDrink, "Food and drink", "🍔"),
    (Group::TravelAndPlaces, "Travel and places", "🚲"),
    (Group::Activities, "Activities", "⚽"),
    (Group::Objects, "Objects", "💡"),
    (Group::Symbols, "Symbols", "❤️"),
    (Group::Flags, "Flags", "🏁"),
];

pub struct Picked(pub &'static str);

enum Line {
    Title(&'static str),
    /// Places in `shown`.
    Row(Range<usize>),
}

pub struct EmojiPicker {
    field:  Entity<TextField>,
    recent: Vec<&'static Emoji>,
    shown:  Vec<&'static Emoji>,
    lines:  Vec<Line>,
    /// The one under the pointer or the arrow keys.
    at:     usize,
    scroll: UniformListScrollHandle,
    query:  Option<String>,
}

impl EventEmitter<Picked> for EmojiPicker {}
impl EventEmitter<DismissEvent> for EmojiPicker {}

impl Focusable for EmojiPicker {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.field.focus_handle(cx)
    }
}

/// What people call each one: Unicode's own English words, and slang it lacks.
static WORDS: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| include_str!("../emoji/words.txt").lines().filter_map(|line| line.split_once('\t')).collect());

/// The ones people send most, by Unicode's count.
const LOVED: &str = "😂 ❤️ 🤣 👍 😭 🙏 😘 🥰 😍 😊 🎉 😁 💕 🥺 😅 🔥 🤦 🤷 🙄 😆 🤗 😉 🎂 🤔 👏 🙂 😳 🥳 😎 👌 💜 😔 💪 ✨ 💖 👀 😋 😏 😢 💗 😩 💯 🌹 💞 🎈 💙 😃 😡 💐 😜 🙈 🤞 😄 🤤 🙌 🤪 😀 💋 💀 👋";

/// How well `query` fits what it is called, less is better: a whole name, whole words, or how
/// those begin.
fn fit(emoji: &Emoji, query: &str) -> Option<usize> {
    let words = |text| str::split(text, |c: char| !c.is_alphanumeric() && c != '+').filter(|word| !word.is_empty());
    let called = WORDS.get(emoji.as_str().replace('\u{fe0f}', "").as_str()).copied();
    let names = || std::iter::once(emoji.name()).chain(emoji.shortcodes()).chain(called).flat_map(words);
    let all = |is: fn(&str, &str) -> bool| words(query).all(|word| names().any(|name| is(&name.to_lowercase(), word)));
    match () {
        _ if emoji.shortcodes().any(|code| code == query) => Some(0),
        _ if all(|name, word| name == word) => Some(1),
        _ if emoji.shortcodes().any(|code| code.starts_with(query)) => Some(2),
        _ => all(|name, word| name.starts_with(word)).then_some(3),
    }
}

/// The closest first, and of those the ones people like.
fn called(query: &str) -> Vec<(usize, &'static Emoji)> {
    let mut found: Vec<_> = emojis::iter().filter(is_drawn).filter_map(|it| Some((fit(it, query)?, it))).collect();
    found.sort_by_cached_key(|(fit, it)| (*fit, LOVED.split(' ').position(|loved| loved == it.as_str()).unwrap_or(usize::MAX)));
    found
}

/// Windows has no flags of countries.
fn is_drawn(emoji: &&'static Emoji) -> bool {
    emoji.unicode_version() <= NEWEST && !(cfg!(windows) && emoji.name().starts_with("flag: "))
}

/// Also by a word people have for it.
pub fn emoji_named(code: &str) -> Option<&'static str> {
    called(code).first().filter(|(fit, _)| *fit == 0 || *fit == 1 && code.len() > 2).map(|(_, it)| it.as_str())
}

/// How each is written between colons and the emoji, the closest first.
pub fn emoji_called(query: &str) -> Vec<(&'static str, &'static str)> {
    let code = |it: &'static Emoji| it.shortcodes().min_by_key(|code| (!code.starts_with(query), code.len()));
    called(query).into_iter().filter_map(|(_, it)| Some((code(it)?, it.as_str()))).collect()
}

impl EmojiPicker {
    /// `recent` has the last one first.
    pub fn new<'a>(recent: impl Iterator<Item = &'a str>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| TextField::new("Search emoji", 40, window, cx));
        cx.observe(&field, |this, _, cx| this.find(cx)).detach();
        cx.subscribe_in(&field, window, |this, field, event, window, cx| match event {
            // Losing the keyboard submits too.
            FieldEvent::Submit if field.focus_handle(cx).is_focused(window) => this.pick(this.at, window, cx),
            FieldEvent::Cancel if field.read(cx).text().is_empty() => cx.emit(DismissEvent),
            FieldEvent::Cancel => field.update(cx, |field, cx| field.set_text(Default::default(), cx)),
            FieldEvent::Submit | FieldEvent::Paste(_) => {},
        })
        .detach();
        let mut this = Self {
            field,
            recent: recent.filter_map(emojis::get).take(RECENT).collect(),
            shown: vec![],
            lines: vec![],
            at: 0,
            scroll: UniformListScrollHandle::new(),
            query: None,
        };
        this.find(cx);
        this
    }

    fn find(&mut self, cx: &mut Context<Self>) {
        let query = self.field.read(cx).text().trim().to_lowercase();
        if self.query.as_ref() == Some(&query) {
            return;
        }
        (self.shown, self.lines, self.at) = (vec![], vec![], 0);
        let all = || emojis::iter().filter(is_drawn);
        if query.is_empty() {
            self.add("Recent", self.recent.clone());
            for (group, title, _) in GROUPS {
                self.add(title, all().filter(|it| it.group() == group).collect());
            }
        } else {
            self.add("", called(&query).into_iter().map(|(_, it)| it).collect());
        }
        self.query = Some(query);
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    fn add(&mut self, title: &'static str, these: Vec<&'static Emoji>) {
        if these.is_empty() {
            return;
        }
        if !title.is_empty() {
            self.lines.push(Line::Title(title));
        }
        let end = self.shown.len() + these.len();
        let rows = (self.shown.len()..end).step_by(ACROSS).map(|from| Line::Row(from..end.min(from + ACROSS)));
        self.lines.extend(rows);
        self.shown.extend(these);
    }

    fn pick(&mut self, at: usize, window: &Window, cx: &mut Context<Self>) {
        if let Some(emoji) = self.shown.get(at) {
            cx.emit(Picked(emoji.as_str()));
            // Shift is for several.
            if !window.modifiers().shift {
                cx.emit(DismissEvent);
            }
        }
    }

    fn point_at(&mut self, at: usize, cx: &mut Context<Self>) {
        if at != self.at {
            self.at = at;
            self.field.update(cx, |field, cx| field.tell(self.shown[at].name().into(), cx));
            cx.notify();
        }
    }

    /// By a place, or by a row in the same column.
    fn go(&mut self, by: isize, rows: isize, cx: &mut Context<Self>) {
        let rows_of = |line: &Line| if let Line::Row(row) = line { Some(row.clone()) } else { None };
        let all: Vec<_> = self.lines.iter().enumerate().filter_map(|(i, line)| Some((i, rows_of(line)?))).collect();
        let Some(row) = all.iter().position(|(_, row)| row.contains(&self.at)) else { return };
        let to = match rows {
            0 => self.at.saturating_add_signed(by).min(self.shown.len() - 1),
            _ => {
                let to = &all[row.saturating_add_signed(rows).min(all.len() - 1)].1;
                (to.start + self.at - all[row].1.start).min(to.end - 1)
            },
        };
        if let Some((line, _)) = all.iter().find(|(_, row)| row.contains(&to)) {
            self.scroll.scroll_to_item(*line, ScrollStrategy::Nearest);
        }
        self.point_at(to, cx);
    }

    fn line(&self, i: usize, theme: Theme, cx: &mut Context<Self>) -> gpui::AnyElement {
        let row = match &self.lines[i] {
            Line::Title(title) => {
                let title = div().px(px(6.)).pb(px(4.)).text_size(px(12.5)).text_color(theme.muted).child(*title);
                return div().h(px(CELL)).flex().items_end().child(title).into_any_element();
            },
            Line::Row(row) => row.clone(),
        };
        let cells = row.map(|i| {
            let (emoji, at, high) = (self.shown[i], i == self.at, theme.card_high);
            div()
                .id(i)
                .role(Role::Button)
                .aria_label(emoji.name())
                .aria_selected(at)
                .relative()
                .size(px(CELL))
                .flex()
                .justify_center()
                .cursor_pointer()
                .child(surface(12., move |_, _| (if at { high } else { clear(high) }, clear(high))))
                .child(div().relative().text_size(px(if at { 28. } else { 23. })).line_height(px(CELL)).child(emoji.as_str()))
                .on_mouse_move(cx.listener(move |this, _, _, cx| this.point_at(i, cx)))
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    // It takes clicks until it has faded out.
                    if event.click_count() < 2 || window.modifiers().shift {
                        this.pick(i, window, cx);
                    }
                }))
        });
        div().h(px(CELL)).flex().children(cells).into_any_element()
    }

    fn tabs(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let first = (-self.scroll.0.borrow().base_handle.offset().y / px(CELL) + 0.5) as usize;
        let titles = self.lines.iter().enumerate().filter_map(|(i, line)| if let Line::Title(title) = line { Some((i, *title)) } else { None });
        let titles: Vec<_> = titles.collect();
        // The last ones may be too few to reach the top.
        let end = self.scroll.is_scrolled_to_end() == Some(true);
        let now = titles.iter().rfind(|(i, _)| end || *i <= first).map(|(i, _)| *i);
        let tab = |(line, title): (usize, &'static str)| {
            let (on, high) = (now == Some(line), theme.card_high);
            let cover = GROUPS.iter().find(|(_, name, _)| *name == title).map(|(.., cover)| *cover);
            let clock = cover.is_none().then(|| svg().path(icon::chat::outlined::CLOCK).size(px(17.)).text_color(theme.text));
            div()
                .id(title)
                .role(Role::Tab)
                .aria_label(title)
                .aria_selected(on)
                .relative()
                .flex_1()
                .h(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|style| style)
                .child(surface(11., move |over, _| (if on || over { high } else { clear(high) }, clear(high))))
                .child(div().relative().text_size(px(17.)).opacity(if on { 1. } else { 0.6 }).children(cover).children(clock))
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.scroll.scroll_to_item_strict(line, ScrollStrategy::Top);
                    if let Some(Line::Row(row)) = this.lines.get(line + 1) {
                        this.point_at(row.start, cx);
                    }
                    cx.notify();
                }))
        };
        div().flex().children(titles.into_iter().map(tab))
    }
}

impl Render for EmojiPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(window);
        let (page, edge) = (if theme.card == theme.page { theme.grouped_page } else { theme.page }, theme.divider);
        let empty = self.query.as_ref().is_none_or(String::is_empty);
        let search = div()
            .relative()
            .h(px(36.))
            .px(px(11.))
            .flex()
            .items_center()
            .child(surface(14., move |_, _| (page, edge)))
            .child(div().relative().flex_1().min_w_0().child(self.field.clone()));
        let nothing = self.shown.is_empty().then(|| div().absolute().top(px(90.)).w_full().text_center().text_color(theme.muted).child("Nothing found"));
        let lines = uniform_list("emoji", self.lines.len(), cx.processor(move |this, range: Range<usize>, _, cx| {
            range.map(|i| this.line(i, theme, cx)).collect::<Vec<_>>()
        }));
        let bar = scrollbar("emoji bar", &self.scroll.0.borrow().base_handle, window, cx);
        div()
            .id("emoji")
            .role(Role::Dialog)
            .aria_label("Emoji")
            .relative()
            .w(px(CELL * ACROSS as f32 + 6.))
            .capture_action(cx.listener(|this, _: &Left, _, cx| {
                cx.stop_propagation();
                this.go(-1, 0, cx);
            }))
            .capture_action(cx.listener(|this, _: &Right, _, cx| {
                cx.stop_propagation();
                this.go(1, 0, cx);
            }))
            .on_action(cx.listener(|this, _: &crate::NewLine, window, cx| this.pick(this.at, window, cx)))
            .on_action(cx.listener(|this, _: &crate::Up, _, cx| this.go(0, -1, cx)))
            .on_action(cx.listener(|this, _: &crate::Down, _, cx| this.go(0, 1, cx)))
            .child(search)
            .child(div().relative().mt(px(4.)).h(px(TALL)).child(lines.size_full().track_scroll(&self.scroll)).children(nothing).child(div().absolute().top_0().bottom_0().right(px(-6.)).child(bar)))
            .child(div().mt(px(6.)).h(px(32.)).children(empty.then(|| self.tabs(theme, cx))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_found_by_how_their_words_begin() {
        let found = |query| called(query).into_iter().map(|(_, it)| it.as_str()).collect::<Vec<_>>();
        assert!(found("thumb up").contains(&"👍"));
        assert!(found("tada").contains(&"🎉"));
        assert!(found("t-shirt").contains(&"👕"));
        assert!(found(":heart_eyes:").contains(&"😍"));
        assert!(found("humb").is_empty());
        assert_eq!(emoji_called("fire")[0], ("fire", "🔥"));
        assert!(found("blood").contains(&"🅰️"));
        for (word, emoji) in [("lmao", "🤣"), ("lol", "😂"), ("dead", "💀"), ("pls", "🙏"), ("love", "❤️"), ("congrats", "🎉"), ("idk", "🤷"), ("sus", "🤨"), ("tada", "🎉"), ("fire", "🔥")] {
            let first: Vec<_> = emoji_called(word).iter().take(3).map(|(_, it)| *it).collect();
            assert!(first.contains(&emoji), "{word} gives {first:?}");
        }
        assert_eq!(emoji_named("lmao"), Some("😂"));
        assert_eq!(emoji_named("lma"), None);
    }
}
