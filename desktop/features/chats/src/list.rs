//! Which chats are listed, where each row is and what still moves in it.

use std::collections::HashMap;

use gpui::ScrollHandle;
use gpui::point;
use gpui::px;
use ui::Motion;

use crate::chat::Chat;
use crate::chat::Id;

pub const ROW: f32 = 64.;

pub struct List {
    pub chats:    Vec<Chat>,
    /// Places in `chats`, top to bottom.
    pub rows:     Vec<usize>,
    /// Lists the message requests, and otherwise all but them.
    pub requests: bool,
    pub selected: Option<Id>,
    /// The one selected before nothing was, while it fades.
    last:         Option<Id>,
    pub scroll:   ScrollHandle,
    /// Of the part that shows.
    pub height:   f32,
    /// Of what is listed below the chats.
    pub below:    f32,
    /// Only rows in which something moves.
    live:         HashMap<Id, Live>,
    /// Fading out where they were.
    pub gone:     Vec<(Chat, f32, Live)>,
    /// How far the highlight still is from the selected row.
    glide:        Motion,
}

/// 1 is at rest, except for `moved`, how far the row still is from its place, and `badge`, 0 without one.
pub struct Live {
    pub moved: Motion,
    pub shown: Motion,
    pub line:  Motion,
    pub badge: Motion,
    pub here:  Motion,
    /// Keeps the badge's number while it shrinks away.
    pub count: u32,
}

impl Live {
    fn new(chat: &Chat) -> Self {
        let pop = |shown: bool| Motion::bouncy(shown as u8 as f32, 0.3);
        Self { moved: Motion::snappy(0., 0.4), shown: Motion::smooth(1., 0.45), line: Motion::smooth(1., 0.35), badge: pop(chat.unread > 0), here: pop(chat.here), count: chat.unread }
    }
}

pub struct Row<'a> {
    pub chat:  &'a Chat,
    pub place: usize,
    /// From the top of the list's content.
    pub y:     f32,
    pub live:  Option<&'a Live>,
}

impl Row<'_> {
    /// On its way up, over the others.
    pub fn rises(&self) -> bool {
        self.live.is_some_and(|live| live.moved.get() > 0.5)
    }
}

impl List {
    pub fn new() -> Self {
        Self {
            chats: vec![],
            requests: false,
            rows: vec![],
            selected: None,
            last: None,
            gone: vec![],
            scroll: ScrollHandle::new(),
            height: 0.,
            below: 0.,
            live: HashMap::new(),
            glide: Motion::smooth(0., 0.3),
        }
    }

    /// Every row glides from where it was. After a change of the `query` the list starts over from the top.
    pub fn set(&mut self, chats: Vec<Chat>, query: &str, searched: bool) {
        let top = self.top();
        let query = query.trim().to_lowercase();
        let found = |chat: &Chat| chat.request == self.requests && (query.is_empty() || !chat.locked && chat.name.to_lowercase().contains(&query));
        let rows = (0..chats.len()).filter(|&i| found(&chats[i])).collect();
        let old = std::mem::replace(&mut self.chats, chats);
        let old_rows = std::mem::replace(&mut self.rows, rows);
        let was: HashMap<_, _> = old_rows.iter().enumerate().map(|(place, &i)| (&old[i].id, (place, &old[i]))).collect();
        let now: HashMap<_, _> =
            self.rows.iter().enumerate().map(|(place, &i)| (&self.chats[i].id, (place, &self.chats[i]))).collect();

        // Scrolled down, the rows in view stay put while others jump above them.
        let in_view = old_rows.iter().enumerate().skip((top / ROW) as usize).take((self.height / ROW) as usize + 1);
        let shift = in_view.map(|(place, &i)| (place, &old[i])).find_map(|(place, chat)| {
            let (to, same) = now.get(&chat.id)?;
            (same.at == chat.at && same.pinned == chat.pinned).then_some((*to as f32 - place as f32) * ROW)
        });
        let kept = self.selected.as_ref().filter(|_| query.is_empty()).and_then(|id| now.get(id));
        let new_top = match () {
            // Back from a search, the open chat stays in view.
            _ if searched => kept.map_or(0., |(place, _)| (*place as f32 + 1.) * ROW - self.height),
            _ if top <= 0. => 0.,
            _ => top + shift.unwrap_or(0.),
        };
        let new_top = new_top.min(self.most()).max(0.);

        let shows = |y: f32| y > -ROW && y < self.height;
        let public = |id: &Id| self.chats.iter().any(|it| &it.id == id && !it.locked);
        self.gone.retain(|(chat, ..)| !now.contains_key(&chat.id) && public(&chat.id));
        for (place, &i) in old_rows.iter().enumerate() {
            let y = place as f32 * ROW - top;
            if shows(y) && !now.contains_key(&old[i].id) && public(&old[i].id) {
                self.gone.push((old[i].clone(), y + new_top, Live::new(&old[i])));
            }
        }
        self.live.retain(|id, _| now.get(id).is_some_and(|(_, chat)| !chat.locked));
        for (place, &i) in self.rows.iter().enumerate() {
            let chat = &self.chats[i];
            let y = place as f32 * ROW - new_top;
            let Some(&(was_at, before)) = was.get(&chat.id) else {
                if shows(y) && !old.is_empty() {
                    self.live.entry(chat.id.clone()).or_insert_with(|| Live::new(chat)).shown.jump(0.);
                }
                continue;
            };
            if chat.locked { continue }
            let from = was_at as f32 * ROW - top;
            let changed = from != y || before.line != chat.line || before.unread != chat.unread;
            if !changed || !shows(y) && !shows(from) {
                continue;
            }
            let live = self.live.entry(chat.id.clone()).or_insert_with(|| Live::new(before));
            if from != y {
                live.moved.shift(from - y);
                // One from far away comes in at the edge.
                let near = live.moved.get().clamp(-ROW - y, self.height - y);
                live.moved.shift(near - live.moved.get());
            }
            if before.line != chat.line {
                live.line.jump(0.);
            }
            if before.unread != chat.unread && chat.unread > 0 {
                live.count = chat.unread;
                if before.unread > 0 {
                    live.badge.jump(0.75);
                }
            }
        }
        if self.selected.as_ref().is_some_and(|id| !self.chats.iter().any(|chat| chat.id == *id)) {
            self.selected = None;
            self.last = None;
        }
        self.scroll.set_offset(point(px(0.), px(-new_top)));
    }

