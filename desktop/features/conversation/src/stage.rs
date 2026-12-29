//! Where the messages are. Everything is measured up from the one at the bottom of the view, so
//! neither a long history nor what loads above it can move what is being read.

use std::rc::Rc;

use gpui::Bounds;
use gpui::Pixels;
use gpui::SharedString;
use gpui::Window;
use gpui::point;
use gpui::px;
use gpui::size;
use ui::Motion;
use ui::Theme;

use crate::bubble::Laid;
use crate::message::Kind;
use crate::message::Message;
use crate::message::Sent;
use crate::message::day;
use crate::message::day_number;

/// What a day or the unread line takes above a message.
pub const LINE: f32 = 38.;
/// Between messages of one author, and between others.
const NEAR: f32 = 2.;
const FAR: f32 = 10.;
/// Above the oldest message.
const TOP: f32 = 12.;

pub struct Row {
    pub message: Rc<Message>,
    /// Said above it when it is the first of its day.
    pub day:     Option<SharedString>,
    /// The first one not read when the chat opened.
    pub fresh:   bool,
    /// How much of the line that says so there is.
    pub line:    Motion,
    /// Whether the one before and the one after are from the same author.
    pub joined:  (bool, bool),
    pub laid:    Option<Rc<Laid>>,
    pub expanded: bool,
    /// What it still shows while it folds.
    pub was:     Option<Rc<Laid>>,
    /// The height it takes, on the way to the one it needs. `None` before it was on screen.
    tall:        Option<Motion>,
    /// The part of it above the bubble.
    head:        Motion,
    /// Its bubble's size.
    size:        [Motion; 2],
    /// 0 when it appears, 1 at rest.
    pub come:    Motion,
    /// Where in the view it flies from: the text field, or the dots of who was writing.
    pub from:    Option<From>,
    pub leaving: bool,
    /// How merged its two corners on the author's side are.
    pub near:    [Motion; 2],
    /// How far its ticks are drawn, and how blue they are.
    pub ticks:   [Motion; 3],
    /// How much of each reaction is there.
    pub chips:   Vec<(SharedString, Motion)>,
}

#[derive(Clone, Copy)]
pub struct From {
    pub bounds: Bounds<Pixels>,
    /// Out of the text field, with its text where it was written.
    pub field:  bool,
    /// Which send this was.
    pub turn:   usize,
}

impl Row {
    fn new(message: Rc<Message>, come: f32) -> Self {
        let ticks = ticks_of(message.sent);
        Self {
            message,
            day: None,
            fresh: false,
            line: Motion::smooth(0., 0.4),
            joined: (false, false),
            laid: None,
            expanded: false,
            was: None,
            tall: None,
            head: Motion::smooth(0., 0.4),
            size: [0.35, 0.4].map(|seconds| Motion::smooth(0., seconds)),
            come: Motion::smooth(come, 0.4),
            from: None,
            leaving: false,
            near: [0, 1].map(|_| Motion::smooth(0., 0.3)),
            ticks: ticks.map(|at| Motion::smooth(at, 0.5)),
            chips: vec![],
        }
    }

    /// The bubble in the view, when the row's top is at `y`.
    pub fn bounds(&self, y: f32) -> Bounds<Pixels> {
        let Some(laid) = &self.laid else { return Bounds::default() };
        let (wide, tall) = (self.size[0].get(), self.size[1].get());
        let left = match self.message.kind {
            Kind::Event => (laid.within - wide) / 2.,
            _ if self.message.ours => laid.within - wide,
            _ => laid.left,
        };
        let to = Bounds::new(point(px(left), px(y + self.head.get())), size(px(wide), px(tall)));
        let Some(from) = self.from.map(|from| from.bounds) else { return to };
        let t = self.come.get();
        let at = |from: Pixels, to: Pixels| from + (to - from) * t;
        Bounds::from_corners(
            point(at(from.left(), to.left()), at(from.top(), to.top())),
            point(at(from.right(), to.right()), at(from.bottom(), to.bottom())),
        )
    }

    fn above(&self) -> f32 {
        let gap = if self.joined.0 { NEAR } else { FAR };
        gap + (self.day.is_some() as u8 + self.fresh as u8) as f32 * LINE
    }
}

