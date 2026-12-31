//! What was sent in a chat by kind, on a page beside it: its photos, files and voice messages.

use std::ops::Range;

use gpui::App;
use gpui::StyledText;
use pz::api::media::SharedMediaItem;
use pz::api::media::get_message_media;
use pz::api::media::shared_media;
use pz::chats::media::unplayed;
use pz::chats::message::Message as Stored;
use ui::Choice;
use ui::Tooltip;
use ui::clear;
use ui::field;
use ui::focus;
use ui::focused;
use ui::glide;
use ui::icon;
use ui::mix;
use ui::scrollbar;
use ui::segments;

use super::*;
use crate::media::Sort;
use crate::media::file_name;
use crate::message::day;
use crate::message::one_line;
use crate::pictures::Pictures;
use crate::pictures::Shows;
use crate::tiles::file_box;
use crate::viewer::Shot;
use crate::voice::Voice;

const SIDE: f32 = 14.;
const GAP: f32 = 3.;
const ROUND: f32 = 9.;
/// No picture is wider.
const CELL: f32 = 120.;
const MONTH: f32 = 34.;
const ROW: f32 = 58.;
/// Among fewer files a search takes longer than looking.
const FEW: usize = 8;
/// Read above and below what is in view.
const NEAR: f32 = 300.;
/// To either side of a photo that is opened.
// ponytail: whoever goes further opens another one.
const AROUND: usize = 40;

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Photos,
    Files,
    Voice,
}

impl Part {
    /// Stickers aren't listed.
    fn of(it: &SharedMediaItem) -> Option<Self> {
        match it.kind {
            4 => None,
            3 => Some(Self::Voice),
            1 => Some(Self::Photos),
            _ if it.mime.starts_with("image/") || it.mime.starts_with("video/") => Some(Self::Photos),
            _ => Some(Self::Files),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Photos => "Photos",
            Self::Files => "Files",
            Self::Voice => "Voice",
        }
    }
}

enum Line {
    Month(String),
    /// Of what is shown.
    Photos(Range<usize>),
    Row(usize),
}

/// What it did needs the page or the panel to go.
pub enum Leaves {
    Page,
    /// To see the chat below it.
    Panel,
}

pub struct Shared {
    chat:     Entity<Conversation>,
    id:       Id,
    /// The newest first, once it was read.
    all:      Option<Vec<SharedMediaItem>>,
    part:     Part,
    /// Of `all`: this part, and what is searched for.
    shown:    Vec<usize>,
    /// Where each line starts, and where the last one ends.
    lines:    Vec<(f32, Line)>,
    tall:     f32,
    /// What the lines were made for.
    columns:  usize,
    find:     Entity<TextField>,
    held:     HashMap<Id, Option<Media>>,
    /// What isn't here yet may have changed since it was read.
    old:      bool,
    reading:  Option<Task<()>>,
    listing:  Task<()>,
    pictures: Pictures,
    /// What is shown large, and by whom.
    pub(crate) viewing: Option<(Id, EntityId)>,
    scroll:   gpui::ScrollHandle,
    pub size: (f32, f32),
    clock:    f32,
    drawn:    Option<Instant>,
}

impl EventEmitter<Leaves> for Shared {}

impl Shows for Shared {
    fn pictures(&mut self) -> &mut Pictures {
        &mut self.pictures
    }
}

/// Blocks.
pub fn read(chat: &Id, item: &Id, private: bool) -> Option<Media> {
    let mut media = Media::of(get_message_media(chat.clone(), item.clone()).ok()??, private)?;
    if media.sort == Sort::Voice {
        media.arrived(&unplayed(chat).unwrap_or_default(), &[]);
    }
    Some(media)
}

/// Blocks.
pub fn private(chat: &Id) -> bool {
    messaging::get_conversation(chat.clone()).ok().flatten().is_some_and(|it| it.locked)
}

/// Blocks. Whether the page would show anything.
pub fn has_shared(chat: &Id) -> bool {
    shared_media(chat.clone()).is_ok_and(|all| all.iter().any(|it| Part::of(it).is_some()))
}

