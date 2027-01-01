//! Emoji and stickers for a `:` and the letters after it.

use std::ops::Range;

use gpui::ClickEvent;
use gpui::Div;
use gpui::Entity;
use gpui::MouseButton;
use pz::api::stickers::NamedSticker;
use pz::api::stickers::named_stickers;
use pz::api::stickers::sticker_packs;
use session::kept::FACES;
use session::kept::SUGGEST_EMOJI;
use ui::clear;
use ui::emoji_called;

use super::*;
use crate::composer::stay;
use crate::shelf::Query;
use crate::stickers::ACROSS;
use crate::stickers::CELL;
use crate::stickers::Grid;
use crate::stickers::Picked;
use crate::stickers::WIDE;

const MOST: usize = 6;
const ROW: f32 = 34.;
const TITLE: f32 = 26.;

type Packs = Vec<(String, Vec<NamedSticker>)>;

pub struct Suggest {
    /// The `:` and what follows, in the text.
    range:    Range<usize>,
    /// How each is written, and the emoji.
    emoji:    Vec<(&'static str, &'static str)>,
    /// The stickers that follow them, and what is said about them.
    stickers: (Vec<StickerRecord>, SharedString),
    at:       usize,
    grid:     Entity<Grid>,
    packs:    Packs,
}

/// Where the `:` before the caret is, if a name may follow it.
fn begins(before: &str) -> Option<usize> {
    let start = before.rfind(|c: char| !c.is_alphanumeric() && !"_+-".contains(c)).filter(|&at| before[at..].starts_with(':'))?;
    // Not in a time or an address.
    before[..start].chars().next_back().is_none_or(|c| !c.is_alphanumeric()).then_some(start)
}

/// The emoji whose whole name was just closed with a `:`, and where it is.
fn closed(before: &str) -> Option<(Range<usize>, &'static str)> {
    let start = begins(before.strip_suffix(':')?)?;
    Some((start..before.len(), ui::emoji_named(&before[start + 1..before.len() - 1])?))
}

/// The emoji for a face like `:)` that the text ends with, and where it is.
pub(crate) fn face(text: &str) -> Option<(Range<usize>, &'static str)> {
    let start = text.rfind(char::is_whitespace).map_or(0, |at| at + text[at..].chars().next().map_or(1, char::len_utf8));
    let emoji = match &text[start..] {
        ":)" | ":-)" | "=)" => "🙂",
        ":(" | ":-(" | "=(" => "🙁",
        ":D" | ":-D" | "=D" => "😄",
        ";)" | ";-)" => "😉",
        ":P" | ":p" | ":-P" | ":-p" => "😛",
        ":O" | ":o" | ":-O" | ":-o" => "😮",
        ":'(" => "😢",
        ":*" | ":-*" => "😘",
        ":/" | ":-/" => "😕",
        ":|" | ":-|" => "😐",
        "XD" | "xD" => "😆",
        "B)" | "B-)" => "😎",
        ">:(" => "😠",
        "<3" => "❤️",
        "</3" => "💔",
        _ => return None,
    };
    Some((start..text.len(), emoji))
}

impl Suggest {
    fn count(&self) -> usize {
        self.emoji.len() + self.stickers.0.len()
    }

    fn fill(&mut self, query: &str, room: usize, cx: &mut Context<Conversation>) {
        self.emoji = emoji_called(&query.to_lowercase()).into_iter().take(MOST).collect();
        let query = Query::new(query);
        // Those that are called so, then those with such an emoji, then a pack that is called so.
        let all = || self.packs.iter().flat_map(|(_, all)| all);
        let mut found: Vec<_> = all().filter(|it| query.names(&it.name)).chain(all().filter(|it| query.finds(it))).collect();
        let pack = self.packs.iter().find(|(name, all)| found.is_empty() && !all.is_empty() && query.names(name));
        found.extend(pack.iter().flat_map(|(_, all)| all));
        let title = pack.map_or("Stickers".into(), |(name, _)| format!("Stickers from {name}"));
        let mut all: Vec<StickerRecord> = vec![];
        for it in found {
            if all.len() < room && !all.iter().any(|had| had.id == it.sticker.id) {
                all.push(it.sticker.clone());
            }
        }
        self.at = 0;
        if (&self.stickers.0, &*self.stickers.1) != (&all, &*title) {
            self.stickers = (all.clone(), title.into());
            self.grid.update(cx, |grid, cx| grid.fill(vec![(SharedString::default(), all)], cx));
        }
        self.point(cx);
    }

