//! The messages a search finds, below the chats it finds.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use conversation::file_name;
use conversation::found;
use conversation::said_by;
use gpui::AnyElement;
use gpui::AppContext as _;
use gpui::Context;
use gpui::ElementId;
use gpui::FontWeight;
use gpui::HighlightStyle;
use gpui::Role;
use gpui::SharedString;
use gpui::StyledText;
use gpui::Task;
use gpui::div;
use gpui::prelude::*;
use gpui::px;
use gpui::svg;
use pz::api::messaging::MessageRecord;
use pz::chats::conversation::KIND_DIRECT;
use pz::chats::conversation::KIND_GROUP;
use pz::chats::conversation::KIND_SELF;
use pz::chats::message::Message;
use pz::chats::message::NamedFile;
use session::when;
use ui::Motion;
use ui::amount;
use ui::avatar;
use ui::clear;
use ui::icon;
use ui::saved_avatar;
use ui::surface;

use crate::ChatsScreen;
use crate::Frame;
use crate::PICTURE;
use crate::chat::Chat;
use crate::ease;
use crate::INSET;
use crate::list::ROW;

/// Above the first of them.
const HEAD: f32 = 34.;
const MOST: usize = 200;
/// Between two keys of a word.
const PAUSE: Duration = Duration::from_millis(120);
/// What comes before the words that were found, so that they show in a narrow list.
const BEFORE: usize = 18;

#[derive(Default)]
pub struct Found {
    pub hits:    Vec<Hit>,
    /// They are what the query before this one found.
    stale:       bool,
    /// That one or this one found nothing.
    pub nothing: bool,
    /// Ends the search when dropped.
    task:        Option<Task<()>>,
    /// How far back it has looked, while it does.
    back:        Option<SharedString>,
    /// Where they start, below the chats.
    top:         Option<Motion>,
}

pub struct Hit {
    pub chat: Chat,
    id:   String,
    at:   u64,
    line: SharedString,
    /// The words that were found.
    mark: Range<usize>,
    /// How large the file is, if its name was found.
    size: Option<String>,
    /// Seconds since it came in, less than none while it waits for the rows before it.
    age:  f32,
}

impl Found {
    pub fn height(&self) -> f32 {
        let rows = self.hits.len() + self.back.is_some() as usize;
        if rows == 0 { 0. } else { HEAD + rows as f32 * ROW }
    }

    pub fn first(&self) -> Option<(Vec<u8>, String)> {
        self.hits.first().filter(|_| !self.stale).map(|hit| (hit.chat.id.clone(), hit.id.clone()))
    }

    /// Only what is in chats that are still there to read, as those are now.
    pub fn keep(&mut self, chats: &[Chat]) {
        let had = !self.hits.is_empty();
        self.hits.retain_mut(|hit| {
            let chat = chats.iter().find(|chat| chat.id == hit.chat.id && !chat.locked);
            chat.is_some_and(|chat| {
                hit.chat = chat.clone();
                true
            })
        });
        self.nothing |= had && self.hits.is_empty() && self.task.is_none();
    }

    pub fn step(&mut self, chats: usize, dt: f32) -> bool {
        let top = chats as f32 * ROW;
        if self.hits.is_empty() {
            self.top = None;
        }
        let moving = self.top.get_or_insert_with(|| Motion::smooth(top, 0.4)).step(top, dt);
        self.hits.iter_mut().filter(|hit| hit.age < 0.3).fold(moving, |_, hit| {
            hit.age += dt;
            true
        })
    }
}