impl Shared {
    pub fn new(chat: Entity<Conversation>, window: &mut Frame, cx: &mut Context<Self>) -> Self {
        let find = cx.new(|cx| TextField::new("Search files", 64, window, cx));
        cx.observe(&find, |this, _, cx| this.lay(cx)).detach();
        cx.subscribe(&find, |this, find, event, cx| if let FieldEvent::Cancel = event {
            match find.read(cx).text().is_empty() {
                true => cx.emit(Leaves::Page),
                false => this.clear(cx),
            }
        })
        .detach();
        cx.observe(&chat, |_, _, cx| cx.notify()).detach();
        let voice = Voice::get(cx);
        cx.observe(&voice, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&Session::get(cx).clone(), |this, _, change, cx| {
            let Change::Data(tables) = change else { return };
            this.old = true;
            if tables.iter().any(|table| table != "partials") {
                this.list(cx);
            }
            cx.notify();
        })
        .detach();
        cx.on_release(|this, cx| this.pictures.clear(cx)).detach();
        let id = chat.read(cx).chat.clone();
        let mut this = Self {
            chat,
            id,
            all: None,
            part: Part::Photos,
            shown: vec![],
            lines: vec![],
            tall: 0.,
            columns: 0,
            find,
            held: HashMap::new(),
            old: false,
            reading: None,
            listing: Task::ready(()),
            pictures: Pictures::default(),
            viewing: None,
            scroll: gpui::ScrollHandle::new(),
            size: (0., 0.),
            clock: 0.,
            drawn: None,
        };
        this.list(cx);
        this
    }

    fn list(&mut self, cx: &mut Context<Self>) {
        let chat = self.id.clone();
        let all = cx.background_spawn(async move { shared_media(chat).unwrap_or_default() });
        self.listing = cx.spawn(async move |this, cx| {
            let all = all.await;
            this.update(cx, |this, cx| {
                this.all = Some(all);
                this.lay(cx);
            })
            .ok();
        });
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        self.find.update(cx, |find, cx| find.set_text(SharedString::default(), cx));
    }

    fn parts(&self) -> Vec<Part> {
        let has = |part: &Part| self.all.iter().flatten().any(|it| Part::of(it) == Some(*part));
        [Part::Photos, Part::Files, Part::Voice].into_iter().filter(has).collect()
    }

    fn lay(&mut self, cx: &mut Context<Self>) {
        let parts = self.parts();
        if !parts.contains(&self.part) {
            self.part = parts.first().copied().unwrap_or(Part::Photos);
        }
        let all = self.all.as_deref().unwrap_or_default();
        let query = self.find.read(cx).text().trim().to_lowercase();
        let wanted = |it: &SharedMediaItem| Part::of(it) == Some(self.part) && (self.part != Part::Files || it.name.to_lowercase().contains(&query));
        self.shown = (0..all.len()).filter(|i| wanted(&all[*i])).collect();
        let (mut y, mut lines, mut from) = (0., vec![], 0);
        let cell = self.cell();
        while from < self.shown.len() {
            let month = |i: usize| platform::format_time(all[self.shown[i]].timestamp as i64, platform::DateStyle::Month);
            let name = month(from);
            let to = (from..self.shown.len()).find(|i| month(*i) != name).unwrap_or(self.shown.len());
            lines.push((y, Line::Month(name)));
            y += MONTH;
            while from < to {
                let next = if self.part == Part::Photos { (from + self.columns.max(1)).min(to) } else { from + 1 };
                let photos = self.part == Part::Photos;
                lines.push((y, if photos { Line::Photos(from..next) } else { Line::Row(from) }));
                y += if photos { cell + GAP } else { ROW };
                from = next;
            }
        }
        (self.lines, self.tall) = (lines, y);
        cx.notify();
    }

    /// The side of a picture.
    fn cell(&self) -> f32 {
        let columns = self.columns.max(1) as f32;
        (self.size.0 - 2. * SIDE - (columns - 1.) * GAP) / columns
    }

    /// What is between these places, from the top of the page.
    fn within(&self, from: f32, to: f32) -> &[(f32, Line)] {
        let first = self.lines.partition_point(|(y, _)| *y <= from).saturating_sub(1);
        let last = self.lines.partition_point(|(y, _)| *y < to);
        &self.lines[first..last.max(first)]
    }