    /// Only one of all is chosen.
    fn point(&self, cx: &mut Context<Conversation>) {
        let at = self.at.checked_sub(self.emoji.len()).map_or((usize::MAX, 0), |at| (0, at));
        self.grid.update(cx, |grid, cx| {
            grid.at = at;
            cx.notify();
        });
    }
}

impl Conversation {
    /// After the text or the caret in it changed. `old` is the text before.
    pub(crate) fn suggest(&mut self, old: &str, window: &mut Frame, cx: &mut Context<Self>) {
        let field = self.composer.field.read(cx);
        let (text, caret) = (field.text().clone(), field.caret());
        let before = caret.map_or("", |at| &text[..at]);
        // Not where undoing brought the `:` back.
        let typed = before.ends_with(':') && old.len() + 1 == text.len() && old.starts_with(&before[..before.len() - 1]);
        if let Some((range, emoji)) = closed(before).filter(|_| typed) {
            self.composer.suggest = None;
            return self.composer.field.update(cx, |field, cx| field.write_over(range, emoji, cx));
        }
        // A space or a new line after a face makes it one, and undoing brings it back.
        let ended = before.ends_with([' ', '\n']) && old.len() + 1 == text.len() && old.starts_with(&before[..before.len() - 1]);
        if ended && FACES.is_on() && let Some((range, emoji)) = face(&before[..before.len() - 1]) {
            let (range, emoji) = (range.start..before.len(), [emoji, &before[range.end..]].concat());
            return self.composer.field.update(cx, |field, cx| field.write_over(range, &emoji, cx));
        }
        if !SUGGEST_EMOJI.is_on() {
            self.composer.suggest = None;
            return;
        }
        let start = begins(before).filter(|start| before.len() - start > 2);
        let Some(start) = start.filter(|start| self.composer.shut != Some(*start)) else {
            if start.is_none() {
                self.composer.shut = None;
            }
            self.composer.suggest = None;
            return;
        };
        let (range, query) = (start..before.len(), before[start + 1..].to_string());
        if self.composer.suggest.as_ref().is_some_and(|it| it.range == range && old == &*text) {
            return;
        }
        let room = self.sticker_room();
        let mut suggest = self.composer.suggest.take().unwrap_or_else(|| self.new_suggest(window, cx));
        suggest.range = range;
        suggest.fill(&query, room, cx);
        self.composer.suggest = Some(suggest);
    }

    /// How many stickers fit in the list. An edit takes none.
    fn sticker_room(&self) -> usize {
        let edits = self.composer.about.as_ref().is_some_and(|about| about.edit);
        if edits { 0 } else { (((self.column - 12.) / CELL) as usize).min(ACROSS) }
    }

