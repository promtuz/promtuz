//! Search inside the open chat, in its header. The magnifier stretches into the field.

use gpui::FontWeight;
use gpui::HighlightStyle;
use gpui::StyledText;
use pz::chats::message::Message as Stored;
use ui::clear;
use ui::icon;
use ui::mix;

use super::*;

/// Between two keys of a word.
const PAUSE: Duration = Duration::from_millis(120);
// ponytail: nobody steps through more. Counting them all would need the count from core.
const MOST: usize = 5000;
const SIDE: f32 = 34.;
const EDGE: f32 = 10.;
/// Of the button beside the magnifier.
const MORE: f32 = 34.;
/// From one button to the next.
const STEP: f32 = 32.;

pub struct Find {
    pub field: Entity<TextField>,
    query:   SharedString,
    /// The messages that were found, the newest first.
    hits:    Vec<String>,
    at:      usize,
    /// The number that `at` replaces, and how far.
    was:     usize,
    turn:    Motion,
    /// They are what the query before this one found.
    stale:   bool,
    /// That one or this one found nothing.
    nothing: bool,
    /// Ends the search when dropped.
    task:    Option<Task<()>>,
    open:    bool,
    shown:   Motion,
}

impl Find {
    /// `false` once it has closed.
    pub fn step(&mut self, moving: &mut bool, dt: f32) -> bool {
        *moving |= self.shown.step(self.open as u8 as f32, dt) | self.turn.step(1., dt);
        self.open || self.shown.get() > 0.
    }
}

