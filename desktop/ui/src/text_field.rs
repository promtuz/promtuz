//! Editable text, in one line or several. The caller draws whatever is around it.

use std::ops::Range;
use std::time::Instant;

use gpui::App;
use gpui::Bounds;
use gpui::ClipboardEntry;
use gpui::ClipboardItem;
use gpui::Context;
use gpui::CursorStyle;
use gpui::ElementInputHandler;
use gpui::Entity;
use gpui::EntityInputHandler;
use gpui::EventEmitter;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::KeyBinding;
use gpui::MouseButton;
use gpui::MouseDownEvent;
use gpui::MouseMoveEvent;
use gpui::Pixels;
use gpui::Point;
use gpui::Role;
use gpui::ScrollEvent;
use gpui::SharedString;
use gpui::TextRun;
use gpui::UTF16Selection;
use gpui::UnderlineStyle;
use gpui::Window;
use gpui::actions;
use gpui::canvas;
use gpui::div;
use gpui::fill;
use gpui::point;
use gpui::prelude::*;
use gpui::px;
use unicode_segmentation::UnicodeSegmentation as _;

use crate::Motion;
use crate::Paragraph;
use crate::Theme;
use crate::clear;
use crate::focused;
use crate::frame_time;
use crate::mix;
use crate::surface;

actions!(text_field, [
    Backspace, Delete, DeleteWord, Left, Right, WordLeft, WordRight, Home, End, SelectLeft, SelectRight,
    SelectWordLeft, SelectWordRight, SelectHome, SelectEnd, SelectAll, Copy, Cut, Paste, Submit, Cancel,
    Up, Down, SelectUp, SelectDown, NewLine, Send, Undo, Redo,
]);

const CONTEXT: &str = "TextField";

pub(crate) fn bind_keys(cx: &mut App) {
    let context = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, context),
        KeyBinding::new("shift-backspace", Backspace, context),
        KeyBinding::new("delete", Delete, context),
        KeyBinding::new("left", Left, context),
        KeyBinding::new("right", Right, context),
        KeyBinding::new("shift-left", SelectLeft, context),
        KeyBinding::new("shift-right", SelectRight, context),
        KeyBinding::new("home", Home, context),
        KeyBinding::new("end", End, context),
        KeyBinding::new("shift-home", SelectHome, context),
        KeyBinding::new("shift-end", SelectEnd, context),
        KeyBinding::new("up", Up, context),
        KeyBinding::new("down", Down, context),
        KeyBinding::new("shift-up", SelectUp, context),
        KeyBinding::new("shift-down", SelectDown, context),
        KeyBinding::new("enter", Submit, context),
        KeyBinding::new("shift-enter", NewLine, context),
        KeyBinding::new("alt-enter", NewLine, context),
        KeyBinding::new("escape", Cancel, context),
    ]);
    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("cmd-enter", Send, context),
        KeyBinding::new("cmd-z", Undo, context),
        KeyBinding::new("cmd-shift-z", Redo, context),
        KeyBinding::new("cmd-a", SelectAll, context),
        KeyBinding::new("cmd-c", Copy, None),
        KeyBinding::new("cmd-x", Cut, context),
        KeyBinding::new("cmd-v", Paste, context),
        KeyBinding::new("alt-backspace", DeleteWord, context),
        KeyBinding::new("alt-left", WordLeft, context),
        KeyBinding::new("alt-right", WordRight, context),
        KeyBinding::new("alt-shift-left", SelectWordLeft, context),
        KeyBinding::new("alt-shift-right", SelectWordRight, context),
        KeyBinding::new("cmd-left", Home, context),
        KeyBinding::new("cmd-right", End, context),
        KeyBinding::new("cmd-shift-left", SelectHome, context),
        KeyBinding::new("cmd-shift-right", SelectEnd, context),
    ]);
    #[cfg(not(target_os = "macos"))]
    cx.bind_keys([
        KeyBinding::new("ctrl-enter", Send, context),
        KeyBinding::new("ctrl-z", Undo, context),
        KeyBinding::new("ctrl-shift-z", Redo, context),
        KeyBinding::new("ctrl-y", Redo, context),
        KeyBinding::new("ctrl-a", SelectAll, context),
        KeyBinding::new("ctrl-c", Copy, None),
        KeyBinding::new("ctrl-x", Cut, context),
        KeyBinding::new("ctrl-v", Paste, context),
        KeyBinding::new("ctrl-backspace", DeleteWord, context),
        KeyBinding::new("ctrl-left", WordLeft, context),
        KeyBinding::new("ctrl-right", WordRight, context),
        KeyBinding::new("ctrl-shift-left", SelectWordLeft, context),
        KeyBinding::new("ctrl-shift-right", SelectWordRight, context),
    ]);
}

