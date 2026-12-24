//! One line of editable text. The caller draws whatever is around it.

use std::ops::Range;

use gpui::App;
use gpui::Bounds;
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
use gpui::ShapedLine;
use gpui::SharedString;
use gpui::TextAlign;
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

use crate::Theme;

actions!(text_field, [
    Backspace, Delete, DeleteWord, Left, Right, WordLeft, WordRight, Home, End, SelectLeft, SelectRight,
    SelectWordLeft, SelectWordRight, SelectHome, SelectEnd, SelectAll, Copy, Cut, Paste, Submit, Cancel,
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
        KeyBinding::new("enter", Submit, context),
        KeyBinding::new("escape", Cancel, context),
    ]);
    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("cmd-a", SelectAll, context),
        KeyBinding::new("cmd-c", Copy, context),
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
        KeyBinding::new("ctrl-a", SelectAll, context),
        KeyBinding::new("ctrl-c", Copy, context),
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
}

pub struct TextField {
    label:     SharedString,
    max_chars: usize,
    focus:     FocusHandle,
    text:      SharedString,
    /// Byte offsets. The caret is at `head`; the selection runs from it to `anchor`.
    head:      usize,
    anchor:    usize,
    /// What an input method is still composing.
    marked:    Option<Range<usize>>,
    scroll:    Pixels,
    line:      Option<ShapedLine>,
    bounds:    Bounds<Pixels>,
    dragging:  bool,
}

impl EventEmitter<FieldEvent> for TextField {}

impl Focusable for TextField {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TextField {
    pub fn new(label: &'static str, max_chars: usize, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        // Switching to another app blurs too, and must not save half a name.
        cx.on_blur(&focus, window, |_, window, cx| {
            if window.is_window_active() {
                cx.emit(FieldEvent::Submit);
            }
        })
        .detach();
        Self {
            label: label.into(),
            max_chars,
            focus,
            text: SharedString::default(),
            head: 0,
            anchor: 0,
            marked: None,
            scroll: px(0.),
            line: None,
            bounds: Bounds::default(),
            dragging: false,
        }
    }

    pub fn text(&self) -> &SharedString {
        &self.text
    }

    /// Replaces the text and selects all of it.
    pub fn set_text(&mut self, text: SharedString, cx: &mut Context<Self>) {
        (self.anchor, self.head) = (0, text.len());
        self.text = text;
        self.marked = None;
        self.scroll = px(0.);
        cx.notify();
    }

    fn selection(&self) -> Range<usize> {
        self.head.min(self.anchor)..self.head.max(self.anchor)
    }