impl Conversation {
    pub fn find(&mut self, window: &mut Frame, cx: &mut Context<Self>) {
        if self.picks.on() {
            return;
        }
        let find = self.find.get_or_insert_with(|| {
            let field = cx.new(|cx| TextField::new("Search this chat", 64, window, cx));
            cx.observe(&field, |this, field, cx| this.look(field.read(cx).text().clone(), cx)).detach();
            cx.subscribe_in(&field, window, |this, field, event, window, cx| match event {
                FieldEvent::Submit if field.focus_handle(cx).is_focused(window) => this.next(false, cx),
                FieldEvent::Submit | FieldEvent::Paste(_) => {},
                FieldEvent::Cancel => this.end_find(window, cx),
            })
            .detach();
            Find {
                field,
                query: SharedString::default(),
                hits: vec![],
                at: 0,
                was: 0,
                turn: Motion::smooth(1., 0.3),
                stale: false,
                nothing: false,
                task: None,
                open: false,
                shown: Motion::smooth(0., 0.35),
            }
        });
        if !std::mem::replace(&mut find.open, true) {
            // It looks again: closing ended that.
            find.query = SharedString::default();
        }
        find.field.update(cx, |field, cx| field.set_text(field.text().clone(), cx));
        find.field.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn end_find(&mut self, window: &mut Frame, cx: &mut Context<Self>) {
        if self.close_find(cx) {
            self.focus(window, cx);
        }
    }

    /// Closes what is open in the header, if anything is.
    pub fn back(&mut self, cx: &mut Context<Self>) -> bool {
        self.end_picks(cx) || self.close_find(cx)
    }

    /// Whether it was open.
    pub(crate) fn close_find(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(find) = self.find.as_mut().filter(|find| find.open) else { return false };
        (find.open, find.task) = (false, None);
        cx.notify();
        true
    }

    /// 1 while the search fills the header.
    pub(crate) fn finding(&self) -> f32 {
        self.find.as_ref().map_or(0., |find| find.shown.get().clamp(0., 1.))
    }

    /// 1 while the header has something else to show than the name.
    pub fn covered(&self) -> f32 {
        self.finding().max(self.picks.shown())
    }

    /// What the header has at this width besides the name.
    pub fn bar(&self, width: f32, theme: Theme, window: &Frame, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let picking = self.picks.shown();
        let find = (picking < 1.).then(|| div().absolute().size_full().opacity(1. - picking).child(self.find_bar(width, theme, window, cx)));
        div().absolute().size_full().children(find).children((picking > 0.).then(|| self.pick_bar(theme, cx)))
    }

    fn look(&mut self, text: SharedString, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_mut().filter(|find| find.query != text) else { return };
        find.query = text;
        cx.notify();
        let query = find.query.trim().to_string();
        let Some(chat) = <[u8; 16]>::try_from(&*self.chat).ok().filter(|_| !query.is_empty()) else {
            (find.hits, find.task, find.nothing) = (vec![], None, false);
            return;
        };
        find.stale = true;
        find.task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            let mut next = Some(String::new());
            let mut here = None;
            while let Some(before) = next.take() {
                let query = query.clone();
                let look = cx.background_spawn(async move {
                    let (rows, next) = Stored::search_some(Some(&chat), &query, &before).unwrap_or_default();
                    (rows.into_iter().map(|(row, _)| row.id.to_string()).collect::<Vec<_>>(), next)
                });
                let (hits, on) = look.await;
                let shown = this.update(cx, |this, cx| {
                    let Some(find) = &mut this.find else { return };
                    if std::mem::take(&mut find.stale) {
                        here = std::mem::take(&mut find.hits).into_iter().nth(find.at);
                        find.at = 0;
                    }
                    let first = find.hits.is_empty() && !hits.is_empty();
                    find.hits.extend(hits);
                    find.hits.truncate(MOST);
                    next = on.filter(|_| find.hits.len() < MOST);
                    find.nothing = find.hits.is_empty() && (find.nothing || next.is_none());
                    if next.is_none() {
                        find.task = None;
                    }
                    if first {
                        // One more letter doesn't leave a message that still matches.
                        find.at = here.take().and_then(|here| find.hits.iter().position(|hit| *hit == here)).unwrap_or(0);
                        let hit = find.hits[find.at].clone();
                        this.jump(hit, cx);
                    }
                    cx.notify();
                });
                if shown.is_err() {
                    return;
                }
            }
        }));
    }

    /// The one before, or the one after. A held key waits for what it jumps to.
    fn next(&mut self, newer: bool, cx: &mut Context<Self>) {
        let find = self.find.as_mut().filter(|find| find.open && !find.stale && !find.hits.is_empty() && !self.jumping);
        let Some(find) = find else { return };
        let count = find.hits.len();
        find.was = find.at;
        find.at = (find.at + if newer { count - 1 } else { 1 }) % count;
        if find.at != find.was {
            find.turn.jump(0.);
        }
        let hit = find.hits[find.at].clone();
        self.jump(hit, cx);
    }

    /// Where a message first says what is searched for.
    pub(crate) fn word(&self, id: &str) -> Option<usize> {
        let query = self.find.as_ref().filter(|find| find.open).map_or(&self.sought, |find| &find.query);
        found(&self.text(id), &query.trim().to_lowercase(), 0).map(|part| part.start)
    }

    /// The words to mark in a message, in small letters, and how strongly.
    pub(crate) fn mark(&self, message: &Message) -> (SharedString, f32) {
        let find = self.find.as_ref().filter(|_| matches!(message.kind, Kind::Text | Kind::Emoji | Kind::Media));
        let Some(find) = find else { return Default::default() };
        let current = !find.stale && find.hits.get(find.at) == Some(&message.id);
        (find.query.trim().to_lowercase().into(), self.finding() * if current { 0.5 } else { 0.22 })
    }

    /// A file's name.
    pub(crate) fn marked(&self, message: &Message, name: &SharedString, theme: Theme) -> StyledText {
        let (query, strong) = self.mark(message);
        let back = HighlightStyle { background_color: Some(Rgba { a: strong, ..theme.accent }.into()), ..Default::default() };
        StyledText::new(name.clone()).with_highlights(found(name, &query, 0).map(|part| (part, back)))
    }

    /// The magnifier in a header this wide, or what it has become.
    fn find_bar(&self, width: f32, theme: Theme, window: &Frame, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let shown = self.finding();
        let within = |closed: f32, open: f32| px(closed + (open - closed) * shown);
        let focused = self.find.as_ref().is_some_and(|find| find.field.focus_handle(cx).is_focused(window));
        let page = if theme.card == theme.page { theme.grouped_page } else { theme.page };
        let (high, accent) = (theme.card_high, theme.accent);
        let edge = mix(clear(accent), accent, if focused { shown } else { 0. });
        let field = div()
            .id("find")
            .role(if self.find.is_some() { Role::Search } else { Role::Button })
            .aria_label("Search this chat")
            .absolute()
            .top(px((52. - SIDE) / 2.))
            .left(within(width - EDGE - SIDE - MORE, 12.))
            .right(within(EDGE + MORE, EDGE + 3. * STEP + 4.))
            .h(px(SIDE))
            .overflow_hidden()
            .hover(|style| style)
            .child(surface(13., move |over, _| (mix(if over { high } else { clear(high) }, page, shown), edge)))
            .child(gpui::svg().path(icon::actions::outlined::SEARCH).absolute().left(px(8.)).top(px(8.)).size(px(18.)).text_color(mix(theme.text, theme.muted, shown)))
            .children(self.find.as_ref().map(|find| self.inside(find, theme)))
            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| match &this.find {
                Some(find) if find.open => find.field.focus_handle(cx).focus(window, cx),
                // The second click of two on what was here.
                _ if event.click_count() > 1 => {},
                _ => this.find(window, cx),
            }));
        let field = if self.find.is_some() { field.cursor_text() } else { field.cursor_pointer() };
        let some = self.find.as_ref().is_some_and(|find| find.hits.len() > 1);
        let buttons = self.find.is_some().then(|| {
            [
                button("Earlier", icon::morph::outlined::CHEVRON_UP, 2., shown, some, theme).on_click(cx.listener(|this, _, _, cx| this.next(false, cx))),
                button("Later", icon::morph::outlined::CHEVRON_DOWN, 1., shown, some, theme).on_click(cx.listener(|this, _, _, cx| this.next(true, cx))),
                button("Close search", icon::morph::outlined::CLOSE, 0., shown, true, theme).on_click(cx.listener(|this, event: &gpui::ClickEvent, window, cx| {
                    // The second click of two on the magnifier lands here.
                    match this.find.as_ref().is_some_and(|find| find.open) {
                        true if event.click_count() > 1 => {},
                        true => this.end_find(window, cx),
                        false => this.find(window, cx),
                    }
                })),
            ]
        });
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .on_action(cx.listener(|this, _: &ui::Up, _, cx| this.next(false, cx)))
            .on_action(cx.listener(|this, _: &ui::Down, _, cx| this.next(true, cx)))
            .on_action(cx.listener(|this, _: &ui::NewLine, _, cx| this.next(true, cx)))
            .child(field)
            .children(buttons.into_iter().flatten())
    }

    /// The text, and which of the messages this is.
    fn inside(&self, find: &Find, theme: Theme) -> impl IntoElement + use<> {
        let turn = find.turn.get().clamp(0., 1.);
        let number = number(find.at + 1, find.was + 1, turn, find.hits.len().to_string().len() as f32 * 8.);
        let more = if find.hits.len() == MOST { "+" } else { "" };
        let count = div().min_w_0().overflow_hidden().flex().text_size(px(12.5)).text_color(theme.muted);
        let count = match () {
            _ if find.nothing => count.child("Nothing found"),
            _ if find.hits.is_empty() => count,
            _ => count.child(number).child(format!("\u{a0}of {}{more}", find.hits.len())),
        };
        let text = div()
            .relative()
            .flex_1()
            .min_w(px(70.))
            .overflow_hidden()
            .child(find.field.clone());
        div()
            .absolute()
            .left(px(SIDE))
            .right(px(11.))
            .top(px(7.))
            .h(px(20.))
            .flex()
            .gap(px(8.))
            .overflow_hidden()
            .text_size(px(14.))
            .line_height(px(20.))
            .text_color(theme.text)
            .font_weight(FontWeight::NORMAL)
            .opacity((self.finding() * 2. - 1.).max(0.))
            .child(text)
            .child(count)
    }
}