pub enum FieldEvent {
    /// Enter, or the field lost focus.
    Submit,
    /// Escape.
    Cancel,
    /// Pictures or files, for a field of many rows.
    Paste(ClipboardItem),
}

pub struct TextField {
    label:     SharedString,
    max_chars: usize,
    reject_overflow: bool,
    secret: bool,
    /// The most it grows to before it scrolls. Enter still submits.
    max_rows:  usize,
    focus:     FocusHandle,
    text:      SharedString,
    /// Byte offsets. The caret is at `head`; the selection runs from it to `anchor`.
    head:      usize,
    anchor:    usize,
    /// What an input method is still composing.
    marked:    Option<Range<usize>>,
    scroll:    Point<Pixels>,
    /// Whether the caret has to be in view, until the wheel moves the text away from it.
    follow:    bool,
    laid:      Option<Paragraph>,
    bounds:    Bounds<Pixels>,
    dragging:  bool,
    past:      Vec<Edit>,
    undone:    Vec<Edit>,
    /// Where the last edit ended while it was plain typing, which one undo takes back together.
    typed:     Option<usize>,
    /// How far right Up and Down stay over shorter rows.
    column:    Option<Pixels>,
    caret:     [Motion; 2],
    drawn:     Option<Instant>,
    /// What is marked in the list it searches, and the text that was for.
    option:    Option<(SharedString, SharedString)>,
}

/// The text and selection to go back to.
struct Edit {
    text:   SharedString,
    head:   usize,
    anchor: usize,
}

impl EventEmitter<FieldEvent> for TextField {}

pub struct Overflow;
impl EventEmitter<Overflow> for TextField {}

impl Focusable for TextField {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TextField {
    pub fn new(label: &'static str, max_chars: usize, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle().tab_stop(true);
        // Switching to another app blurs too, and must not save half a name.
        cx.on_blur(&focus, window, |this: &mut Self, window, cx| {
            if window.is_window_active() && this.is_single() {
                cx.emit(FieldEvent::Submit);
            }
        })
        .detach();
        Self {
            label: label.into(),
            max_chars,
            reject_overflow: false,
            secret: false,
            max_rows: 1,
            focus,
            text: SharedString::default(),
            head: 0,
            anchor: 0,
            marked: None,
            scroll: Point::default(),
            follow: true,
            laid: None,
            bounds: Bounds::default(),
            dragging: false,
            past: vec![],
            undone: vec![],
            typed: None,
            column: None,
            caret: [0, 1].map(|_| Motion::smooth(0., 0.15)),
            drawn: None,
            option: None,
        }
    }

    /// Reject a whole insertion rather than silently dropping its tail.
    pub fn reject_overflow(mut self) -> Self {
        self.reject_overflow = true;
        self
    }

    pub fn password(mut self) -> Self {
        self.secret = true;
        self.reject_overflow()
    }

    fn display(&self) -> SharedString {
        if self.secret { "•".repeat(self.text.chars().count()).into() } else { self.text.clone() }
    }

    fn shown_at(&self, at: usize) -> usize {
        if self.secret { self.text[..at].chars().count() * "•".len() } else { at }
    }

    fn shown_range(&self, range: Range<usize>) -> Range<usize> {
        self.shown_at(range.start)..self.shown_at(range.end)
    }