fn ticks_of(sent: Option<Sent>) -> [f32; 3] {
    let far = [sent != Some(Sent::Waiting), matches!(sent, Some(Sent::Delivered | Sent::Read)), sent == Some(Sent::Read)];
    far.map(|it| it as u8 as f32)
}

#[derive(Default)]
pub struct Stage {
    pub rows:   Vec<Row>,
    /// The lowest row in view, and how much of it is below the view.
    at:         usize,
    pub hang:   f32,
    /// Where the top of row `at` has to be, until the next frame.
    show_at:    Option<f32>,
    /// The place in the text of row `at` that has to be in view with it.
    pub word:   Option<usize>,
    /// Hold the top still while the expanded text grows downwards.
    folding:    Option<(String, f32)>,
    /// How far there is still to scroll, up into the past.
    glide:      Option<Motion>,
    /// The glide goes to the newest message, also when that is another one by then.
    to_end:     bool,
    /// Moved towards the newest last, not into the past.
    pub down:   bool,
    /// The rows in view and their tops, from the top of the view.
    pub placed: Vec<(usize, f32)>,
}

impl Stage {
    pub fn at_end(&self) -> bool {
        self.rows.is_empty() || self.at + 1 == self.rows.len() && self.hang < 1.
    }

    /// Shows other messages. The ones that stay keep their looks and their place; `moved` is false
    /// for a page that was only loaded, which nothing announces.
    pub fn set(&mut self, messages: Vec<Message>, fresh: Option<&str>, moved: bool, sent: Option<From>) {
        let gliding = self.to_end && self.glide.is_some();
        let follow = moved && (gliding || self.at_end());
        let shows = follow || sent.is_some();
        // The next message takes the place of the dots that announced it.
        let dots = self.rows.pop_if(|row| moved && row.message.kind == Kind::Typing && !row.leaving && messages.last().is_some_and(|it| it.kind != Kind::Typing));
        let mut dots = dots.map(|row| (row, self.placed.last().map_or(0., |it| it.1)));
        let anchor = self.rows.get(self.at).map(|row| row.message.id.clone());
        let mut old = std::mem::take(&mut self.rows).into_iter().peekable();
        let seen: Vec<usize> = self.placed.iter().map(|(i, _)| *i).collect();
        let (mut rows, mut passed) = (Vec::with_capacity(messages.len()), 0);
        let from = messages.first().map(|message| message.id.clone()).unwrap_or_default();
        let had = old.peek().is_some();
        let oldest = old.peek().map(|row| row.message.id.clone()).unwrap_or_default();
        let leave = |row: Row, place: usize, rows: &mut Vec<Row>| {
            if row.leaving {
                if moved {
                    rows.push(row);
                }
                return;
            }
            // One that was in view goes visibly, unless its page was let go of.
            if moved && seen.contains(&place) && row.message.id >= from {
                // Slower than its place closes, so that one sees it fall apart.
                rows.push(Row { leaving: true, come: Motion::smooth(row.come.get(), 0.75), ..row });
            }
        };
        for message in messages {
            while let Some(row) = old.next_if(|row| row.message.id < message.id) {
                leave(row, passed, &mut rows);
                passed += 1;
            }
            match old.next_if(|row| row.message.id == message.id) {
                Some(mut row) => {
                    passed += 1;
                    if *row.message != message {
                        if row.message.text != message.text {
                            row.expanded = false;
                        }
                        row.message = Rc::new(message);
                        row.laid = None;
                    }
                    row.leaving = false;
                    rows.push(row);
                },
                None => {
                    let new = moved && had && message.id > oldest;
                    // Further down than what is read, it is simply there.
                    let mut row = Row::new(Rc::new(message), !(new && shows) as u8 as f32);
                    row.tall = (new && shows).then(|| Motion::smooth(0., 0.4));
                    if new && row.message.ours {
                        row.from = sent;
                    } else if let Some((old, y)) = dots.take_if(|(old, _)| new && old.message.from == row.message.from && row.message.kind != Kind::Event) {
                        row.from = Some(From { bounds: old.bounds(y), field: false, turn: 0 });
                        row.tall = old.tall;
                    }
                    rows.push(row);
                },
            }
        }
        for row in old {
            leave(row, passed, &mut rows);
            passed += 1;
        }
        if let Some((row, _)) = dots {
            rows.push(Row { leaving: true, ..row });
        }
        self.rows = rows;
        self.placed.clear();
        self.join(fresh);
        match anchor {
            Some(id) if !follow => {
                let at = self.rows.partition_point(|row| row.message.id <= id);
                self.hang = if at == 0 { 0. } else { self.hang };
                self.at = at.saturating_sub(1);
            },
            _ => {
                self.at = self.rows.len().saturating_sub(1);
                self.hang = if gliding { self.hang } else { 0. };
            },
        }
    }