    fn item(&self, shown: usize) -> &SharedMediaItem {
        &self.all.as_deref().unwrap_or_default()[self.shown[shown]]
    }

    /// Where it is in the window.
    pub(crate) fn place_of(&self, item: &Id) -> Option<Bounds<Pixels>> {
        let (view, off) = (self.scroll.bounds(), self.scroll.offset());
        let top = -f32::from(off.y);
        let cell = self.cell();
        self.within(top - cell, top + f32::from(view.size.height)).iter().find_map(|(y, line)| {
            let at = view.origin + off + point(px(SIDE), px(*y));
            match line {
                Line::Month(_) => None,
                Line::Photos(all) => {
                    let i = all.clone().position(|i| self.item(i).dispatch_id == *item)?;
                    Some(Bounds::new(at + point(px(i as f32 * (cell + GAP)), px(0.)), gpui::size(px(cell), px(cell))))
                },
                Line::Row(i) => (self.item(*i).dispatch_id == *item)
                    .then(|| Bounds::new(at + point(px(8.), px(0.)), gpui::size(px(self.size.0 - 2. * SIDE - 16.), px(ROW)))),
            }
        })
    }

    /// Reads those in view that weren't, or that may have changed.
    fn fetch(&mut self, seen: &[Id], cx: &mut Context<Self>) {
        if self.reading.is_some() {
            return;
        }
        let old = std::mem::take(&mut self.old);
        let due = |it: &&Id| match self.held.get(*it) {
            None => true,
            Some(it) => old && it.as_ref().is_none_or(|it| it.fresh || it.state != State::Here),
        };
        let due: Vec<Id> = seen.iter().filter(due).cloned().collect();
        if due.is_empty() {
            return;
        }
        let chat = self.id.clone();
        let read = cx.background_spawn(async move {
            let private = private(&chat);
            due.into_iter().map(|item| (read(&chat, &item, private), item)).map(|(media, item)| (item, media)).collect::<Vec<_>>()
        });
        self.reading = Some(cx.spawn(async move |this, cx| {
            let read = read.await;
            this.update(cx, |this, cx| {
                this.held.extend(read);
                this.reading = None;
                cx.notify();
            })
            .ok();
        }));
    }

    /// Where it is among those shown, unless it left them.
    fn find_item(&self, item: &Id) -> Option<usize> {
        (0..self.shown.len()).find(|i| self.item(*i).dispatch_id == *item)
    }

    fn open(&mut self, item: Id, window: &mut Frame, cx: &mut Context<Self>) {
        let Some(shown) = self.find_item(&item) else { return };
        let Some(Some(media)) = self.held.get(&item).cloned() else { return };
        match media.sort {
            Sort::Photo | Sort::Video if media.state == State::Here => self.view(shown, window, cx),
            Sort::Voice => {
                let part = self.place_of(&item).and_then(|at| crate::voice::part_at(at, window.mouse_position().x));
                Voice::get(cx).update(cx, |voice, cx| match part.filter(|_| voice.is(&item)) {
                    Some(part) => voice.seek(&item, part, cx),
                    None => voice.toggle(&self.id, &item, cx),
                });
            },
            _ => {
                self.pictures.ask(&item, cx);
                self.chat.update(cx, |chat, cx| chat.open_media(&media, window, cx));
            },
        }
        cx.notify();
    }

    fn view(&mut self, shown: usize, window: &mut Frame, cx: &mut Context<Self>) {
        // From the oldest to the newest, as in the chat.
        let near = (shown.saturating_sub(AROUND)..(shown + AROUND + 1).min(self.shown.len())).rev();
        let near = near.map(|i| {
            let it = self.item(i);
            let when = format!("{}, {}", day(it.timestamp), platform::format_time(it.timestamp as i64, platform::DateStyle::Clock));
            (it.dispatch_id.clone(), it.sender_name.clone(), when)
        });
        let (near, chat, item) = (near.collect::<Vec<_>>(), self.id.clone(), self.item(shown).dispatch_id.clone());
        let shots = cx.background_spawn(async move {
            let private = private(&chat);
            let shot = |(item, who, when): (Id, String, String)| {
                let media = read(&chat, &item, private).filter(|it| matches!(it.sort, Sort::Photo | Sort::Video) && it.state == State::Here)?;
                Some(Shot { media, who: who.into(), when: when.into(), words: SharedString::default() })
            };
            near.into_iter().filter_map(shot).collect::<Vec<_>>()
        });
        cx.spawn_in(window, async move |this, cx| {
            let shots = shots.await;
            this.update_in(cx, |this, window, cx| {
                let Some(at) = shots.iter().position(|shot| shot.media.item == item) else { return };
                let (small, me) = (this.pictures.get(&item).and_then(|it| it.image.clone()), cx.entity());
                let chat = this.chat.clone();
                window.defer(cx, move |window, cx| chat.update(cx, |chat, cx| chat.view(shots, at, small, Some(me), window, cx)));
            })
            .ok();
        })
        .detach();
    }