    pub fn step(&mut self, dt: f32) -> bool {
        self.gone.retain_mut(|(_, _, live)| live.shown.step(0., dt));
        let gliding = self.glide.step(0., dt) || !self.gone.is_empty();
        if self.live.is_empty() {
            return gliding;
        }
        let chats: HashMap<_, _> = self.chats.iter().map(|chat| (&chat.id, chat)).collect();
        self.live.retain(|id, live| {
            let chat = chats.get(id);
            let unread = chat.is_some_and(|chat| chat.unread > 0) as u8 as f32;
            let here = chat.is_some_and(|chat| chat.here) as u8 as f32;
            let row = live.moved.step(0., dt) | live.shown.step(1., dt) | live.line.step(1., dt);
            row | live.badge.step(unread, dt) | live.here.step(here, dt)
        });
        gliding || !self.live.is_empty()
    }

    pub fn set_here(&mut self, person: &[u8], here: bool) {
        for chat in self.chats.iter_mut().filter(|chat| chat.key == person && chat.here != here && !chat.locked) {
            self.live.entry(chat.id.clone()).or_insert_with(|| Live::new(chat));
            chat.here = here;
        }
    }

    /// Its line turned into another.
    pub fn renew_line(&mut self, id: &Id) {
        if let Some(chat) = self.chats.iter().find(|chat| chat.id == *id) {
            self.live.entry(id.clone()).or_insert_with(|| Live::new(chat)).line.jump(0.);
        }
    }

    /// Nobody was added yet. Requests don't count.
    pub fn is_empty(&self) -> bool {
        !self.requests && self.chats.iter().all(|chat| chat.request)
    }

    /// The furthest it scrolls.
    fn most(&self) -> f32 {
        self.rows.len() as f32 * ROW + self.below - self.height
    }

    pub fn top(&self) -> f32 {
        // A window that grew leaves the offset past the end until the list is drawn.
        (-f32::from(self.scroll.offset().y)).min(self.most()).max(0.)
    }