    /// Who follows whom, and on which day.
    fn join(&mut self, fresh: Option<&str>) {
        let mut before: Option<usize> = None;
        for i in 0..self.rows.len() {
            self.rows[i].joined = (false, false);
            if self.rows[i].leaving {
                continue;
            }
            let row = &self.rows[i];
            let last = before.map(|before| &self.rows[before].message);
            let typing = row.message.kind == Kind::Typing;
            let new_day = !typing && last.is_none_or(|last| day_number(last.at) != day_number(row.message.at));
            let is_fresh = fresh == Some(row.message.id.as_str());
            let joined = !new_day && !is_fresh && last.is_some_and(|last| last.joins(&row.message));
            let row = &mut self.rows[i];
            row.day = new_day.then(|| day(row.message.at));
            row.fresh = is_fresh;
            row.joined.0 = joined;
            if let Some(before) = before {
                self.rows[before].joined.1 = joined;
            }
            before = Some(i);
        }
    }

    /// The lowest message in view and how much of it is below, unless the newest is in view.
    pub fn place_now(&self) -> Option<(String, f32)> {
        self.rows.get(self.at).filter(|_| !self.at_end()).map(|row| (row.message.id.clone(), self.hang))
    }

    /// Goes back to where `place_now` was.
    pub fn resume(&mut self, id: &str, hang: f32) {
        (self.at, self.hang) = (self.rows.partition_point(|row| row.message.id.as_str() <= id).max(1) - 1, hang);
    }

    pub fn toggle_text(&mut self, id: &str, y: f32) {
        let Some(row) = self.rows.iter_mut().find(|row| row.message.id == id) else { return };
        row.expanded = !row.expanded;
        row.was = row.laid.take().filter(|_| !row.expanded);
        // What is below it stays when its top isn't in view.
        if !row.expanded && y < 0. {
            return;
        }
        self.show(id, y.max(0.), None);
        self.folding = Some((id.to_string(), y.max(0.)));
    }

    /// Puts the top of a row this far below the top of the view.
    pub fn show(&mut self, id: &str, below_top: f32, fly: Option<f32>) {
        self.folding = None;
        let Some(to) = self.rows.iter().position(|row| row.message.id == id) else { return };
        self.glide = fly.map(|height| {
            let seen = self.placed.iter().find(|(i, _)| *i == to).map(|(_, y)| below_top - y);
            let far = seen.unwrap_or(if to <= self.at { height } else { -height });
            Motion::smooth(far, 0.5)
        });
        (self.at, self.show_at, self.to_end) = (to, Some(below_top), false);
    }

    /// By so many pixels, up into the past.
    pub fn scroll(&mut self, by: f32) {
        self.folding = None;
        self.hang += by;
        self.glide = None;
        self.down = by < 0.;
    }

    pub fn glide(&mut self, by: f32) {
        self.folding = None;
        let left = self.glide.as_ref().map_or(0., Motion::get);
        self.glide = Some(Motion::smooth(left + by, 0.5));
        (self.down, self.to_end) = (by < 0., false);
    }

    /// To the newest message, from wherever that is.
    pub fn glide_to_end(&mut self, height: f32) {
        let last = self.rows.len().saturating_sub(1);
        let below = |at: usize| self.rows[at + 1..].iter().map(|row| row.tall.as_ref().map_or(60., Motion::get)).sum::<f32>();
        let far = if self.at < last { self.hang + below(self.at) } else { self.hang };
        // From far away only the last bit is flown.
        let far = far.min(height * 1.2);
        (self.at, self.hang) = (last, far);
        self.glide = Some(Motion::smooth(-far, 0.5));
        (self.down, self.to_end) = (true, true);
    }