impl ChatsScreen {
    pub(crate) fn find(&mut self, cx: &mut Context<Self>) {
        let query = self.query.trim().to_string();
        if query.is_empty() {
            self.found = Found::default();
            return;
        }
        if self.list.requests {
            self.found = Found { nothing: true, ..Found::default() };
            return;
        }
        let chats = self.list.chats.iter().filter(|chat| !chat.request && !chat.locked).map(|chat| (chat.id.clone(), chat.clone()));
        let chats = Arc::new(chats.collect::<HashMap<_, _>>());
        self.found.stale = true;
        self.found.task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            let mut next = Some(String::new());
            while let Some(before) = next.take() {
                let (query, chats) = (query.clone(), chats.clone());
                let look = cx.background_spawn(async move {
                    let (rows, next) = Message::search_some(None, &query, &before).unwrap_or_default();
                    let hits = rows.into_iter().filter_map(|(row, file)| hit(row.into(), file, &chats, &query)).take(MOST).collect::<Vec<_>>();
                    (hits, next)
                });
                let (hits, on) = look.await;
                let shown = this.update(cx, |this, cx| {
                    let found = &mut this.found;
                    let was = if std::mem::take(&mut found.stale) { std::mem::take(&mut found.hits) } else { vec![] };
                    let ages: HashMap<_, _> = was.into_iter().map(|hit| (hit.id, hit.age)).collect();
                    for (i, mut hit) in hits.into_iter().enumerate() {
                        hit.age = ages.get(&hit.id).copied().unwrap_or(i.min(12) as f32 * -0.03 - 0.1);
                        found.hits.push(hit);
                    }
                    found.hits.truncate(MOST);
                    found.keep(&this.list.chats);
                    next = on.filter(|_| found.hits.len() < MOST);
                    let time = next.as_deref().and_then(sent_at);
                    found.back = time.map(|at| format!("Looking further back than {}", when(at)).into());
                    found.nothing = found.hits.is_empty() && (found.nothing || next.is_none());
                    if next.is_none() {
                        found.task = None;
                    }
                    cx.notify();
                });
                if shown.is_err() {
                    return;
                }
            }
        }));
    }

    pub(crate) fn hits(&self, frame: &Frame, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = frame.theme;
        let top = self.found.top.as_ref().map_or(0., Motion::get);
        let shown = 1. - ease(frame.shut * 2.);
        if self.found.height() == 0. || shown <= 0. {
            return vec![];
        }
        let faint = |y: f32, text: SharedString| {
            div()
                .absolute()
                .top(px(y))
                .left(px(16.))
                .right(px(16.))
                .opacity(shown)
                .truncate()
                .text_size(px(12.))
                .text_color(theme.muted)
                .child(text)
                .into_any_element()
        };
        let head = faint(top + 10., "Messages".into());
        let rows = top + HEAD;
        let last = self.found.back.clone().map(|back| faint(rows + self.found.hits.len() as f32 * ROW + 10., back));
        let view = self.list.top();
        let first = ((view - rows) / ROW).max(0.) as usize;
        let count = (self.list.height / ROW) as usize + 2;
        let hits = self.found.hits.iter().enumerate().skip(first).take(count).map(|(i, hit)| {
            let come = ease(hit.age / 0.25);
            let (chat, id) = (hit.chat.id.clone(), hit.id.clone());
            let (card, side) = (theme.card, px(PICTURE));
            let over = theme.card_high;
            let picture = if hit.chat.saved { saved_avatar(side) } else { avatar(&hit.chat.name, &hit.chat.key, side) };
            let mark = HighlightStyle { color: Some(theme.accent.into()), font_weight: Some(FontWeight::MEDIUM), ..Default::default() };
            let line = StyledText::new(hit.line.clone()).with_highlights([(hit.mark.clone(), mark)]);
            let name = div().flex_1().min_w_0().truncate().text_size(px(15.)).font_weight(FontWeight::MEDIUM);
            let first = div()
                .h(px(21.))
                .flex()
                .items_center()
                .gap(px(6.))
                .child(name.child(hit.chat.name.clone()))
                .child(div().flex_none().text_size(px(12.)).text_color(theme.muted).child(when(hit.at)));
            let text = div()
                .absolute()
                .left(px(72.))
                .right(px(18.))
                .top(px(11.))
                .child(first)
                .child(
                    div()
                        .h(px(21.))
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .text_color(theme.muted)
                        .when(hit.size.is_some(), |it| it.child(svg().path(icon::media::outlined::FILE).flex_none().size(px(14.)).text_color(theme.muted)))
                        .child(div().flex_1().min_w_0().truncate().child(line))
                        .children(hit.size.clone().map(|size| div().flex_none().text_size(px(12.)).child(size))),
                );
            let back = surface(18., move |hovered, _| (if hovered { over } else { clear(card) }, clear(card)));
            div()
                .id(ElementId::Name(format!("hit {id}").into()))
                .role(Role::ListBoxOption)
                .aria_label(format!("{}, {}, {}", hit.chat.name, hit.line, when(hit.at)))
                .absolute()
                .top(px(rows + i as f32 * ROW + (1. - come) * 10.))
                .left_0()
                .w_full()
                .h(px(ROW))
                .opacity(come * shown)
                .child(div().absolute().left(px(8.)).right(px(8.)).h_full().child(back))
                .child(div().absolute().left(px(INSET)).top(px(10.)).child(picture))
                .child(text)
                .hover(|style| style)
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.open_at(chat.clone(), id.clone(), window, cx);
                }))
                .into_any_element()
        });
        [head].into_iter().chain(hits).chain(last).collect()
    }
}