    fn row(&self, place: usize) -> Row<'_> {
        let chat = &self.chats[self.rows[place]];
        let live = self.live.get(&chat.id);
        Row { chat, place, y: place as f32 * ROW + live.map_or(0., |live| live.moved.get()), live }
    }

    /// It may be on its way in or out of view.
    fn is_moving(&self, place: usize) -> bool {
        self.live.get(&self.chats[self.rows[place]].id).is_some_and(|live| live.moved.get() != 0.)
    }

    /// The rows to draw, those on their way up last.
    pub fn visible(&self) -> Vec<Row<'_>> {
        let first = (self.top() / ROW) as usize;
        let last = ((self.top() + self.height) / ROW).ceil() as usize;
        let mut rows: Vec<_> = (0..self.rows.len())
            .filter(|&place| (first..last).contains(&place) || self.is_moving(place))
            .map(|place| self.row(place))
            .collect();
        rows.sort_by_key(Row::rises);
        let gone = self.gone.iter().map(|(chat, y, live)| Row { chat, place: 0, y: *y, live: Some(live) });
        gone.chain(rows).collect()
    }

    pub fn place(&self, id: &Id) -> Option<usize> {
        self.rows.iter().position(|&i| self.chats[i].id == *id)
    }

    pub fn current(&self) -> Option<&Chat> {
        self.selected.as_ref().and_then(|id| self.chats.iter().find(|chat| chat.id == *id))
    }

    /// The open chat, or the one that is fading out.
    pub fn marked(&self) -> Option<&Chat> {
        let id = self.selected.as_ref().or(self.last.as_ref())?;
        self.chats.iter().find(|chat| chat.id == *id)
    }

    /// Where the highlight is.
    pub fn highlight(&self) -> Option<f32> {
        let place = self.place(&self.marked()?.id)?;
        Some(self.row(place).y + self.glide.get())
    }

    pub fn select(&mut self, id: Id) {
        let from = self.selected.as_ref().and_then(|_| self.highlight());
        self.selected = Some(id);
        self.glide.jump(match (from, self.highlight()) {
            (Some(from), Some(to)) => from - (to - self.glide.get()),
            _ => 0.,
        });
    }

    pub fn deselect(&mut self) {
        self.last = self.selected.take();
    }

    /// Scrolls to the chat `by` rows further.
    pub fn go(&self, by: isize) -> Option<Id> {
        let place = match self.selected.as_ref().and_then(|id| self.place(id)) {
            Some(place) => place.checked_add_signed(by)?,
            None => by.unsigned_abs().saturating_sub(1),
        };
        let id = self.chats[*self.rows.get(place)?].id.clone();
        let y = place as f32 * ROW;
        let top = self.top().min(y).max(y + ROW - self.height);
        self.scroll.set_offset(point(px(0.), px(-top)));
        Some(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::Tone;

    fn chat(id: u8, at: u64) -> Chat {
        Chat {
            id: vec![id],
            name: format!("Chat {id}").into(),
            key: vec![id],
            saved: false,
            line: "Hi".into(),
            tone: Tone::Quiet,
            at,
            sent: None,
            unread: 0,
            pinned: false,
            muted: false,
            locked: false,
            request: false,
            bare: false,
            members: 0,
            here: false,
        }
    }

    fn list(top: f32) -> List {
        let mut list = List { height: 320., ..List::new() };
        list.set((0..100).map(|i| chat(i, 100 - i as u64)).collect(), "", false);
        list.scroll.set_offset(point(px(0.), px(-top)));
        list
    }

    fn rise(list: &mut List, id: u8) {
        let mut chats = list.chats.clone();
        chats.retain(|chat| chat.id != [id]);
        chats.insert(0, chat(id, 1000));
        list.set(chats, "", false);
    }

    #[test]
    fn a_chat_that_rises_starts_where_it_was() {
        let mut list = list(0.);
        rise(&mut list, 3);
        let rows = list.visible();
        assert_eq!(rows.last().map(|row| (row.chat.id[0], row.y)), Some((3, 3. * ROW)));
        assert_eq!(rows.iter().find(|row| row.chat.id == [0]).map(|row| row.y), Some(0.));
    }

    #[test]
    fn one_from_far_below_comes_in_at_the_edge() {
        let mut list = list(0.);
        rise(&mut list, 90);
        assert_eq!(list.visible().last().map(|row| (row.chat.id[0], row.y)), Some((90, 320.)));
    }

    #[test]
    fn rows_in_view_stay_put_when_another_jumps_above_them() {
        let mut list = list(10. * ROW + 7.);
        rise(&mut list, 50);
        assert_eq!(list.top(), 11. * ROW + 7.);
        assert!(list.live.is_empty(), "nothing in view moved");
        // One of them leaves upwards: those below close the gap, those above stay.
        rise(&mut list, 12);
        let moving = |id: u8| list.visible().iter().any(|row| row.chat.id == [id] && row.live.is_some());
        assert!(!moving(10) && !moving(11) && moving(12) && moving(13));
    }

    #[test]
    fn a_search_ends_with_the_open_chat_in_view() {
        let mut list = list(0.);
        list.set(list.chats.clone(), "chat 70", true);
        assert_eq!(list.rows, [70]);
        list.select(vec![70]);
        list.set(list.chats.clone(), "", true);
        assert_eq!(list.top(), 71. * ROW - 320.);
    }

    #[test]
    fn everything_settles() {
        let mut list = list(0.);
        list.select(vec![4]);
        rise(&mut list, 4);
        list.select(vec![0]);
        assert_eq!(list.highlight(), Some(4. * ROW));
        let frames = (0..600).take_while(|_| list.step(1. / 60.)).count();
        assert!(frames > 5 && frames < 200, "{frames} frames");
        assert_eq!(list.highlight(), Some(ROW));
    }
}