    fn see_in_chat(&self, item: Id, cx: &mut Context<Self>) {
        let chat = self.id.clone();
        let row = cx.background_spawn(async move {
            Some(Stored::get_live(chat.as_slice().try_into().ok()?, item.as_slice().try_into().ok()?)?.inner.id.to_string())
        });
        cx.spawn(async move |this, cx| {
            let Some(row) = row.await else { return };
            this.update(cx, |this, cx| {
                this.chat.update(cx, |chat, cx| chat.jump(row, cx));
                cx.emit(Leaves::Panel);
            })
            .ok();
        })
        .detach();
    }

    fn menu(&mut self, item: Id, at: Point<Pixels>, window: &mut Frame, cx: &mut Context<Self>) {
        let Some(shown) = self.find_item(&item) else { return };
        let who = self.item(shown).sender_name.clone();
        let Some(Some(media)) = self.held.get(&item).cloned() else { return };
        let (this, chat) = (cx.weak_entity(), self.chat.downgrade());
        let mut choices = vec![Choice::new("Show in chat", {
            let item = item.clone();
            move |_, cx| drop(this.update(cx, |this, cx| this.see_in_chat(item, cx)))
        })
        .icon(icon::chat::outlined::MESSAGE_TEXT)];
        let subject = one_line(&format!("{who}: {}", media.word())).into();
        self.chat.update(cx, |it, cx| {
            choices.extend(it.media_choices(std::slice::from_ref(&media), Some(&media), cx));
            choices.push(Choice::new("Forward", move |_, cx| drop(chat.update(cx, |_, cx| cx.emit(Event::Forward(vec![item], subject))))).icon(icon::chat::outlined::FORWARD));
            let menu = cx.new(|cx| Popup::menu(at, choices, window, cx));
            cx.emit(Event::Open(menu));
        });
    }

    /// What all of them have: a name, a click, a menu and the keyboard.
    fn base(&self, shown: usize, label: String, bounds: Bounds<Pixels>, theme: Theme, window: &mut Frame, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let item = self.item(shown).dispatch_id.clone();
        let (id, pressed) = (SharedString::from(format!("shared {item:x?}")), item.clone());
        let (ring, accent, over) = (focus(&id, window, cx), theme.accent, theme.card_high);
        let (edge, photo) = (ring.clone(), self.part == Part::Photos);
        let back = surface(if photo { ROUND } else { 14. }, move |hovered, window| {
            (if hovered && !photo { over } else { clear(over) }, mix(clear(accent), accent, focused(&edge, window)))
        });
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(label)
            .track_focus(&ring)
            .absolute()
            .left(bounds.left())
            .top(bounds.top())
            .w(bounds.size.width)
            .h(bounds.size.height)
            .cursor_pointer()
            .hover(|style| style)
            .child(back)
            .on_click(cx.listener(move |this, _, window, cx| this.open(item.clone(), window, cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.menu(pressed.clone(), event.position, window, cx);
            }))
    }