    fn go(&mut self, to: usize, select: bool, cx: &mut Context<Self>) {
        self.head = to;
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

    /// Returns how many bytes of `new` fit.
    fn replace(&mut self, range: Range<usize>, new: &str, cx: &mut Context<Self>) -> usize {
        let rest = self.text[..range.start].chars().count() + self.text[range.end..].chars().count();
        let new: String =
            new.chars().filter(|c| !c.is_control()).take(self.max_chars.saturating_sub(rest)).collect();
        self.text = [&self.text[..range.start], &new, &self.text[range.end..]].concat().into();
        self.head = range.start + new.len();
        self.anchor = self.head;
        self.marked = None;
        cx.notify();
        new.len()
    }

    fn copy(&self, cx: &mut Context<Self>) {
        if self.head != self.anchor {
            cx.write_to_clipboard(ClipboardItem::new_string(self.text[self.selection()].to_string()));
        }
    }

    // ponytail: gpui puts the caret at the wrong end of right-to-left text; nothing to do here.
    fn index_at(&self, position: Point<Pixels>) -> usize {
        self.line().map_or(0, |line| line.closest_index_for_x(self.x_in_line(position)))
    }

    /// `None` while the text is newer than what was last drawn.
    fn line(&self) -> Option<&ShapedLine> {
        self.line.as_ref().filter(|line| line.text == self.text)
    }

    fn x_in_line(&self, position: Point<Pixels>) -> Pixels {
        position.x - self.bounds.left() + self.scroll
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let at = self.index_at(event.position);
        self.dragging = event.click_count == 1;
        match event.click_count {
            2 => {
                let under = self.line().and_then(|line| line.index_for_x(self.x_in_line(event.position)));
                let mut words = self.text.split_word_bound_indices();
                if let Some((i, word)) = words.rfind(|(i, _)| *i <= under.unwrap_or(self.text.len())) {
                    let end = i + word.len();
                    self.anchor = i;
                    self.go(end, true, cx);
                }
            },
            3.. => {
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
        let marked = self.marked.clone().unwrap_or(0..0);
        let underline = UnderlineStyle { color: Some(style.color), thickness: px(1.), wavy: false };
        let runs: Vec<_> = [
            run(marked.start, None),
            run(marked.len(), Some(underline)),
            run(self.text.len() - marked.end, None),
        ]
        .into_iter()
        .filter(|run| run.len > 0)
        .collect();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = window.text_system().shape_line(self.text.clone(), font_size, &runs, None);

        let caret = line.x_for_index(self.head);
        let room = bounds.size.width - px(2.);
        self.scroll = self.scroll.min(caret).max(caret - room).min((line.width() - room).max(px(0.)));
        let origin = bounds.origin - point(self.scroll, px(0.));
        let focused = self.focus.is_focused(window);
        let accent = Theme::of(window).accent;
        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            if focused {
                let selection = self.selection();
                let from = point(origin.x + line.x_for_index(selection.start), bounds.top());
                let to = point(origin.x + line.x_for_index(selection.end), bounds.bottom());
                let quad = match selection.is_empty() {
                    true => fill(Bounds::from_corners(from, to + point(px(1.5), px(0.))), accent),
                    false => fill(Bounds::from_corners(from, to), gpui::Rgba { a: 0.3, ..accent }),
                };
                window.paint_quad(quad);
            }
            line.paint(origin, bounds.size.height, TextAlign::Left, None, window, cx).ok();
        });
        self.line = Some(line);
        self.bounds = bounds;
    }
}

impl EntityInputHandler for TextField {
    fn text_for_range(
        &mut self, range: Range<usize>, actual: &mut Option<Range<usize>>, _: &mut Window, _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.utf8_range(&range);
        actual.replace(self.utf16_range(&range));
        Some(self.text[range].to_string())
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
        let line = self.line()?;
        let range = self.utf8_range(&range);
        let x = |index| bounds.left() - self.scroll + line.x_for_index(index);
        Some(Bounds::from_corners(point(x(range.start), bounds.top()), point(x(range.end), bounds.bottom())))
    }

    fn character_index_for_point(
        &mut self, at: Point<Pixels>, _: &mut Window, _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.utf16_offset(self.index_at(at)))
    }
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let field: Entity<Self> = cx.entity();
        div()
            .id("text-field")
            .role(Role::TextInput)
            .aria_label(self.label.clone())
            .aria_value(self.text.clone())
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .cursor(CursorStyle::IBeam)
            .w_full()
            .h(window.line_height())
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
            .on_action(cx.listener(|f, _: &Home, _, cx| f.go(0, false, cx)))
            .on_action(cx.listener(|f, _: &End, _, cx| f.go(f.text.len(), false, cx)))
            .on_action(cx.listener(|f, _: &SelectLeft, _, cx| f.go(f.before(f.head), true, cx)))
            .on_action(cx.listener(|f, _: &SelectRight, _, cx| f.go(f.after(f.head), true, cx)))
            .on_action(cx.listener(|f, _: &SelectWordLeft, _, cx| f.go(f.word_before(f.head), true, cx)))
            .on_action(cx.listener(|f, _: &SelectWordRight, _, cx| f.go(f.word_after(f.head), true, cx)))
            .on_action(cx.listener(|f, _: &SelectHome, _, cx| f.go(0, true, cx)))
            .on_action(cx.listener(|f, _: &SelectEnd, _, cx| f.go(f.text.len(), true, cx)))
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
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    f.replace(f.selection(), &text, cx);
                }
            }))
            .on_action(cx.listener(|_, _: &Submit, _, cx| cx.emit(FieldEvent::Submit)))
            .on_action(cx.listener(|_, _: &Cancel, _, cx| cx.emit(FieldEvent::Cancel)))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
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