fn hit(message: MessageRecord, file: Option<NamedFile>, chats: &HashMap<Vec<u8>, Chat>, query: &str) -> Option<Hit> {
    let chat = chats.get(&message.conversation_id)?.clone();
    let kind = match chat.members {
        _ if chat.saved => KIND_SELF,
        0 => KIND_DIRECT,
        _ => KIND_GROUP,
    };
    let mut line = said_by(&message, kind);
    let (name, size) = file.map(|(name, size)| (file_name(&name), amount(size))).unzip();
    let (text, mark) = cut(name.as_ref().unwrap_or(&message.content), query);
    let mark = line.len() + mark.start..line.len() + mark.end;
    line.push_str(&text);
    Some(Hit { chat, id: message.id, at: message.timestamp, line: line.into(), mark, size, age: 0. })
}

/// The part of a message around what was found in it, on one line, and where that is.
fn cut(text: &str, query: &str) -> (String, Range<usize>) {
    let one = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let (text, query) = (one(text), one(query).to_lowercase());
    let found = found(&text, &query, 0).unwrap_or(0..0);
    let from = text[..found.start].char_indices().rev().nth(BEFORE).map_or(0, |(i, _)| i);
    // At the start of a word.
    let from = if from == 0 { 0 } else { text[from..found.start].find(' ').map_or(from, |space| from + space + 1) };
    let dots = if from == 0 { "" } else { "…" };
    let to = text[found.end..].char_indices().nth(120).map_or(text.len(), |(i, _)| found.end + i);
    let shift = |at: usize| at - from + dots.len();
    (format!("{dots}{}", &text[from..to]), shift(found.start)..shift(found.end))
}

/// In Unix seconds, from the time a message's id begins with.
fn sent_at(id: &str) -> Option<u64> {
    const DIGITS: &str = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let time = id.get(..10)?.chars().try_fold(0u64, |time, c| Some(time << 5 | DIGITS.find(c)? as u64))?;
    Some(time / 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuts_around_what_was_found() {
        let marked = |text: &str, query: &str| {
            let (line, mark) = cut(text, query);
            (line.clone(), line[mark].to_string())
        };
        assert_eq!(marked("Übrigens,\nja", "übrigens"), ("Übrigens, ja".into(), "Übrigens".into()));
        assert_eq!(marked("the train to Berlin leaves at nine", "NINE"), ("…Berlin leaves at nine".into(), "nine".into()));
        assert_eq!(marked("İstanbul \u{1F600} ok", "ok").1, "ok");
        assert_eq!(marked(&"x".repeat(5000), "y"), ("x".repeat(120), String::new()));
        assert_eq!(sent_at("01ARZ3NDEKTSV4RRFFQ69G5FAV"), Some(1469922850));
    }
}