    fn photo(&self, shown: usize, at: Point<Pixels>, theme: Theme, window: &mut Frame, cx: &mut Context<Self>) -> AnyElement {
        let it = self.item(shown);
        let (item, side) = (&it.dispatch_id, px(self.cell()));
        let media = self.held.get(item).and_then(Option::as_ref);
        let state = media.map(|media| self.pictures.state(media, cx));
        let note = media.zip(state).map(|(media, state)| (media.word().to_string(), media.note(state)));
        let label = note.map_or("Photo".into(), |(word, note)| format!("{word} from {}, {}, {note}", it.sender_name, day(it.timestamp)));
        let base = self.base(shown, label, Bounds::new(at, gpui::size(side, side)), theme, window, cx);
        let (Some(media), Some(state), Some(picture)) = (media, state, self.pictures.get(item)) else { return base.into_any_element() };
        let away = self.viewing.as_ref().is_some_and(|(it, _)| it == item);
        let wait = matches!(state, State::Held | State::Failed | State::Preparing(_));
        let why = SharedString::from(media.note(state));
        // Without a picture it lies there as the file it is.
        let look = match media.is_picture() {
            true => div().absolute().inset(px(0.)).children(crate::tiles::picture(media, state, [ROUND; 4], gpui::size(side, side), picture, theme.accent, self.clock)),
            false => div().absolute().inset(px(0.)).flex().items_center().justify_center().child(file_box(media, state, picture, theme.accent, self.clock)),
        };
        base.opacity(if away { 0. } else { 1. })
            .child(look)
            .when(wait, |it| it.tooltip(move |_, cx| cx.new(|_| Tooltip(why.clone())).into()))
            .into_any_element()
    }

    fn row(&self, shown: usize, y: f32, theme: Theme, window: &mut Frame, cx: &mut Context<Self>) -> AnyElement {
        let it = self.item(shown);
        let (item, from) = (&it.dispatch_id, format!("{} · {}", it.sender_name, day(it.timestamp)));
        let media = self.held.get(item).and_then(Option::as_ref);
        let bounds = Bounds::new(point(px(SIDE), px(y)), gpui::size(px(self.size.0 - 2. * SIDE), px(ROW)));
        let small = |text: String| div().truncate().text_size(px(12.)).line_height(px(16.)).text_color(theme.muted).child(text);
        if self.part == Part::Voice {
            let on = Voice::get(cx).read(cx).plays(item);
            let turn = glide(&format!("shared voice {item:x?}"), on as u8 as f32, Motion::snappy, 0.25, window, cx);
            let base = self.base(shown, format!("Voice message, {from}"), bounds, theme, window, cx);
            let voice = media.map(|media| crate::voice::message(media, turn, theme.text, theme.accent, theme.accent_fill, cx));
            let from = div().absolute().right(px(8.)).bottom(px(9.)).max_w(px(self.size.0 - 170.)).child(small(from));
            return base.child(div().absolute().inset(px(0.)).px(px(8.)).children(voice)).child(from).into_any_element();
        }
        let state = media.map(|media| self.pictures.state(media, cx));
        let note = match media.zip(state) {
            Some(_) if self.chat.read(cx).saving.contains(item) => "Saving".into(),
            Some((media, state)) => media.note(state),
            None => ui::amount(it.size),
        };
        let name = SharedString::from(file_name(&it.name));
        let query = self.find.read(cx).text().trim().to_lowercase();
        let mark = gpui::HighlightStyle { color: Some(theme.accent.into()), ..Default::default() };
        let title = StyledText::new(name.clone()).with_highlights(found(&name, &query, 0).map(|part| (part, mark)));
        let title = div().text_ellipsis_middle().overflow_hidden().whitespace_nowrap().font_weight(gpui::FontWeight::MEDIUM).child(title);
        let words = div().flex_1().min_w_0().child(title).child(small(format!("{note} · {from}")));
        let icon = media.zip(state).zip(self.pictures.get(item)).map(|((media, state), picture)| file_box(media, state, picture, theme.accent, self.clock));
        self.base(shown, format!("{name}, {note}, {from}"), bounds, theme, window, cx)
            .child(div().absolute().inset(px(0.)).px(px(8.)).flex().items_center().gap(px(10.)).child(icon.unwrap_or_else(|| div().size(px(44.)))).child(words))
            .into_any_element()
    }
}