    /// Grows with its text up to `rows`.
    pub fn rows(mut self, rows: usize) -> Self {
        self.max_rows = rows;
        self
    }

    /// How many rows it shows in this width, at this size of text.
    pub fn rows_in(&self, width: Pixels, font_size: Pixels, window: &Window) -> usize {
        let run = TextRun { len: self.text.len(), ..window.text_style().to_run(0) };
        Paragraph::new(self.text.clone(), font_size, px(1.), &[run], Some(width), window).rows().min(self.max_rows)
    }

    /// Where the text starts on screen.
    fn origin(&self) -> Point<Pixels> {
        self.bounds.origin - self.scroll
    }

    pub fn text(&self) -> &SharedString {
        &self.text
    }

    /// For screen readers, which follow the keyboard and that stays here.
    pub fn tell(&mut self, option: SharedString, cx: &mut Context<Self>) {
        self.option = Some((self.text.clone(), option));
        cx.notify();
    }

    /// Replaces the text and selects all of it.
    pub fn set_text(&mut self, text: SharedString, cx: &mut Context<Self>) {
        (self.anchor, self.head) = (0, text.len());
        self.text = text;
        self.marked = None;
        self.scroll = Point::default();
        // The caret is there at once.
        self.bounds = Bounds::default();
        self.follow = true;
        self.past.clear();
        self.undone.clear();
        self.typed = None;
        self.column = None;
        cx.notify();
    }

    /// Writes over the selection.
    pub fn insert(&mut self, text: &str, cx: &mut Context<Self>) {
        self.replace(self.selection(), text, cx);
    }

    pub fn write_over(&mut self, range: Range<usize>, text: &str, cx: &mut Context<Self>) {
        self.replace(range, text, cx);
    }

    /// Where writing goes on, unless some of it is selected or still composed.
    pub fn caret(&self) -> Option<usize> {
        (!self.has_selection() && self.marked.is_none()).then_some(self.head)
    }

    pub fn deselect(&mut self, cx: &mut Context<Self>) {
        self.anchor = self.head;
        cx.notify();
    }

    pub fn has_selection(&self) -> bool {
        self.head != self.anchor
    }

    fn selection(&self) -> Range<usize> {
        self.head.min(self.anchor)..self.head.max(self.anchor)
    }

    fn go(&mut self, to: usize, select: bool, cx: &mut Context<Self>) {
        self.head = to;
        self.follow = true;
        self.typed = None;
        self.column = None;
        if !select {
            self.anchor = to;
        }
        cx.notify();
    }

    fn before(&self, at: usize) -> usize {
        self.text[..at].grapheme_indices(true).next_back().map_or(0, |(i, _)| i)
    }

    fn after(&self, at: usize) -> usize {
        self.text[at..].graphemes(true).next().map_or(at, |g| at + g.len())
    }

    fn word_before(&self, at: usize) -> usize {
        self.text[..at].split_word_bound_indices().rfind(|(_, word)| !word.trim().is_empty()).map_or(0, |(i, _)| i)
    }

    fn word_after(&self, at: usize) -> usize {
        let word = self.text[at..].split_word_bound_indices().find(|(_, word)| !word.trim().is_empty());
        word.map_or(self.text.len(), |(i, word)| at + i + word.len())
    }

    /// Deletes the selection, or up to `to` when there is none.
    fn delete_to(&mut self, to: usize, cx: &mut Context<Self>) {
        if self.head == self.anchor {
            self.anchor = to;
        }
        self.replace(self.selection(), "", cx);
    }

    fn is_single(&self) -> bool {
        self.max_rows == 1
    }

    /// Its row's ends, or the text's while it isn't laid out.
    fn row(&self) -> Range<usize> {
        if self.secret { return 0..self.text.len() }
        self.laid().map_or(0..self.text.len(), |laid| laid.row(self.head))
    }

