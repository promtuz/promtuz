//! What the app did lately, to look through, copy, save or share.

use std::collections::HashMap;
use std::time::Duration;
use std::time::Instant;

use gpui::App;
use gpui::ClipboardItem;
use gpui::Context;
use gpui::DismissEvent;
use gpui::EventEmitter;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::FontWeight;
use gpui::KeyDownEvent;
use gpui::Render;
use gpui::Role;
use gpui::ScrollHandle;
use gpui::SharedString;
use gpui::Window;
use gpui::div;
use gpui::prelude::*;
use gpui::px;
use session::logs;
use session::logs::Entry;
use ui::Motion;
use ui::Theme;
use ui::frame_time;
use ui::scrollbar;
use ui::segments;
use ui::surface;

use crate::kit::section;
use crate::kit::small;

const AGAIN: Duration = Duration::from_millis(700);
const DONE: Duration = Duration::from_millis(1600);
const SOME: usize = 100;
const DAY: i64 = 86_400;

/// They are to go to a chat.
pub struct Share;

pub struct Logs {
    all:      Vec<Entry>,
    trouble:  Vec<Entry>,
    seen:     Option<usize>,
    problems: bool,
    /// Only to copy, save or share.
    pub plain: bool,
    shown:    usize,
    /// The latest ones, growing in at the top.
    fresh:    (usize, Motion),
    /// Set in a popup, where there is no chat to share them in.
    why:      Option<SharedString>,
    done:     Option<(&'static str, Instant)>,
    scroll:   ScrollHandle,
    focus:    FocusHandle,
    drawn:    Option<Instant>,
}

impl EventEmitter<DismissEvent> for Logs {}
impl EventEmitter<Share> for Logs {}

impl Focusable for Logs {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Logs {
    pub fn new(why: Option<SharedString>, _: &mut Window, cx: &mut Context<Self>) -> Self {
        let account = why.is_none();
        cx.spawn(async move |this, cx| {
            while let Ok(seen) = this.read_with(cx, |this, _| this.seen) {
                let count = logs::count();
                if seen != Some(count) {
                    let all = cx.background_spawn(async move {
                        let names = if account { logs::names() } else { HashMap::new() };
                        let mut all = logs::read();
                        all.iter_mut().for_each(|it| it.text = named(&it.text, &names));
                        all
                    }).await;
                    this.update(cx, |this, cx| this.show(all, count, cx)).ok();
                }
                cx.background_executor().timer(AGAIN).await;
            }
        })
        .detach();
        Self {
            all: vec![],
            trouble: vec![],
            seen: None,
            problems: false,
            plain: false,
            shown: SOME,
            fresh: (0, Motion::smooth(1., 0.35)),
            why,
            done: None,
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            drawn: None,
        }
    }

    pub fn show(&mut self, all: Vec<Entry>, count: usize, cx: &mut Context<Self>) {
        let last = self.listed().next().map(|it| (it.since, it.text.clone()));
        self.trouble = trouble(&all);
        self.all = all;
        if self.seen.replace(count).is_some() {
            let new = self.listed().position(|it| last.as_ref().is_some_and(|last| *last == (it.since, it.text.clone())));
            if let Some(new) = new.filter(|new| *new > 0) {
                self.fresh = (new, Motion::smooth(0., 0.35));
            }
        }
        cx.notify();
    }

    /// How often something went wrong since midnight.
    pub fn today(&self) -> usize {
        let today = day(now());
        self.all.iter().take_while(|it| day(it.at) == today).filter(|it| it.level <= log::Level::Warn).map(|it| it.times).sum()
    }

    fn listed(&self) -> impl Iterator<Item = &Entry> {
        if self.problems { &self.trouble } else { &self.all }.iter()
    }