    /// Lays out what is in view and moves it on by `dt`. Returns whether anything still moves.
    /// `under` is how much shows through below the view.
    pub fn place(&mut self, view: (f32, f32), under: f32, dt: f32, window: &Window) -> bool {
        let (width, height) = view;
        let mut moving = false;
        if let Some(glide) = self.glide.as_mut().filter(|_| self.show_at.is_none()) {
            let before = glide.get();
            let goes = glide.step(0., dt);
            self.hang += before - glide.get();
            moving |= goes;
            if !goes {
                self.glide = None;
            }
        }
        if self.rows.is_empty() {
            self.placed.clear();
            return false;
        }
        let mut stepped = vec![];
        let mut tall = |rows: &mut Vec<Row>, i: usize| -> f32 {
            if !stepped.contains(&i) {
                stepped.push(i);
                moving |= step(&mut rows[i], width, dt, window);
            }
            rows[i].tall.as_ref().map_or(0., Motion::get)
        };
        if let Some((id, y)) = &self.folding {
            if let Some(i) = self.rows.iter().position(|row| !row.leaving && row.message.id == *id) {
                self.at = i;
                let h = tall(&mut self.rows, i);
                // Keep the new lines in view until the bubble fills the viewport.
                self.show_at = Some(y.min((height - h - 8.).max(0.)));
                let row = &self.rows[i];
                if row.laid.as_ref().is_none_or(|layout| (h - row.above() - layout.size.1).abs() < 0.5) {
                    self.folding = None;
                }
            } else {
                self.folding = None;
            }
        }
        if let Some(mut below_top) = self.show_at.take() {
            tall(&mut self.rows, self.at);
            if let (Some(word), Some(row)) = (self.word.take(), self.rows.get_mut(self.at)) {
                if row.laid.as_ref().is_some_and(|laid| laid.fold_at.is_some() && word >= laid.text.text.len()) {
                    (row.expanded, row.laid, row.tall) = (true, None, None);
                    step(row, width, 0., window);
                }
                let line = row.laid.as_ref().and_then(|laid| Some(laid.at.y + laid.text.boxes(&(word..word + 1)).first()?.top()));
                below_top -= (line.map_or(0., f32::from) - height * 0.4).max(0.);
            }
            self.hang = tall(&mut self.rows, self.at) + below_top - height - self.glide.as_ref().map_or(0., Motion::get);
        }
        let last = self.rows.len() - 1;
        self.at = self.at.min(last);
        let mut placed: Vec<(usize, f32)>;
        let mut tries = 0;
        loop {
            loop {
                let h = tall(&mut self.rows, self.at);
                if self.hang < 0. && self.at < last {
                    self.at += 1;
                    self.hang += tall(&mut self.rows, self.at);
                } else if self.hang >= h && self.hang > 0. && self.at > 0 {
                    self.hang -= h;
                    self.at -= 1;
                } else {
                    break;
                }
            }
            if self.at == last {
                self.hang = self.hang.max(0.);
            }
            let mut y = height + self.hang;
            placed = vec![];
            for i in (0..=self.at).rev() {
                y -= tall(&mut self.rows, i);
                placed.push((i, y));
                if y <= 0. {
                    break;
                }
            }
            // Past the first message there is nothing to scroll to, unless all of them fit.
            let gap = y - TOP;
            let at_start = placed.last().is_some_and(|(i, _)| *i == 0);
            let can = self.hang > 0. || self.at < last;
            tries += 1;
            if at_start && gap > 0.5 && can && tries < 4 {
                self.hang -= gap;
                self.glide = None;
                continue;
            }
            break;
        }
        // Those that left the view on their flight have landed.
        for (i, row) in self.rows.iter_mut().enumerate().filter(|(_, row)| row.from.is_some()) {
            if i <= self.at && placed.iter().all(|(at, _)| *at != i) {
                row.from = None;
                row.come.jump(1.);
            }
        }
        placed.reverse();
        let mut y = height + self.hang;
        for i in self.at + 1..=last {
            if y >= height + under {
                break;
            }
            placed.push((i, y));
            y += tall(&mut self.rows, i);
        }
        self.placed = placed;
        // Those that finished leaving are gone for good.
        let done = |row: &Row| row.leaving && row.come.get() < 0.02 && row.tall.as_ref().is_none_or(|tall| tall.get() < 0.5);
        if self.rows.iter().any(done) {
            let above = self.rows[..=self.at].iter().filter(|row| done(row)).count();
            self.at = (self.at + 1).saturating_sub(above).max(1) - 1;
            self.rows.retain(|row| !done(row));
            self.join(self.rows.iter().find(|row| row.fresh).map(|row| row.message.id.clone()).as_deref());
            self.place(view, under, 0., window);
            return true;
        }
        moving
    }