/// In a header, so many places from its right. They come in one after the other.
pub fn button(name: &'static str, icon: &'static str, place: f32, shown: f32, on: bool, theme: Theme) -> gpui::Stateful<gpui::Div> {
    let come = (shown * 1.6 - place * 0.2).clamp(0., 1.);
    let high = theme.card_high;
    div()
        .id(name)
        .role(Role::Button)
        .aria_label(name)
        .absolute()
        .top(px((52. - SIDE) / 2. + 2.))
        .right(px(EDGE + place * STEP - (1. - come) * 8.))
        .size(px(30.))
        .opacity(come * if on { 1. } else { 0.35 })
        .flex()
        .items_center()
        .justify_center()
        .hover(|style| style)
        .child(surface(11., move |over, _| (if over && on { high } else { clear(high) }, clear(high))))
        .child(gpui::svg().path(icon).relative().size(px(18.)).text_color(theme.text))
        .on_mouse_down(MouseButton::Left, composer::stay)
}

/// A number that rolls in, `turn` of the way, over the one it replaces.
pub fn number(now: usize, was: usize, turn: f32, wide: f32) -> gpui::Div {
    let slide = if now > was { 1. } else { -1. };
    let digits = |number: usize, shown: f32, top: f32| div().absolute().right_0().top(px(top)).opacity(shown).child(number.to_string());
    div()
        .relative()
        .flex_none()
        .w(px(wide))
        .h(px(20.))
        .child(digits(now, turn, (1. - turn) * 9. * slide))
        .when(turn < 1., |number| number.child(digits(was, 1. - turn, turn * -9. * slide)))
}

/// The first place after `from` that says `query`, which is in small letters.
pub fn found(text: &str, query: &str, from: usize) -> Option<Range<usize>> {
    let ends = |start: usize| {
        let mut left = query;
        for (i, c) in text[start..].char_indices() {
            for small in c.to_lowercase() {
                left = left.strip_prefix(small)?;
                if left.is_empty() {
                    return Some(start + i + c.len_utf8());
                }
            }
        }
        None
    };
    text[from..].char_indices().find_map(|(i, _)| Some(from + i..ends(from + i)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_whatever_its_case() {
        assert_eq!(found("Über uns, über euch", "über", 0), Some(0..5));
        assert_eq!(found("Über uns, über euch", "über", 5), Some(11..16));
        assert_eq!(found("aaa", "aa", 2), None);
        assert_eq!(found("İi", "i", 3), None);
        assert_eq!(found("x", "", 0), None);
    }
}