impl Render for Shared {
    fn render(&mut self, window: &mut Frame, cx: &mut Context<Self>) -> impl IntoElement {
        let (theme, dt, scale) = (Theme::of(window), frame_time(self.drawn, cx), window.scale_factor());
        let columns = ((self.size.0 - 2. * SIDE) / CELL).ceil().max(3.) as usize;
        if self.columns != columns {
            self.columns = columns;
            self.lay(cx);
        }
        let parts = self.parts();
        let files = self.all.iter().flatten().filter(|it| Part::of(it) == Some(Part::Files)).count();
        let find = self.part == Part::Files && (files > FEW || !self.find.read(cx).text().is_empty());
        let height = self.size.1 - if parts.len() > 1 { 42. } else { 0. } - if find { 44. } else { 0. };
        let top = -f32::from(self.scroll.offset().y);
        let near: Vec<(f32, Vec<usize>)> = self.within(top - NEAR, top + height + NEAR).iter().map(|(y, line)| {
            (*y, match line {
                Line::Month(_) => vec![],
                Line::Photos(all) => all.clone().collect(),
                Line::Row(i) => vec![*i],
            })
        })
        .collect();
        let seen: Vec<Id> = near.iter().flat_map(|(_, all)| all).map(|i| self.item(*i).dispatch_id.clone()).collect();
        self.fetch(&seen, cx);
        let (this, side) = (cx.weak_entity(), (self.cell() * scale).round() as u32);
        let mut moving = false;
        self.pictures.begin();
        for item in &seen {
            if let Some(Some(media)) = self.held.get(item) {
                moving |= self.pictures.show(&self.id, media, ((side, side), [ROUND * scale; 4]), dt, this.clone(), cx);
            }
        }
        self.pictures.end(window);
        self.clock += if dt.is_finite() { dt } else { 0. };
        self.drawn = moving.then(|| cx.background_executor().now());
        if moving {
            window.request_animation_frame();
        }
        let cell = self.cell();
        let mut rows = vec![];
        for (y, all) in near {
            for (i, shown) in all.into_iter().enumerate() {
                rows.push(match self.part {
                    Part::Photos => self.photo(shown, point(px(SIDE + i as f32 * (cell + GAP)), px(y)), theme, window, cx),
                    _ => self.row(shown, y, theme, window, cx),
                });
            }
        }
        rows.extend(self.within(top - NEAR, top + height + NEAR).iter().filter_map(|(y, line)| {
            let Line::Month(name) = line else { return None };
            let name = div().absolute().left(px(SIDE + 2.)).top(px(y + 10.)).text_size(px(13.)).font_weight(gpui::FontWeight::MEDIUM).text_color(theme.muted).child(name.clone());
            Some(name.into_any_element())
        }));
        let empty = (self.all.is_some() && self.shown.is_empty()).then(|| {
            let text = if parts.is_empty() { "Nothing here any more" } else { "Nothing found" };
            div().absolute().top(px(50.)).w_full().text_center().text_color(theme.muted).child(text)
        });
        let tabs = (parts.len() > 1).then(|| {
            let (names, me) = (parts.iter().map(|part| part.name()).collect::<Vec<_>>(), cx.weak_entity());
            let at = parts.iter().position(|part| *part == self.part).unwrap_or(0);
            let wide = (self.size.0 - 2. * SIDE - 4.) / parts.len() as f32;
            let set = move |at: usize, _: &mut Frame, cx: &mut App| {
                let part = parts[at];
                me.update(cx, |this, cx| if this.part != part {
                    this.part = part;
                    this.scroll.set_offset(Point::default());
                    this.lay(cx);
                })
                .ok();
            };
            div().h(px(42.)).px(px(SIDE)).child(segments("Shared", &names, at, wide, window, cx, set))
        });
        let mut bright = theme;
        (bright.page, bright.grouped_page) = (theme.card, theme.card);
        let find = find.then(|| div().h(px(44.)).px(px(SIDE)).child(field(&self.find, bright, window, cx)));
        div().size_full().children(tabs).children(find).child(
            div()
                .relative()
                .w_full()
                .h(px(height))
                .child(
                    div()
                        .id("shared")
                        .role(Role::List)
                        .aria_label(self.part.name())
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&self.scroll)
                        .child(div().relative().w_full().h(px(self.tall + SIDE)).children(rows))
                        .children(empty),
                )
                .child(div().absolute().top_0().size_full().child(scrollbar("shared bar", &self.scroll, window, cx))),
        )
    }
}