    /// A row up or down, and to the very start or end past the last one.
    fn climb(&mut self, by: f32, select: bool, cx: &mut Context<Self>) {
        if self.is_single() || (by < 0. || select) && self.text.is_empty() {
            return cx.propagate();
        }
        let Some(laid) = self.laid() else { return };
        let (at, end) = (laid.position(self.head), if by < 0. { 0 } else { self.text.len() });
        let column = self.column.unwrap_or(at.x);
        let row = laid.size().height / laid.rows() as f32;
        let to = point(column, at.y + row * (by + 0.5));
        let to = if to.y < px(0.) || to.y > laid.size().height { end } else { laid.index_at(to) };
        self.go(to, select, cx);
        self.column = Some(column);
    }

    fn edit(&self) -> Edit {
        Edit { text: self.text.clone(), head: self.head, anchor: self.anchor }
    }

    fn step_back(&mut self, redo: bool, cx: &mut Context<Self>) {
        let edit = if redo { self.undone.pop() } else { self.past.pop() };
        let Some(edit) = edit else { return };
        let now = self.edit();
        if redo { self.past.push(now) } else { self.undone.push(now) }
        (self.text, self.anchor, self.marked) = (edit.text, edit.anchor, None);
        self.go(edit.head, true, cx);
    }

    /// Returns how many bytes of `new` fit.
    fn replace(&mut self, range: Range<usize>, new: &str, cx: &mut Context<Self>) -> usize {
        let rest = self.text[..range.start].chars().count() + self.text[range.end..].chars().count();
        let many = !self.is_single();
        let new = new.replace("\r\n", "\n").replace('\t', "    ");
        let new = new.chars().filter(|&c| !c.is_control() || many && c == '\n');
        let available = self.max_chars.saturating_sub(rest);
        let mut input = new;
        let new: String = input.by_ref().take(available).collect();
        if self.reject_overflow && input.next().is_some() {
            cx.emit(Overflow);
            return 0;
        }
        if range.is_empty() && new.is_empty() {
            return 0;
        }
        // A word is one step, and so is all that an input method composes.
        let goes_on = self.marked.is_some() || range.is_empty() && self.typed == Some(range.start);
        if !self.secret && !goes_on {
            self.past.push(self.edit());
            self.past.drain(..self.past.len().saturating_sub(200));
        }
        self.undone.clear();
        self.follow = true;
        self.column = None;
        self.text = [&self.text[..range.start], &new, &self.text[range.end..]].concat().into();
        self.head = range.start + new.len();
        self.anchor = self.head;
        self.marked = None;
        self.typed = (new.graphemes(true).count() == 1 && !new.trim().is_empty()).then_some(self.head);
        cx.notify();
        new.len()
    }

    fn copy(&self, cx: &mut Context<Self>) {
        if self.secret { return }
        if self.head == self.anchor {
            // Whatever is around it may have something to copy.
            cx.propagate();
        } else {
            cx.write_to_clipboard(ClipboardItem::new_string(self.text[self.selection()].to_string()));
        }
    }

    fn index_at(&self, position: Point<Pixels>) -> usize {
        let i = self.laid().map_or(0, |laid| laid.index_at(position - self.origin()));
        if self.secret {
            self.text.char_indices().nth(i / "•".len()).map_or(self.text.len(), |(at, _)| at)
        } else {
            i
        }
    }

    /// `None` while the text is newer than what was last drawn.
    fn laid(&self) -> Option<&Paragraph> {
        self.laid.as_ref().filter(|laid| laid.text == self.display())
    }