    /// The newest loaded message is the lowest in view.
    pub fn at_last(&self) -> bool {
        self.at + 1 >= self.rows.len()
    }

    pub fn near_start(&self) -> bool {
        self.placed.first().is_none_or(|(i, _)| *i <= self.near())
    }

    pub fn near_end(&self) -> bool {
        self.at + 1 + self.near() >= self.rows.len()
    }

    /// Few rows can be all that many messages make.
    fn near(&self) -> usize {
        (self.rows.len() / 8).min(20)
    }

    /// The lowest message of someone else with its end in view.
    pub fn lowest_seen(&self) -> Option<&Rc<Message>> {
        let seen = self.placed.iter().rev().filter(|(i, _)| *i < self.at || *i == self.at && self.hang < 12.);
        let mut rows = seen.filter_map(|(i, _)| self.rows.get(*i));
        rows.find(|row| !row.leaving && !row.message.ours && !matches!(row.message.kind, Kind::Event | Kind::Typing)).map(|row| &row.message)
    }
}

/// Lays a row out if it needs it, and moves it on.
fn step(row: &mut Row, width: f32, dt: f32, window: &Window) -> bool {
    let named = row.message.from.is_some() && !row.joined.0;
    let theme = Theme::of(window);
    // Another width isn't something that happened to the message.
    let still = !row.leaving && row.laid.as_ref().is_some_and(|laid| laid.within != width);
    let fits = |laid: &Rc<Laid>| laid.within == width && laid.named == named && laid.theme == theme;
    if !row.laid.as_ref().is_some_and(fits) {
        row.laid = Some(Rc::new(Laid::new(&row.message, named, width, row.expanded, window)));
    }
    let size = row.laid.as_ref().map_or((0., 0.), |laid| laid.size);
    let needs = if row.leaving { 0. } else { row.above() + size.1 };
    let above = if row.leaving { 0. } else { row.above() };
    let bubble = if row.leaving { 0. } else { size.1 };
    // One that was never seen is where it belongs at once.
    let first = row.tall.is_none() || row.size[0].get() == 0.;
    let tall = row.tall.get_or_insert_with(|| Motion::smooth(needs, 0.4));
    if still {
        tall.jump(needs);
    }
    let mut moving = tall.step(needs, dt);
    // The last line gives way to the button.
    row.was.take_if(|_| still || tall.get() - needs < 24.);
    moving |= row.come.step(!row.leaving as u8 as f32, dt);
    if row.come.get() >= 1. {
        row.from = None;
    }
    let near = [row.joined.0, row.joined.1].map(|joined| joined as u8 as f32);
    for (motion, to) in row.size.iter_mut().chain([&mut row.head, &mut row.line]).zip([size.0, bubble, above, row.fresh as u8 as f32]) {
        if first || still {
            motion.jump(to);
        }
        moving |= motion.step(to, dt);
    }
    for (motion, to) in row.near.iter_mut().zip(near).chain(row.ticks.iter_mut().zip(ticks_of(row.message.sent))) {
        if first {
            motion.jump(to);
        }
        moving |= motion.step(to, dt);
    }
    // Each keeps its bounce while the others around it change.
    let mut had = std::mem::take(&mut row.chips);
    row.chips = row.message.given.iter().map(|it| {
        let at = had.iter().position(|(emoji, _)| *emoji == it.emoji);
        at.map_or_else(|| (it.emoji.clone(), Motion::bouncy(first as u8 as f32, 0.3)), |at| had.swap_remove(at))
    }).collect();
    for (_, chip) in &mut row.chips {
        moving |= chip.step(1., dt);
    }
    moving
}