    fn new_suggest(&self, window: &mut Frame, cx: &mut Context<Self>) -> Suggest {
        let grid = cx.new(Grid::new);
        cx.subscribe_in(&grid, window, |this, _, picked, window, cx| {
            if let Picked::Sticker(sticker, place) = picked
                && this.closed.is_none()
                && let Some(suggest) = this.composer.suggest.take()
            {
                this.composer.field.update(cx, |field, cx| field.write_over(suggest.range, "", cx));
                this.send_sticker(sticker.clone(), *place, window, cx);
            }
        })
        .detach();
        cx.observe(&grid, |this, grid, cx| {
            if let Some(suggest) = &mut this.composer.suggest
                && let (0, at) = grid.read(cx).at
                && suggest.at != suggest.emoji.len() + at
            {
                suggest.at = suggest.emoji.len() + at;
                cx.notify();
            }
        })
        .detach();
        let packs = cx.background_spawn(async { sticker_packs().into_iter().map(|it| (it.name, named_stickers(it.pack).unwrap_or_default())).collect::<Packs>() });
        cx.spawn(async move |this, cx| {
            let packs = packs.await;
            this.update(cx, |this, cx| {
                let room = this.sticker_room();
                if let Some(suggest) = &mut this.composer.suggest {
                    suggest.packs = packs;
                    let text = this.composer.field.read(cx).text().clone();
                    if let Some(query) = text.get(suggest.range.start + 1..suggest.range.end) {
                        let at = suggest.at;
                        suggest.fill(query, room, cx);
                        suggest.at = at;
                        suggest.point(cx);
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        Suggest { range: 0..0, emoji: vec![], stickers: Default::default(), at: 0, grid, packs: vec![] }
    }

    fn suggests(&self) -> bool {
        self.composer.suggest.as_ref().is_some_and(|it| it.count() > 0)
    }

    fn step_suggest(&mut self, by: isize, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if let Some(suggest) = &mut self.composer.suggest {
            suggest.at = (suggest.at as isize + by).rem_euclid(suggest.count() as isize) as usize;
            suggest.point(cx);
            let name = suggest.emoji.get(suggest.at).map_or("Sticker", |(name, _)| name);
            self.composer.field.update(cx, |field, cx| field.tell(name.into(), cx));
        }
        cx.notify();
    }

    fn take_suggested(&mut self, at: usize, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let Some(suggest) = &self.composer.suggest else { return };
        match suggest.emoji.get(at) {
            Some((_, emoji)) => {
                let (range, emoji) = (suggest.range.clone(), format!("{emoji} "));
                self.composer.suggest = None;
                self.composer.field.update(cx, |field, cx| field.write_over(range, &emoji, cx));
            },
            None => {
                let at = at - suggest.emoji.len();
                suggest.grid.update(cx, |grid, cx| grid.pick((0, at), cx));
            },
        }
    }

    /// The keys that are the list's while it is open.
    pub(crate) fn suggest_keys(&self, field: Div, cx: &mut Context<Self>) -> Div {
        if !self.suggests() {
            return field;
        }
        let at = self.composer.suggest.as_ref().map_or(0, |it| it.at);
        field
            .capture_action(cx.listener(|this, _: &ui::Up, _, cx| this.step_suggest(-1, cx)))
            .capture_action(cx.listener(|this, _: &ui::Down, _, cx| this.step_suggest(1, cx)))
            .capture_action(cx.listener(move |this, _: &ui::Submit, _, cx| this.take_suggested(at, cx)))
            .capture_action(cx.listener(move |this, _: &ui::FocusNext, _, cx| this.take_suggested(at, cx)))
            .capture_action(cx.listener(|this, _: &ui::Cancel, _, cx| {
                cx.stop_propagation();
                this.composer.shut = this.composer.suggest.take().map(|it| it.range.start);
                cx.notify();
            }))
    }

    pub(crate) fn suggested(&self, theme: Theme, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let suggest = self.composer.suggest.as_ref().filter(|it| it.count() > 0)?;
        let (card, edge, high) = (theme.card, theme.divider, theme.card_high);
        let rows = suggest.emoji.iter().enumerate().map(|(i, (name, emoji))| {
            let on = i == suggest.at;
            div()
                .id(*name)
                .role(Role::ListBoxOption)
                .aria_label(*name)
                .aria_selected(on)
                .relative()
                .h(px(ROW))
                .px(px(10.))
                .flex()
                .items_center()
                .gap(px(10.))
                .cursor_pointer()
                .child(surface(10., move |_, _| (if on { high } else { clear(high) }, clear(high))))
                .child(div().relative().w(px(24.)).text_size(px(19.)).child(*emoji))
                .child(div().relative().flex_1().truncate().child(format!(":{name}:")))
                .on_mouse_move(cx.listener(move |this, _, _, cx| {
                    if let Some(suggest) = this.composer.suggest.as_mut().filter(|it| it.at != i) {
                        suggest.at = i;
                        suggest.point(cx);
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.take_suggested(i, cx)))
        });
        let title = div().h(px(TITLE)).px(px(10.)).pt(px(6.)).truncate().text_size(px(12.)).line_height(px(16.)).text_color(theme.muted);
        let stickers = (!suggest.stickers.0.is_empty()).then(|| {
            div().child(title.child(suggest.stickers.1.clone())).child(div().h(px(CELL)).child(suggest.grid.clone()))
        });
        let list = div()
            .id("suggested")
            .role(Role::ListBox)
            .aria_label("Suggestions")
            .absolute()
            .left_0()
            .bottom(px(self.composer.space() - crate::composer::ABOVE + 6.))
            .w(px((WIDE + 12.).min(self.column)))
            .p(px(6.))
            .overflow_hidden()
            .occlude()
            .on_mouse_down(MouseButton::Left, stay)
            .child(surface(16., move |_, _| (card, edge)))
            .child(div().relative().children(rows).children(stickers));
        Some(list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_follows_a_colon_that_begins_a_word() {
        assert_eq!(begins("so :fir"), Some(3));
        assert_eq!(begins(":+1"), Some(0));
        assert_eq!(begins("at 10:30"), None);
        assert_eq!(begins("https://a"), None);
        assert_eq!(begins("a: b"), None);
        assert_eq!(closed("so :fire:"), Some((3..9, "🔥")));
        assert_eq!(closed("10:100:"), None);
        assert_eq!(face("so :)"), Some((3..5, "🙂")));
        assert_eq!(face("so\n<3"), Some((3..5, "❤️")));
        assert_eq!(face("(see http://a:/"), None);
        assert_eq!(face(":) "), None);
        assert_eq!(closed(":nothing_like_it:"), None);
    }
}