    fn wheel(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let room = self.laid.as_ref().map_or(px(0.), |laid| laid.size().height) - self.bounds.size.height;
        if room > px(0.) {
            let by = event.delta.pixel_delta(window.line_height()).y;
            self.scroll.y = (self.scroll.y - by).clamp(px(0.), room);
            self.follow = false;
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let at = self.index_at(event.position);
        self.dragging = event.click_count == 1;
        match event.click_count {
            2 if !self.secret => {
                let under = self.laid().and_then(|laid| laid.under(event.position - self.origin()));
                let mut words = self.text.split_word_bound_indices();
                if let Some((i, word)) = words.rfind(|(i, _)| *i <= under.unwrap_or(at.saturating_sub(1))) {
                    let end = i + word.len();
                    self.anchor = i;
                    self.go(end, true, cx);
                }
            },
            2 | 3 => {
                let row = self.row();
                self.anchor = row.start;
                self.go(row.end, true, cx);
            },
            4.. => {
                self.anchor = 0;
                self.go(self.text.len(), true, cx);
            },
            _ => self.go(at, event.modifiers.shift, cx),
        }
    }

    fn utf8_offset(&self, offset: usize) -> usize {
        let mut units = 0;
        let past = |(_, c): &(usize, char)| {
            units += c.len_utf16();
            units > offset
        };
        self.text.char_indices().find(past).map_or(self.text.len(), |(i, _)| i)
    }

    fn utf16_offset(&self, offset: usize) -> usize {
        self.text[..offset].encode_utf16().count()
    }

    fn utf8_range(&self, range: &Range<usize>) -> Range<usize> {
        let start = self.utf8_offset(range.start);
        start..self.utf8_offset(range.end).max(start)
    }

    fn utf16_range(&self, range: &Range<usize>) -> Range<usize> {
        self.utf16_offset(range.start)..self.utf16_offset(range.end)
    }

    fn target(&self, range: Option<Range<usize>>) -> Range<usize> {
        range.map(|r| self.utf8_range(&r)).or(self.marked.clone()).unwrap_or(self.selection())
    }

    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let style = window.text_style();
        let run = |len, underline| TextRun {
            len,
            font: style.font(),
            color: style.color,
            background_color: None,
            underline,
            strikethrough: None,
        };
        let shown = self.display();
        let marked = self.shown_range(self.marked.clone().unwrap_or(0..0));
        let underline = UnderlineStyle { color: Some(style.color), thickness: px(1.), wavy: false };
        let runs: Vec<_> = [
            run(marked.start, None),
            run(marked.len(), Some(underline)),
            run(shown.len() - marked.end, None),
        ]
        .into_iter()
        .filter(|run| run.len > 0)
        .collect();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let row = window.line_height();
        let width = (!self.is_single()).then_some(bounds.size.width);
        let laid = Paragraph::new(shown, font_size, row, &runs, width, window);

        let caret = laid.position(self.shown_at(self.head));
        // Leaves the caret in view, and no more room after the text than it needs.
        let keep = |scroll: Pixels, caret: Pixels, after: Pixels, room: Pixels, all: Pixels| {
            let scroll = if self.follow { scroll.min(caret).max(caret + after - room) } else { scroll };
            scroll.min(all - room).max(px(0.))
        };
        let (room, all) = (bounds.size, laid.size());
        self.scroll.x = match width {
            None => keep(self.scroll.x, caret.x, px(2.), room.width, all.width + px(2.)),
            Some(_) => px(0.),
        };
        self.scroll.y = keep(self.scroll.y, caret.y, row, room.height, all.height);
        let origin = bounds.origin - self.scroll;
        let focused = self.focus.is_focused(window);
        let accent = Theme::of(window).accent;

        // It glides to where it is going, except when it comes from somewhere else entirely.
        let dt = if focused && self.bounds == bounds { frame_time(self.drawn, cx) } else { f32::INFINITY };
        let moving = self.caret[0].step(caret.x.into(), dt) | self.caret[1].step(caret.y.into(), dt);
        self.drawn = moving.then(|| cx.background_executor().now());
        if moving {
            window.request_animation_frame();
        }
        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            if focused {
                let selection = self.shown_range(self.selection());
                if selection.is_empty() {
                    let at = origin + point(px(self.caret[0].get()), px(self.caret[1].get()));
                    window.paint_quad(fill(Bounds::new(at, gpui::size(px(1.5), row)), accent));
                }
                for mut part in laid.boxes(&selection) {
                    part.origin += origin;
                    window.paint_quad(fill(part, gpui::Rgba { a: 0.3, ..accent }));
                }
            }
            laid.paint(origin, window, cx);
        });
        self.laid = Some(laid);
        self.bounds = bounds;
    }
}

