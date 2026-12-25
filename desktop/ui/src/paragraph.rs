//! Text wrapped to a width, which knows where each character is.

use std::ops::Range;

use gpui::App;
use gpui::Bounds;
use gpui::Pixels;
use gpui::Point;
use gpui::SharedString;
use gpui::Size;
use gpui::TextAlign;
use gpui::TextRun;
use gpui::Window;
use gpui::WrappedLine;
use gpui::point;
use gpui::px;
use gpui::size;
use unicode_segmentation::UnicodeSegmentation as _;

pub struct Paragraph {
    pub text: SharedString,
    lines:    Vec<WrappedLine>,
    rows:     Vec<Row>,
    row:      Pixels,
}

/// What one row on screen shows of a line.
struct Row {
    line:  usize,
    /// In the whole text.
    range: Range<usize>,
    /// Where its line starts in the whole text.
    base:  usize,
    /// Where it starts and ends in the line before wrapping.
    left:  Pixels,
    right: Pixels,
}

impl Paragraph {
    /// `row` is the height of one. The runs have to cover the text.
    pub fn new(
        text: SharedString, font_size: Pixels, row: Pixels, runs: &[TextRun], width: Option<Pixels>, window: &Window,
    ) -> Self {
        let lines = window.text_system().shape_text(text.clone(), font_size, runs, width, None).unwrap_or_default();
        let (mut rows, mut base) = (vec![], 0);
        for (i, line) in lines.iter().enumerate() {
            let layout = &line.unwrapped_layout;
            let glyphs = line.wrap_boundaries().iter().map(|at| &layout.runs[at.run_ix].glyphs[at.glyph_ix]);
            let mut from = (0, px(0.));
            for to in glyphs.map(|glyph| (glyph.index, glyph.position.x)).chain([(line.len(), layout.width)]) {
                // ponytail: gpui wraps right-to-left text from its end, so its rows are in the wrong order.
                let range = base + from.0.min(to.0)..base + from.0.max(to.0);
                rows.push(Row { line: i, range, base, left: from.1, right: to.1 });
                from = to;
            }
            base += line.len() + 1;
        }
        Self { text, lines: lines.into_vec(), rows, row }
    }

    pub fn size(&self) -> Size<Pixels> {
        let width = self.rows.iter().map(|row| row.right - row.left).fold(px(0.), Pixels::max);
        size(width, self.row * self.rows.len() as f32)
    }

    pub fn rows(&self) -> usize {
        self.rows.len().max(1)
    }

    /// Where the last row ends.
    pub fn end(&self) -> Pixels {
        self.rows.last().map_or(px(0.), |row| row.right - row.left)
    }

    fn row_of(&self, index: usize) -> usize {
        self.rows.partition_point(|row| row.range.start <= index).saturating_sub(1)
    }

    fn x(&self, row: &Row, index: usize) -> Pixels {
        self.lines[row.line].unwrapped_layout.x_for_index(index - row.base) - row.left
    }

    /// The top of the caret before `index`.
    pub fn position(&self, index: usize) -> Point<Pixels> {
        let at = self.row_of(index);
        self.rows.get(at).map_or(point(px(0.), px(0.)), |row| point(self.x(row, index), self.row * at as f32))
    }

    /// The row that `index` is in.
    pub fn row(&self, index: usize) -> Range<usize> {
        self.rows.get(self.row_of(index)).map_or(0..0, |row| self.shown(row))
    }

    /// A wrapped row's end is the start of the next one, so the caret stays before its last character.
    fn shown(&self, row: &Row) -> Range<usize> {
        let wraps = row.range.end < row.base + self.lines[row.line].len();
        let last = self.text[row.range.clone()].graphemes(true).next_back().map_or(0, str::len);
        row.range.start..row.range.end - if wraps { last } else { 0 }
    }

    /// The closest place for a caret.
    // ponytail: gpui puts the caret at the wrong end of right-to-left text; nothing to do here.
    pub fn index_at(&self, at: Point<Pixels>) -> usize {
        let row = ((at.y / self.row).max(0.) as usize).min(self.rows.len().saturating_sub(1));
        let Some(row) = self.rows.get(row) else { return 0 };
        let index = self.lines[row.line].unwrapped_layout.closest_index_for_x(at.x + row.left);
        let shown = self.shown(row);
        (row.base + index).clamp(shown.start, shown.end)
    }

    /// The character under a point.
    pub fn under(&self, at: Point<Pixels>) -> Option<usize> {
        let row = self.rows.get((at.y >= px(0.)).then(|| (at.y / self.row) as usize)?)?;
        let x = at.x + row.left;
        let inside = at.x >= px(0.) && x < row.right;
        inside.then(|| self.lines[row.line].unwrapped_layout.index_for_x(x)).flatten().map(|index| row.base + index)
    }

    /// Boxes behind a part of the text, one for each row.
    pub fn boxes(&self, range: &Range<usize>) -> Vec<Bounds<Pixels>> {
        let part = |(i, row): (usize, &Row)| {
            let (from, to) = (range.start.max(row.range.start), range.end.min(row.range.end));
            let breaks = row.range.end == row.base + self.lines[row.line].len();
            let more = range.end > row.range.end && (range.start < row.range.end || breaks && range.start == row.range.end);
            (from < to || more).then(|| {
                let left = self.x(row, from.min(row.range.end));
                let right = if more { row.right - row.left + px(4.) } else { self.x(row, to) };
                let top = self.row * i as f32;
                Bounds::from_corners(point(left, top), point(right, top + self.row))
            })
        };
        self.rows.iter().enumerate().filter_map(part).collect()
    }

    /// The part of the text that shows when it is painted here.
    pub fn seen(&self, origin: Point<Pixels>, window: &Window) -> Range<usize> {
        let mask = window.content_mask().bounds;
        let row = |y: Pixels| (((y - origin.y) / self.row).max(0.) as usize).min(self.rows.len());
        let rows = &self.rows[row(mask.top())..(row(mask.bottom()) + 1).min(self.rows.len())];
        let start = rows.iter().map(|row| row.range.start).min();
        start.unwrap_or(0)..rows.iter().map(|row| row.range.end).max().unwrap_or(0)
    }

    pub fn paint(&self, origin: Point<Pixels>, window: &mut Window, cx: &mut App) {
        let (mut at, seen) = (origin, window.content_mask().bounds);
        for line in &self.lines {
            let next = at.y + line.size(self.row).height;
            if next > seen.top() && at.y < seen.bottom() {
                line.paint(at, self.row, TextAlign::Left, None, window, cx).ok();
            }
            at.y = next;
        }
    }
}