    fn say(&mut self, what: &'static str, cx: &mut Context<Self>) {
        self.done = Some((what, Instant::now()));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DONE).await;
            this.update(cx, |this, cx| {
                this.done.take_if(|(_, at)| at.elapsed() >= DONE);
                cx.notify();
            })
        })
        .detach();
        cx.notify();
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        let account = self.why.is_none();
        cx.spawn(async move |this, cx| {
            let text = cx.background_spawn(async move { logs::text(account) }).await;
            this.update(cx, |this, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                this.say("Copied", cx);
            })
        })
        .detach();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let account = self.why.is_none();
        let asked = cx.prompt_for_new_path(&std::env::home_dir().unwrap_or_default(), Some(NAME));
        cx.spawn(async move |this, cx| {
            let path = match asked.await {
                Ok(Ok(Some(path))) => path,
                Ok(Ok(None)) => return,
                _ => return drop(this.update(cx, |this, cx| this.say("Not saved", cx))),
            };
            let saved = cx.background_spawn(async move { std::fs::write(path, logs::text(account)) }).await;
            this.update(cx, |this, cx| this.say(if saved.is_ok() { "Saved" } else { "Not saved" }, cx)).ok();
        })
        .detach();
    }

    fn bar(&self, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        let which = segments("Show", &["Everything", "Problems"], self.problems as usize, 88., window, cx, move |at, _, cx| {
            this.update(cx, |this, cx| {
                (this.problems, this.shown, this.fresh.0) = (at == 1, SOME, 0);
                cx.notify();
            })
            .ok();
        });
        let done = self.done.map(|(what, _)| what);
        let label = |words: [&'static str; 2]| done.filter(|done| words[1..].contains(done)).unwrap_or(words[0]);
        let save = if done == Some("Not saved") { "Not saved" } else { label(["Save", "Saved"]) };
        let button = |id: &'static str, label, window: &mut Window, cx: &mut App| small(id, label, false, theme, window, cx).min_w(px(66.)).justify_center();
        let copy = button("Copy the logs", label(["Copy", "Copied"]), window, cx).on_click(cx.listener(|this, _, _, cx| this.copy(cx)));
        let save = button("Save the logs", save, window, cx).on_click(cx.listener(|this, _, _, cx| this.save(cx)));
        let share = self.why.is_none().then(|| {
            button("Share the logs in a chat", "Share in a chat", window, cx).on_click(cx.listener(|_, _, _, cx| cx.emit(Share)))
        });
        let buttons = div().flex().gap(px(8.)).child(copy).child(save).children(share);
        div().flex().flex_wrap().items_center().justify_between().gap(px(10.)).children((!self.plain).then_some(which)).child(buttons)
    }

    /// A card for each day.
    fn days(&self, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Vec<gpui::Div> {
        let grown = self.fresh.1.get().clamp(0., 1.);
        let today = day(now());
        let mut days: Vec<(i64, Vec<gpui::AnyElement>)> = vec![];
        for (i, entry) in self.listed().take(self.shown).enumerate() {
            let new = i < self.fresh.0 && grown < 1.;
            let at = day(entry.at);
            if days.last().is_none_or(|(last, _)| *last != at) {
                days.push((at, vec![]));
            }
            let color = match entry.level {
                log::Level::Error => theme.danger,
                log::Level::Warn => theme.warn,
                _ => theme.switch_off,
            };
            let mark = div().flex_none().mt(px(6.)).size(px(7.)).relative().child(surface(2.6, move |_, _| (color, color)));
            let time = div().flex_none().w(px(58.)).text_color(theme.muted).child(clock(entry.at));
            let times = (entry.times > 1).then(|| div().flex_none().text_color(theme.muted).child(format!("{} times", entry.times)));
            let text = div().flex_1().min_w_0().text_color(theme.text).child(entry.text.clone());
            let row = div().py(px(8.)).flex().gap(px(10.)).text_size(px(13.)).line_height(px(19.));
            let row = row.child(mark).child(time).child(text).children(times);
            let row = if new { div().overflow_hidden().max_h(px(grown * 90.)).opacity(grown).child(row) } else { row };
            days.last_mut().unwrap().1.push(row.into_any_element());
        }
        let mut days: Vec<_> = days
            .into_iter()
            .map(|(at, rows)| {
                let title = match today - at {
                    0 => "Today".into(),
                    1 => "Yesterday".into(),
                    // Noon there, whatever the zone.
                    _ => platform::format_time(at * DAY + DAY / 2 - platform::offset_at(at * DAY) as i64, platform::DateStyle::Full),
                };
                section(title, rows, "", theme)
            })
            .collect();
        if days.is_empty() && self.seen.is_some() {
            let none = if self.problems { "No problems." } else { "Nothing yet." };
            days.push(section("", vec![div().py(px(14.)).text_color(theme.muted).child(none).into_any_element()], "", theme));
        }
        if self.listed().nth(self.shown).is_some() {
            let more = small("Show earlier logs", "Show earlier", false, theme, window, cx).on_click(cx.listener(|this, _, _, cx| {
                this.shown += SOME * 3;
                cx.notify();
            }));
            days.push(div().mt(px(14.)).flex().justify_center().child(more));
        }
        days
    }
}

/// What a file of them is called.
pub const NAME: &str = "Promtuz logs.txt";

/// Each problem once, where it last happened.
fn trouble(all: &[Entry]) -> Vec<Entry> {
    let mut found: Vec<Entry> = vec![];
    for entry in all.iter().filter(|it| it.level <= log::Level::Warn) {
        match found.iter_mut().find(|it| it.text == entry.text) {
            Some(same) => (same.since, same.times) = (entry.since, same.times + entry.times),
            None => found.push(entry.clone()),
        }
    }
    found
}

/// With people and chats for the short keys that stand for them.
fn named(text: &str, names: &HashMap<String, String>) -> String {
    let parts = text.split_inclusive(|it: char| !it.is_ascii_alphanumeric()).map(|part| {
        let word = part.trim_end_matches(|it: char| !it.is_ascii_alphanumeric());
        names.get(word).map_or(part.into(), |name| format!("{name}{}", &part[word.len()..]))
    });
    parts.collect()
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |now| now.as_secs())
}