impl EntityInputHandler for TextField {
    fn text_for_range(
        &mut self, range: Range<usize>, actual: &mut Option<Range<usize>>, _: &mut Window, _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.utf8_range(&range);
        actual.replace(self.utf16_range(&range));
        if self.secret { None } else { Some(self.text[range].to_string()) }
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        let range = self.utf16_range(&self.selection());
        Some(UTF16Selection { range, reversed: self.head < self.anchor })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|range| self.utf16_range(range))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self, range: Option<Range<usize>>, new: &str, _: &mut Window, cx: &mut Context<Self>,
    ) {
        self.replace(self.target(range), new, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self, range: Option<Range<usize>>, new: &str, selected: Option<Range<usize>>, _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.target(range);
        let start = range.start;
        let len = self.replace(range, new, cx);
        self.marked = (len > 0).then_some(start..start + len);
        if let Some(selected) = selected {
            let base = self.utf16_offset(start);
            let selected = self.utf8_range(&(base + selected.start..base + selected.end));
            (self.anchor, self.head) = (selected.start.min(start + len), selected.end.min(start + len));
        }
    }

    fn bounds_for_range(
        &mut self, range: Range<usize>, bounds: Bounds<Pixels>, _: &mut Window, _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let laid = self.laid()?;
        let range = self.shown_range(self.utf8_range(&range));
        let origin = bounds.origin - self.scroll;
        let (from, to) = (laid.position(range.start), laid.position(range.end));
        let to = if to.y == from.y { to } else { from };
        Some(Bounds::from_corners(origin + from, origin + to + point(px(0.), laid.size().height / laid.rows() as f32)))
    }

    fn character_index_for_point(
        &mut self, at: Point<Pixels>, _: &mut Window, _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.utf16_offset(self.index_at(at)))
    }
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.option.take_if(|(text, _)| *text != self.text || !self.focus.is_focused(window));
        let field: Entity<Self> = cx.entity();
        div()
            .id("text-field")
            .role(Role::TextInput)
            .aria_label(self.label.clone())
            .aria_value(self.display())
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .cursor(CursorStyle::IBeam)
            .w_full()
            .when(self.is_single(), |field| field.h(window.line_height()))
            .when(!self.is_single(), |field| field.h_full())
            .on_action(cx.listener(|f, _: &Backspace, _, cx| f.delete_to(f.before(f.head), cx)))
            .on_action(cx.listener(|f, _: &Delete, _, cx| f.delete_to(f.after(f.head), cx)))
            .on_action(cx.listener(|f, _: &DeleteWord, _, cx| f.delete_to(f.word_before(f.head), cx)))
            .on_action(cx.listener(|f, _: &Left, _, cx| {
                let to = if f.head == f.anchor { f.before(f.head) } else { f.selection().start };
                f.go(to, false, cx)
            }))
            .on_action(cx.listener(|f, _: &Right, _, cx| {
                let to = if f.head == f.anchor { f.after(f.head) } else { f.selection().end };
                f.go(to, false, cx)
            }))
            .on_action(cx.listener(|f, _: &WordLeft, _, cx| f.go(f.word_before(f.head), false, cx)))
            .on_action(cx.listener(|f, _: &WordRight, _, cx| f.go(f.word_after(f.head), false, cx)))
            .on_action(cx.listener(|f, _: &Home, _, cx| f.go(f.row().start, false, cx)))
            .on_action(cx.listener(|f, _: &End, _, cx| f.go(f.row().end, false, cx)))
            .on_action(cx.listener(|f, _: &SelectLeft, _, cx| f.go(f.before(f.head), true, cx)))
            .on_action(cx.listener(|f, _: &SelectRight, _, cx| f.go(f.after(f.head), true, cx)))
            .on_action(cx.listener(|f, _: &SelectWordLeft, _, cx| f.go(f.word_before(f.head), true, cx)))
            .on_action(cx.listener(|f, _: &SelectWordRight, _, cx| f.go(f.word_after(f.head), true, cx)))
            .on_action(cx.listener(|f, _: &SelectHome, _, cx| f.go(f.row().start, true, cx)))
            .on_action(cx.listener(|f, _: &SelectEnd, _, cx| f.go(f.row().end, true, cx)))
            .on_action(cx.listener(|f, _: &SelectAll, _, cx| {
                f.anchor = 0;
                f.go(f.text.len(), true, cx)
            }))
            .on_action(cx.listener(|f, _: &Copy, _, cx| f.copy(cx)))
            .on_action(cx.listener(|f, _: &Cut, _, cx| {
                f.copy(cx);
                f.replace(f.selection(), "", cx);
            }))
            .on_action(cx.listener(|f, _: &Paste, _, cx| {
                let Some(item) = cx.read_from_clipboard() else { return };
                if !f.is_single() && item.entries().iter().any(|it| !matches!(it, ClipboardEntry::String(_))) {
                    cx.emit(FieldEvent::Paste(item));
                } else if let Some(text) = item.text() {
                    f.replace(f.selection(), &text, cx);
                }
            }))
            .on_action(cx.listener(|f, _: &Up, _, cx| f.climb(-1., false, cx)))
            .on_action(cx.listener(|f, _: &Down, _, cx| f.climb(1., false, cx)))
            .on_action(cx.listener(|f, _: &SelectUp, _, cx| f.climb(-1., true, cx)))
            .on_action(cx.listener(|f, _: &SelectDown, _, cx| f.climb(1., true, cx)))
            .on_action(cx.listener(|f, _: &NewLine, _, cx| match f.is_single() {
                true => cx.propagate(),
                false => drop(f.replace(f.selection(), "\n", cx)),
            }))
            .on_action(cx.listener(|f, _: &Undo, _, cx| f.step_back(false, cx)))
            .on_action(cx.listener(|f, _: &Redo, _, cx| f.step_back(true, cx)))
            .on_action(cx.listener(|_, _: &Submit, _, cx| cx.emit(FieldEvent::Submit)))
            .on_action(cx.listener(|_, _: &Send, _, cx| cx.emit(FieldEvent::Submit)))
            .on_action(cx.listener(|_, _: &Cancel, _, cx| cx.emit(FieldEvent::Cancel)))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_scroll(cx.listener(Self::wheel))
            .children(self.option.as_ref().map(|(_, name)| {
                let option = div().id(name.clone()).role(Role::ListBoxOption).aria_label(name.clone()).aria_selected(true);
                option.aria_active_descendant().absolute().size_full()
            }))
            .when(self.is_single() && self.text.is_empty(), |field| {
                field.child(div().absolute().text_color(Theme::of(window).muted).child(self.label.clone()))
            })
            .child(
                canvas(|_, _, _| (), move |bounds, _, window, cx| {
                    let focus = field.read(cx).focus.clone();
                    window.handle_input(&focus, ElementInputHandler::new(bounds, field.clone()), cx);
                    let dragging = field.update(cx, |field, cx| {
                        field.paint(bounds, window, cx);
                        field.dragging
                    });
                    if dragging {
                        // On the window, so a selection can grow past the field's edges.
                        window.on_mouse_event(move |event: &MouseMoveEvent, _, _, cx| {
                            field.update(cx, |field, cx| {
                                field.dragging &= event.dragging();
                                if field.dragging {
                                    field.go(field.index_at(event.position), true, cx);
                                }
                            })
                        });
                    }
                })
                .size_full(),
            )
    }
}

/// A field as it stands in a popup.
pub fn field(field: &Entity<TextField>, theme: Theme, window: &Window, cx: &App) -> gpui::Div {
    let (page, accent) = (if theme.card == theme.page { theme.grouped_page } else { theme.page }, theme.accent);
    let focus = field.focus_handle(cx);
    let ring = focused(&focus, window);
    div()
        .relative()
        .h(px(36.))
        .px(px(11.))
        .flex()
        .items_center()
        .cursor_text()
        .on_mouse_down(MouseButton::Left, move |_, window, cx| focus.focus(window, cx))
        .child(surface(14., move |_, _| (page, mix(clear(accent), accent, ring))))
        .child(
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .child(field.clone()),
        )
}