fn local(at: u64) -> i64 {
    at as i64 + platform::offset_at(at as i64) as i64
}

fn day(at: u64) -> i64 {
    local(at).div_euclid(DAY)
}

pub(crate) fn clock(at: u64) -> String {
    let secs = local(at).rem_euclid(DAY);
    format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

impl Render for Logs {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let moving = self.fresh.1.step(1., frame_time(self.drawn, cx));
        self.drawn = moving.then(|| cx.background_executor().now());
        if moving {
            window.request_animation_frame();
        }
        let mut theme = Theme::of(window);
        let Some(why) = self.why.clone() else {
            let bar = div().py(px(9.)).child(self.bar(theme, window, cx)).into_any_element();
            return div().child(section("", vec![bar], "", theme)).when(!self.plain, |it| it.children(self.days(theme, window, cx))).into_any_element();
        };
        let size = window.viewport_size();
        // What lies on a popup is told apart by the page's color.
        let bar = self.bar(theme, window, cx);
        theme.card = if theme.card == theme.page { theme.grouped_page } else { theme.page };
        let list = div().id("logs").size_full().overflow_y_scroll().track_scroll(&self.scroll).pb(px(6.)).children(self.days(theme, window, cx));
        let title = div().text_size(px(16.)).line_height(px(22.)).font_weight(FontWeight::SEMIBOLD).text_color(theme.text).child("What went wrong");
        let why = (!why.is_empty()).then(|| div().mt(px(4.)).text_color(theme.warn).child(why));
        let hint = "These logs hold no messages, names or internet addresses. Save them and send them to whoever helps you.";
        let head = div().px(px(6.)).pt(px(8.)).child(title).children(why).child(div().mt(px(4.)).text_color(theme.muted).child(hint)).child(div().mt(px(14.)).child(bar));
        let scrolls = scrollbar("logs bar", &self.scroll, window, cx);
        div()
            .id("what went wrong")
            .role(Role::Dialog)
            .aria_label("What went wrong")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    cx.emit(DismissEvent);
                }
            }))
            .w(px((f32::from(size.width) - 40.).min(560.)))
            .h(px((f32::from(size.height) - 60.).min(560.)))
            .flex()
            .flex_col()
            .text_size(px(13.))
            .line_height(px(19.))
            .child(head)
            .child(div().relative().flex_1().min_h_0().child(list).child(div().absolute().top_0().left_0().right_0().bottom_0().child(scrolls)))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn people_are_named_and_problems_told_once() {
        let names = HashMap::from([("0a1b2c3d".to_string(), "Mia".to_string())]);
        assert_eq!(named("P2P[0a1b2c3d]: got 0a1b2c3d9 from 0a1b2c3d", &names), "P2P[Mia]: got 0a1b2c3d9 from Mia");
        let entry = |at, level, text: &str| Entry { at, since: at, level, text: text.into(), times: 1 };
        let all = [entry(9, log::Level::Warn, "lost"), entry(8, log::Level::Info, "up"), entry(7, log::Level::Warn, "lost"), entry(6, log::Level::Error, "gone")];
        let told: Vec<_> = trouble(&all).into_iter().map(|it| (it.at, it.since, it.text, it.times)).collect();
        assert_eq!(told, [(9, 7, "lost".into(), 2), (6, 6, "gone".into(), 1)]);
    }
}
