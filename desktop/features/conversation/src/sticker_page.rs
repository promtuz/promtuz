//! Every pack of stickers on a page of its own, where they are brought in, ordered, named and moved.

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Instant;

use common::proto::sticker::PACK_MAX_STICKERS;
use common::proto::sticker::PACK_NAME_MAX;
use gpui::App;
use gpui::DismissEvent;
use gpui::Div;
use gpui::FontWeight;
use gpui::PathPromptOptions;
use gpui::RenderImage;
use gpui::ScrollHandle;
use gpui::Stateful;
use gpui::svg;
use pz::api::stickers::NamedSticker;
use pz::api::stickers::edit_sticker_pack;
use pz::api::stickers::named_stickers;
use pz::api::stickers::refresh_sticker_packs;
use pz::api::stickers::remove_from_sticker_tray;
use pz::api::stickers::remove_sticker_pack;
use pz::api::stickers::sticker_image;
use pz::platform::CoreError;
use session::bring;
use ui::Answer;
use ui::Ask;
use ui::Choice;
use ui::FULL;
use ui::FocusNext;
use ui::FocusPrevious;
use ui::Squircle;
use ui::clear;
use ui::field;
use ui::focus;
use ui::focused;
use ui::glide;
use ui::half;
use ui::icon;
use ui::mix;
use ui::next_within;
use ui::scrollbar;

use super::*;
use crate::composer::stay;
use crate::editor::Editor;
use crate::editor::Frames;
use crate::pictures::Shows;
use crate::shelf;
use crate::shelf::Key;
use crate::shelf::Query;
use crate::shelf::Shelf;
use crate::shelf::TRAY;
use crate::sticker_card::EditPicture;
use crate::sticker_card::StickerCard;
use crate::stickers::media;

const SIDE: f32 = 280.;
/// The packs without their names, in a small window.
const STRIP: f32 = 72.;
const NARROW: f32 = 640.;
const TOP: f32 = 102.;
const ROW: f32 = 52.;
const COVER: f32 = 36.;
const HEAD: f32 = 104.;
/// The card that files are dropped on, and the space below it.
const CARD: f32 = 232.;
const LEAST: f32 = 96.;
const MOST: usize = 6;
const WIDEST: f32 = 760.;
/// So many are made into stickers at once.
const LANES: usize = 3;
const TOLD: Duration = Duration::from_secs(7);

pub enum Said {
    Open(Entity<Popup>),
    Complain(&'static str, SharedString),
}

/// What is carried is in the page.
struct Carry;

/// What the pointer carries: up to three pictures and how many there are.
struct Carried {
    images: Vec<Arc<RenderImage>>,
    count:  usize,
    from:   Point<Pixels>,
}

#[derive(Clone, PartialEq)]
enum Over {
    Pack(Id),
    New,
    /// Before what is there of the others.
    Place(usize),
    /// Files over the page.
    Page,
}

/// Files that are on their way to a pack, or to the tray.
struct Coming {
    turn: usize,
    into: Id,
    /// How many there are, once that is known, and how many were looked at.
    all:  usize,
    done: usize,
    made: Vec<NamedSticker>,
}

struct Told {
    text: SharedString,
    undo: bool,
}

pub struct StickerPage {
    shelves:  Vec<Shelf>,
    loaded:   bool,
    /// What is here isn't what was saved.
    failed:   bool,
    open:     Id,
    chosen:   Vec<Key>,
    carried:  Vec<Key>,
    over:     Option<Over>,
    /// What changed packs were before, the last change at the end.
    before:   Vec<Vec<Shelf>>,
    /// Packs to publish.
    dirty:    Vec<Id>,
    saving:   Option<Id>,
    /// Pictures that were in the tray.
    seen:     HashSet<Id>,
    coming:   Vec<Coming>,
    told:     Option<Told>,
    turn:     usize,
    /// What the pack is called that came in last.
    title:    String,
    search:   Entity<TextField>,
    searched: String,
    /// Searches every emoji once, so it is kept.
    query:    Query,
    link:     Entity<TextField>,
    /// Why the link didn't work, or nothing while it is opened.
    trouble:  Option<SharedString>,
    linking:  bool,
    pictures: Pictures,
    scroll:   ScrollHandle,
    packs:    ScrollHandle,
    grid:     Rc<Cell<Bounds<Pixels>>>,
    shown:    Motion,
    closing:  bool,
    focus:    FocusHandle,
    drawn:    Option<Instant>,
}

impl EventEmitter<DismissEvent> for StickerPage {}
impl EventEmitter<Said> for StickerPage {}

impl gpui::Focusable for StickerPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Shows for StickerPage {
    fn pictures(&mut self) -> &mut Pictures {
        &mut self.pictures
    }
}

fn some(count: usize) -> String {
    if count == 1 { "1 sticker".into() } else { format!("{count} stickers") }
}

impl StickerPage {
    pub fn new(window: &mut Frame, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| {
            this.pictures.clear(cx);
            let gone: Vec<_> = this.seen.drain().filter(|id| !this.shelves.iter().any(|it| it.is_tray() && it.has(id))).collect();
            if !gone.is_empty() {
                cx.background_spawn(async move { remove_from_sticker_tray(gone) }).detach();
            }
        })
        .detach();
        let search = cx.new(|cx| TextField::new("Search by name or emoji", 40, window, cx));
        let link = cx.new(|cx| TextField::new("signal.art/addstickers/…", 2000, window, cx));
        cx.observe(&search, |this, search, cx| {
            let text = search.read(cx).text();
            if *text != *this.searched {
                this.searched = text.to_string();
                this.query = Query::new(&this.searched);
                this.scroll.set_offset(Point::default());
                cx.notify();
            }
        })
        .detach();
        for field in [&search, &link] {
            cx.subscribe_in(field, window, |this, field, event, window, cx| match event {
                FieldEvent::Cancel => {
                    field.update(cx, |field, cx| field.set_text(SharedString::default(), cx));
                    this.trouble = None;
                    this.focus.focus(window, cx);
                },
                // Losing the keyboard submits too.
                FieldEvent::Submit if *field == this.link && field.focus_handle(cx).is_focused(window) => this.follow(cx),
                _ => {},
            })
            .detach();
        }
        let mut this = Self {
            shelves: vec![],
            loaded: false,
            failed: false,
            open: TRAY.to_vec(),
            chosen: vec![],
            carried: vec![],
            over: None,
            before: vec![],
            dirty: vec![],
            saving: None,
            seen: HashSet::new(),
            coming: vec![],
            told: None,
            turn: 0,
            title: String::new(),
            search,
            searched: String::new(),
            query: Query::default(),
            link,
            trouble: None,
            linking: false,
            pictures: Pictures::default(),
            scroll: ScrollHandle::new(),
            packs: ScrollHandle::new(),
            grid: Rc::default(),
            shown: Motion::smooth(0., FULL),
            closing: false,
            focus: cx.focus_handle(),
            drawn: None,
        };
        cx.subscribe(&Session::get(cx).clone(), |this, _, change, cx| {
            if matches!(change, Change::Data(tables) if tables.iter().any(|it| it.contains("sticker"))) && this.is_idle() {
                this.load(cx);
            }
        })
        .detach();
        refresh_sticker_packs();
        this.load(cx);
        this
    }

    /// Shows this pack, or the first of ours. It may have been closed before.
    pub fn show(&mut self, pack: Option<Id>, cx: &mut Context<Self>) {
        self.closing = false;
        let first = || self.shelves.iter().filter(|it| !it.is_tray()).max_by_key(|it| it.mine).map(|it| it.id.clone());
        if let Some(pack) = pack.or_else(|| first().filter(|_| self.shelf(&TRAY.to_vec()).is_none_or(|it| it.all.is_empty()))) {
            self.go(pack, cx);
        }
        cx.notify();
    }

    fn is_idle(&self) -> bool {
        self.loaded && self.dirty.is_empty() && self.saving.is_none() && self.coming.is_empty() && self.carried.is_empty()
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let (first, wanted) = (!self.loaded, (!self.loaded && self.open != TRAY).then(|| self.open.clone()));
        let shelves = cx.background_spawn(async move { shelf::load(first) });
        // The tray isn't tidied up before it is known what didn't get out of it.
        let this = cx.entity();
        cx.spawn(async move |_, cx| {
            let mut shelves = shelves.await;
            this.update(cx, |this, cx| {
                this.loaded = true;
                if !first && !this.failed && !this.is_idle() {
                    return;
                }
                this.seen.extend(shelf::ids(&shelves[0].all));
                if !first {
                    let drafts = this.shelves.iter().filter(|it| it.is_new() && !shelves.iter().any(|new| new.id == it.id));
                    let drafts: Vec<_> = drafts.map(|it| Shelf { all: vec![], ..it.clone() }).collect();
                    shelves.splice(1..1, drafts);
                    if !std::mem::take(&mut this.failed) {
                        shelves[0] = this.shelves[0].clone();
                    }
                }
                if this.shelves == shelves {
                    return;
                }
                this.shelves = shelves;
                this.before.clear();
                this.chosen.clear();
                if first && wanted.is_none() {
                    this.show(None, cx);
                }
                if this.shelf(&this.open).is_none() {
                    this.open = TRAY.to_vec();
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn close(&mut self, window: &mut Frame, cx: &mut Context<Self>) {
        if !std::mem::replace(&mut self.closing, true) {
            cx.stop_active_drag(window);
            cx.emit(DismissEvent);
            cx.notify();
        }
    }

    fn shelf(&self, id: &Id) -> Option<&Shelf> {
        self.shelves.iter().find(|it| it.id == *id)
    }

    fn go(&mut self, pack: Id, cx: &mut Context<Self>) {
        if self.open != pack {
            self.open = pack;
            self.chosen.clear();
        }
        self.scroll.set_offset(Point::default());
        self.search.update(cx, |field, cx| if !field.text().is_empty() { field.set_text(SharedString::default(), cx) });
        cx.notify();
    }

    /// Those on the right, where they are in their packs.
    fn listed(&self) -> Vec<(Id, NamedSticker)> {
        let query = &self.query;
        let of = |it: &Shelf, all: Vec<NamedSticker>| all.into_iter().map(|one| (it.id.clone(), one)).collect::<Vec<_>>();
        if !query.is_empty() {
            return self.shelves.iter().flat_map(|it| of(it, it.all.iter().filter(|one| query.finds(one)).cloned().collect())).collect();
        }
        let Some(open) = self.shelf(&self.open) else { return vec![] };
        match self.over {
            Some(Over::Place(at)) => of(open, shelf::placed(&open.all, &self.carried, at)),
            _ => of(open, open.all.clone()),
        }
    }

    /// Takes these in place of those it has, and publishes them.
    fn take(&mut self, new: Vec<Shelf>, cx: &mut Context<Self>) {
        for it in new {
            let Some(old) = self.shelves.iter_mut().find(|old| old.id == it.id) else { continue };
            let id = it.id.clone();
            *old = Shelf { base: old.base.clone(), ..it };
            self.dirty.retain(|it| *it != id);
            if !old.is_tray() && !(old.is_new() && old.all.is_empty() && self.saving.as_ref() != Some(&id)) {
                self.dirty.push(id);
            }
        }
        let shelves = &self.shelves;
        self.chosen.retain(|key| shelves.iter().any(|it| it.id == key.0 && it.has(&key.1)));
        self.save(cx);
        cx.notify();
    }

    /// As `take`, and it can be undone. A pack that would lose its last sticker goes, if they want that.
    fn change(&mut self, new: Vec<Shelf>, told: Option<String>, window: &mut Frame, cx: &mut Context<Self>) {
        if new.is_empty() {
            return;
        }
        if let Some(empty) = self.emptied(&new) {
            return self.ask_to_remove(empty, new, window, cx);
        }
        let old = new.iter().filter_map(|it| self.shelf(&it.id)).cloned().collect();
        self.before.push(old);
        self.take(new, cx);
        // What had the keyboard may be gone.
        self.focus.focus(window, cx);
        if let Some(text) = told {
            self.tell(text, true, cx);
        }
    }

    /// A published pack that wouldn't have any.
    fn emptied(&self, new: &[Shelf]) -> Option<Shelf> {
        new.iter().find(|it| it.all.is_empty() && self.shelf(&it.id).is_some_and(|it| !it.base.is_empty())).cloned()
    }

    fn undo(&mut self, window: &mut Frame, cx: &mut Context<Self>) {
        let Some(old) = self.before.last().cloned() else { return };
        self.told = None;
        if let Some(empty) = self.emptied(&old) {
            return self.ask_to_remove(empty, old, window, cx);
        }
        self.before.pop();
        self.take(old, cx);
    }

    fn tell(&mut self, text: String, undo: bool, cx: &mut Context<Self>) {
        self.turn += 1;
        let turn = self.turn;
        self.told = Some(Told { text: text.into(), undo });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TOLD).await;
            this.update(cx, |this, cx| {
                if this.turn == turn {
                    this.told = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// One pack after another, and each as it is then. It goes on when the page is closed.
    fn save(&mut self, cx: &mut Context<Self>) {
        if self.dirty.is_empty() || self.saving.is_some() {
            return;
        }
        self.saving = Some(self.open.clone());
        let this = cx.entity();
        cx.spawn(async move |_, cx| {
            loop {
                let next = this.update(cx, |this, cx| {
                    let next = shelf::next(&this.shelves, &this.dirty).map(|at| this.dirty.remove(at));
                    this.saving = next.clone();
                    cx.notify();
                    next.map(|id| (this.shelf(&id).cloned(), id))
                });
                let Some((shelf, id)) = next else { return };
                let Some(Shelf { name, all, base, .. }) = shelf else { continue };
                let (pack, sent) = (id.clone(), shelf::ids(&all));
                let saved = cx.background_spawn(async move {
                    match all.is_empty() {
                        true => remove_sticker_pack(pack.clone())?,
                        false => edit_sticker_pack(pack.clone(), name, all, base).await?,
                    }
                    named_stickers(pack)
                });
                let saved = saved.await;
                this.update(cx, |this, cx| this.saved(id, sent, saved, cx));
            }
        })
        .detach();
    }

    fn saved(&mut self, id: Id, sent: Vec<Id>, saved: Result<Vec<NamedSticker>, CoreError>, cx: &mut Context<Self>) {
        match saved {
            Ok(all) if all.is_empty() => {
                self.shelves.retain(|it| it.id != id);
                if self.open == id {
                    self.open = TRAY.to_vec();
                }
            },
            Ok(all) => {
                let Some(shelf) = self.shelves.iter_mut().find(|it| it.id == id) else { return };
                shelf.base = shelf::ids(&all);
                // Another device added these.
                let more: Vec<_> = all.iter().filter(|it| !sent.contains(&it.sticker.id)).cloned().collect();
                if !more.is_empty() {
                    self.before.clear();
                }
                if !self.dirty.contains(&id) {
                    shelf.all = all;
                } else {
                    let more: Vec<_> = more.into_iter().filter(|it| !shelf.has(&it.sticker.id)).collect();
                    shelf.all.extend(more);
                }
            },
            Err(error) => {
                let why = match error {
                    CoreError::Refused { msg } => msg.into(),
                    _ => "Check your connection and try again.".into(),
                };
                (self.before, self.dirty, self.told, self.saving, self.failed) = (vec![], vec![], None, None, true);
                cx.emit(Said::Complain("Your last change wasn’t saved", why));
                self.load(cx);
            },
        }
        cx.notify();
    }

    fn ask_to_remove(&mut self, pack: Shelf, new: Vec<Shelf>, window: &mut Frame, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let remove = Choice::new("Remove", move |_, cx| {
            this.update(cx, |this, cx| {
                this.before.clear();
                this.take(new, cx);
            })
            .ok();
        });
        let text = match pack.mine {
            true => "You made this pack. It can only come back from a sticker of it in one of your chats, and without one you can’t change it again.",
            false => "It can come back from a sticker of it in one of your chats.",
        };
        let choices = vec![Choice::new("Cancel", |_, _| {}), remove.danger()];
        let popup = cx.new(|cx| Popup::dialog(format!("Remove {}?", pack.name), text, choices, window, cx));
        cx.emit(Said::Open(popup));
    }

    fn remove_pack(&mut self, pack: Id, window: &mut Frame, cx: &mut Context<Self>) {
        let Some(shelf) = self.shelf(&pack).cloned() else { return };
        if shelf.is_new() && shelf.all.is_empty() {
            self.shelves.retain(|it| it.id != pack);
            return self.go(TRAY.to_vec(), cx);
        }
        self.ask_to_remove(shelf.clone(), vec![Shelf { all: vec![], ..shelf }], window, cx);
    }

    fn send_to(&mut self, keys: Vec<Key>, to: &Id, copy: bool, window: &mut Frame, cx: &mut Context<Self>) {
        let Some(name) = self.shelf(to).map(|it| it.name.clone()) else { return };
        let new = shelf::moved(&self.shelves, &keys, to, copy);
        let had = self.shelf(to).map_or(0, |it| it.all.len());
        let went = new.iter().find(|it| it.id == *to).map_or(0, |it| it.all.len() - had);
        let stays = copy || new.len() == 1;
        let told = match went {
            0 if new.is_empty() && self.shelf(to).is_some_and(|it| it.room() == 0) => return self.tell(format!("{name} is full"), false, cx),
            0 => format!("{name} has them already"),
            _ => format!("{} {went} to {name}", if stays { "Copied" } else { "Moved" }),
        };
        if new.is_empty() {
            return self.tell(told, false, cx);
        }
        self.change(new, Some(told), window, cx);
        self.chosen.clear();
    }

    fn name_pack(&mut self, pack: Option<Id>, then: Vec<Key>, copy: bool, window: &mut Frame, cx: &mut Context<Self>) {
        let old = pack.as_ref().and_then(|id| self.shelf(id)).map(|it| it.name.clone());
        let (title, text) = if pack.is_some() { ("Rename pack", old.unwrap_or_default()) } else { ("New pack", std::mem::take(&mut self.title)) };
        let text: String = text.chars().take(PACK_NAME_MAX).collect();
        let ask = cx.new(|cx| Ask::new(title, "Anyone you send a sticker to can see it.", false, vec![("Name", text.into(), PACK_NAME_MAX)], window, cx));
        cx.subscribe_in(&ask, window, move |this, _, Answer(said), window, cx| {
            let name = said[0].clone();
            if let Some(id) = &pack {
                let Some(shelf) = this.shelf(id).filter(|it| it.name != name).cloned() else { return };
                return if shelf.is_new() { this.take(vec![Shelf { name, ..shelf }], cx) } else { this.change(vec![Shelf { name, ..shelf }], None, window, cx) };
            }
            let id = rand::random::<[u8; 16]>().to_vec();
            let at = this.shelves.iter().rposition(|it| it.mine).map_or(0, |at| at + 1);
            this.shelves.insert(at, Shelf { id: id.clone(), name, mine: true, base: vec![], all: vec![] });
            if then.is_empty() {
                return this.go(id, cx);
            }
            this.send_to(then.clone(), &id, copy, window, cx);
        })
        .detach();
        let popup = cx.new(|cx| Popup::view(None, ask, window, cx));
        cx.emit(Said::Open(popup));
    }

    /// Where the chosen ones may go.
    fn choose_pack(&mut self, copy: bool, at: Point<Pixels>, window: &mut Frame, cx: &mut Context<Self>) {
        let keys = self.chosen.clone();
        let this = cx.weak_entity();
        let to = |id: Option<Id>| {
            let (this, keys) = (this.clone(), keys.clone());
            move |window: &mut Frame, cx: &mut App| {
                this.update(cx, |this, cx| match &id {
                    Some(id) => this.send_to(keys, id, copy, window, cx),
                    None => this.name_pack(None, keys, copy, window, cx),
                })
                .ok();
            }
        };
        let may = self.shelves.iter().filter(|it| it.mine && !it.is_tray() && keys.iter().any(|key| key.0 != it.id));
        let mut choices: Vec<_> = may.map(|it| Choice::new(it.name.clone(), to(Some(it.id.clone()))).icon(icon::chat::outlined::STICKER)).collect();
        choices.push(Choice::new("New pack", to(None)).icon(icon::morph::outlined::PLUS));
        let popup = cx.new(|cx| Popup::menu(at, choices, window, cx));
        cx.emit(Said::Open(popup));
    }

    fn pack_menu(&mut self, at: Point<Pixels>, window: &mut Frame, cx: &mut Context<Self>) {
        let Some(shelf) = self.shelf(&self.open) else { return };
        let (id, mine, this) = (shelf.id.clone(), shelf.mine, cx.weak_entity());
        let act = |act: fn(&mut Self, Id, &mut Frame, &mut Context<Self>)| {
            let (this, id) = (this.clone(), id.clone());
            move |window: &mut Frame, cx: &mut App| drop(this.update(cx, |this, cx| act(this, id, window, cx)))
        };
        let mut choices = vec![];
        if mine {
            choices.push(Choice::new("Rename", act(|this, id, window, cx| this.name_pack(Some(id), vec![], false, window, cx))).icon(icon::actions::outlined::EDIT));
        }
        choices.push(Choice::new("Remove pack", act(Self::remove_pack)).icon(icon::actions::outlined::TRASH).danger());
        let popup = cx.new(|cx| Popup::menu(at, choices, window, cx));
        cx.emit(Said::Open(popup));
    }

    fn remove_chosen(&mut self, window: &mut Frame, cx: &mut Context<Self>) {
        let count = self.chosen.iter().filter(|key| self.shelf(&key.0).is_some_and(|it| it.mine)).count();
        if count > 0 {
            let new = shelf::without(&self.shelves, &self.chosen);
            self.change(new, Some(format!("Removed {}", some(count))), window, cx);
        }
    }

    fn empty_tray(&mut self, _: &ClickEvent, window: &mut Frame, cx: &mut Context<Self>) {
        let Some(tray) = self.shelf(&TRAY.to_vec()).filter(|it| !it.all.is_empty()).cloned() else { return };
        let count = tray.all.len();
        self.change(vec![Shelf { all: vec![], ..tray }], Some(format!("Deleted {}", some(count))), window, cx);
    }

    fn choose(&mut self, key: Key, many: bool, cx: &mut Context<Self>) {
        let listed = self.listed();
        let place = |key: &Key| listed.iter().position(|(id, it)| *id == key.0 && it.sticker.id == key.1);
        if let Some((from, to)) = self.chosen.last().filter(|_| many).and_then(|last| Some((place(last)?, place(&key)?))) {
            for (id, it) in &listed[from.min(to)..=from.max(to)] {
                let key = (id.clone(), it.sticker.id.clone());
                if !self.chosen.contains(&key) {
                    self.chosen.push(key);
                }
            }
        } else if let Some(at) = self.chosen.iter().position(|it| *it == key) {
            self.chosen.remove(at);
        } else {
            self.chosen.push(key);
        }
        cx.notify();
    }

    /// The dialog with its name and emoji.
    fn about(&mut self, key: Key, window: &mut Frame, cx: &mut Context<Self>) {
        let Some(sticker) = self.shelf(&key.0).and_then(|it| it.all.iter().find(|it| it.sticker.id == key.1)).cloned() else { return };
        let (card, of) = (cx.new(|cx| StickerCard::new(sticker, window, cx)), key.clone());
        cx.subscribe_in(&card, window, move |this, _, (name, emoji): &(String, String), window, cx| {
            let Some(mut shelf) = this.shelf(&key.0).cloned() else { return };
            let Some(it) = shelf.all.iter_mut().find(|it| it.sticker.id == key.1) else { return };
            if (&it.name, &it.emoji) != (name, emoji) {
                (it.name, it.emoji) = (name.clone(), emoji.clone());
                this.change(vec![shelf], None, window, cx);
            }
        })
        .detach();
        cx.subscribe(&card, |_, _, popup: &Entity<Popup>, cx| cx.emit(Said::Open(popup.clone()))).detach();
        let key = of.clone();
        cx.subscribe_in(&card, window, move |this, _, _: &EditPicture, window, cx| this.edit_picture(key.clone(), window, cx)).detach();
        let popup = cx.new(|cx| Popup::view(None, card, window, cx));
        cx.emit(Said::Open(popup));
    }

    fn edit_picture(&mut self, key: Key, window: &mut Frame, cx: &mut Context<Self>) {
        let Some(sticker) = self.shelf(&key.0).and_then(|it| it.all.iter().find(|it| it.sticker.id == key.1)).cloned() else { return };
        let of = sticker.sticker.clone();
        let frames = cx.background_spawn(async move { Frames::read(sticker_image(of).await?) });
        cx.spawn_in(window, async move |this, cx| {
            let frames = frames.await;
            this.update_in(cx, |_, window, cx| {
                let frames = match frames {
                    Ok(frames) => frames,
                    Err(error) => {
                        log::warn!("STICKERS: couldn't open a picture: {error:#}");
                        return cx.emit(Said::Complain("This picture can’t be changed", "It couldn’t be loaded. Try again later.".into()));
                    },
                };
                let editor = cx.new(|cx| Editor::new(sticker, frames, window, cx));
                cx.subscribe_in(&editor, window, move |this, _, made: &NamedSticker, window, cx| this.changed(&key, made, window, cx)).detach();
                let popup = cx.new(|cx| Popup::view(None, editor, window, cx).steady());
                cx.emit(Said::Open(popup));
            })
            .ok();
        })
        .detach();
    }

    /// The new picture takes the place of the old one.
    fn changed(&mut self, key: &Key, made: &NamedSticker, window: &mut Frame, cx: &mut Context<Self>) {
        let id = made.sticker.id.clone();
        self.seen.insert(id.clone());
        let Some(mut shelf) = self.shelf(&key.0).cloned() else { return };
        let (has, Some(it)) = (shelf.has(&id), shelf.all.iter_mut().find(|it| it.sticker.id == key.1)) else { return };
        if has {
            return self.tell("This pack has that picture already".into(), false, cx);
        }
        // Its name may have changed since.
        it.sticker = made.sticker.clone();
        self.change(vec![shelf], Some("Changed the picture".into()), window, cx);
    }

    fn lift(&mut self, key: Key, from: Point<Pixels>, cx: &mut Context<Self>) -> Carried {
        // In the order they are on the page.
        self.carried = match self.chosen.contains(&key) {
            true => self.listed().into_iter().map(|(id, it)| (id, it.sticker.id)).filter(|it| self.chosen.contains(it)).collect(),
            false => vec![key.clone()],
        };
        let first = std::iter::once(&key).chain(self.carried.iter().filter(|it| **it != key));
        let images = first.filter_map(|it| self.pictures.get(&it.1)?.image.clone()).take(3).collect();
        cx.notify();
        Carried { images, count: self.carried.len(), from }
    }

    fn put_down(&mut self, window: &mut Frame, cx: &mut Context<Self>) {
        let (keys, over) = (std::mem::take(&mut self.carried), self.over.take());
        match over {
            Some(Over::Pack(id)) => self.send_to(keys, &id, window.modifiers().alt, window, cx),
            Some(Over::New) => self.name_pack(None, keys, window.modifiers().alt, window, cx),
            Some(Over::Place(at)) => {
                if let Some(open) = self.shelf(&self.open).cloned() {
                    let all = shelf::placed(&open.all, &keys, at);
                    if all != open.all {
                        self.change(vec![Shelf { all, ..open }], None, window, cx);
                    }
                }
            },
            _ => {},
        }
        cx.notify();
    }

    fn drag(&mut self, event: &DragMoveEvent<Carry>, cx: &mut Context<Self>) {
        let (at, grid) = (event.event.position, self.grid.get());
        let here = self.query.is_empty() && self.open != TRAY && self.carried.iter().all(|key| key.0 == self.open);
        let over = (here && grid.contains(&at) && self.shelf(&self.open).is_some_and(|it| it.mine)).then(|| {
            let (across, cell) = across(f32::from(grid.size.width));
            let from = at - grid.origin - self.scroll.offset();
            let column = ((f32::from(from.x) / cell) as usize).min(across - 1);
            Over::Place((f32::from(from.y).max(0.) / cell) as usize * across + column)
        });
        self.aim(over, |it| matches!(it, Over::Place(_)), cx);
    }

    /// Each place says when the pointer is over it, and takes back only what it said itself.
    fn aim(&mut self, over: Option<Over>, ours: impl Fn(&Over) -> bool, cx: &mut Context<Self>) {
        if self.over != over && (over.is_some() || self.over.as_ref().is_some_and(ours)) {
            self.over = over;
            cx.notify();
        }
    }

    fn pick_files(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions { files: true, directories: true, multiple: true, prompt: Some("Choose".into()) });
        let chosen = crate::saving::choosing(chosen, cx);
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await {
                this.update(cx, |this, cx| this.bring(paths, None, cx)).ok();
            }
        })
        .detach();
    }

    /// To this pack, or the open one if it is ours, or the tray.
    fn bring(&mut self, paths: Vec<PathBuf>, into: Option<Id>, cx: &mut Context<Self>) {
        let into = into.unwrap_or_else(|| self.open.clone());
        let into = if self.shelf(&into).is_some_and(|it| it.mine) { into } else { TRAY.to_vec() };
        self.receive(into, async move { Ok(bring::look(&paths)) }, cx);
    }

    fn follow(&mut self, cx: &mut Context<Self>) {
        let link = self.link.read(cx).text().trim().to_string();
        if !link.is_empty() && !std::mem::replace(&mut self.linking, true) {
            self.trouble = None;
            self.receive(TRAY.to_vec(), bring::link(link), cx);
        }
    }

    fn receive(&mut self, into: Id, found: impl Future<Output = Result<bring::Found, CoreError>> + Send + 'static, cx: &mut Context<Self>) {
        self.turn += 1;
        let (turn, this) = (self.turn, cx.entity());
        self.coming.push(Coming { turn, into, all: 0, done: 0, made: vec![] });
        let found = cx.background_spawn(found);
        // It goes on when the page is closed.
        cx.spawn(async move |_, cx| {
            let found = match found.await {
                Ok(found) => found,
                Err(error) => {
                    return this.update(cx, |this, cx| {
                        this.coming.retain(|it| it.turn != turn);
                        this.linking = false;
                        this.trouble = Some(match error {
                            CoreError::Refused { msg } => msg.into(),
                            _ => "The link couldn’t be opened. Check your connection.".into(),
                        });
                        cx.notify();
                    });
                },
            };
            let (mut bad, mut came) = (found.other, 0);
            this.update(cx, |this, cx| {
                if std::mem::take(&mut this.linking) {
                    this.link.update(cx, |field, cx| field.set_text(SharedString::default(), cx));
                }
                if !found.title.is_empty() {
                    this.title = found.title;
                }
                this.coming.iter_mut().filter(|it| it.turn == turn).for_each(|it| it.all = found.all.len());
                cx.notify();
            });
            let (mut left, mut had) = (found.all.into_iter().peekable(), 0);
            while left.peek().is_some() {
                let lanes: Vec<_> = left.by_ref().take(LANES).map(|it| cx.background_spawn(async move { it.keep() })).collect();
                for made in lanes {
                    let made = made.await;
                    let (well, old) = (made.is_ok(), this.update(cx, |this, cx| this.made(turn, made.ok(), cx)));
                    (bad, had, came) = (bad + !well as usize, had + old as usize, came + (well && !old) as usize);
                }
            }
            this.update(cx, |this, cx| this.brought(turn, [bad, had, came], cx));
        })
        .detach();
        cx.notify();
    }

    /// Returns whether one of our packs has it already.
    fn made(&mut self, turn: usize, made: Option<NamedSticker>, cx: &mut Context<Self>) -> bool {
        cx.notify();
        let Some(coming) = self.coming.iter_mut().find(|it| it.turn == turn) else { return false };
        coming.done += 1;
        let Some(made) = made else { return false };
        let id = made.sticker.id.clone();
        self.seen.insert(id.clone());
        let to_tray = coming.into == TRAY;
        let had = self.shelves.iter().any(|it| it.mine && it.has(&id) && (to_tray || it.is_tray() || it.id == coming.into)) || coming.made.iter().any(|it| it.sticker.id == id);
        if had {
            return true;
        }
        if to_tray {
            self.shelves.iter_mut().filter(|it| it.is_tray()).for_each(|it| it.all.push(made.clone()));
        } else {
            coming.made.push(made);
        }
        false
    }

    fn brought(&mut self, turn: usize, [bad, had, came]: [usize; 3], cx: &mut Context<Self>) {
        let Some(at) = self.coming.iter().position(|it| it.turn == turn) else { return };
        let coming = self.coming.remove(at);
        let into = coming.into;
        let (mut said, mut undo) = (vec![], false);
        if into == TRAY {
            if came > 0 {
                said.push(format!("{} came in", some(came)));
            }
        } else {
            let keys: Vec<_> = coming.made.iter().map(|it| (TRAY.to_vec(), it.sticker.id.clone())).collect();
            self.shelves.iter_mut().filter(|it| it.is_tray()).for_each(|it| it.all.extend(coming.made.iter().cloned()));
            let new = shelf::moved(&self.shelves, &keys, &into, false);
            let name = self.shelf(&into).map_or_else(Default::default, |it| it.name.clone());
            let stay = new.iter().find(|it| it.is_tray()).map_or(keys.len(), |tray| keys.iter().filter(|key| tray.has(&key.1)).count());
            if keys.len() > stay {
                // The tray never had them, as far as anyone saw.
                self.before.push(new.iter().filter(|it| !it.is_tray()).filter_map(|it| self.shelf(&it.id)).cloned().collect());
                self.take(new, cx);
                said.push(format!("Added {} to {name}", keys.len() - stay));
                undo = true;
            }
            if stay > 0 {
                let why = if name.is_empty() { String::new() } else { format!("{name} is full, so ") };
                said.push(format!("{why}{stay} went to Just added"));
            }
        }
        if had > 0 {
            said.push(format!("{had} you have already"));
        }
        if bad > 0 {
            said.push(format!("{bad} can’t be {}", if bad == 1 { "a sticker" } else { "stickers" }));
        }
        let said = if said.is_empty() { "There were no pictures or videos".into() } else { said.join(". ") };
        self.tell(said, undo, cx);
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Frame, cx: &mut Context<Self>) {
        let writes = [&self.search, &self.link].iter().any(|it| it.focus_handle(cx).is_focused(window));
        let held = event.keystroke.modifiers;
        match &*event.keystroke.key {
            "escape" if cx.has_active_drag() => {
                self.over = None;
                cx.stop_active_drag(window);
            },
            "escape" if !self.chosen.is_empty() => self.chosen.clear(),
            "z" if !writes && held.secondary(cx) => self.undo(window, cx),
            "a" if !writes && held.secondary(cx) => self.chosen = self.listed().into_iter().map(|(id, it)| (id, it.sticker.id)).collect(),
            "backspace" | "delete" if !writes && !self.chosen.is_empty() => self.remove_chosen(window, cx),
            "f" if held.secondary(cx) => self.search.focus_handle(cx).focus(window, cx),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }
}

/// How many fit beside each other, and how wide each is.
fn across(wide: f32) -> (usize, f32) {
    let across = ((wide / LEAST) as usize).clamp(1, MOST);
    (across, wide / across as f32)
}

impl StickerPage {
    fn tool(&self, label: SharedString, path: &'static str, danger: bool, theme: Theme, window: &mut Frame, cx: &mut App) -> Stateful<Div> {
        let ring = focus(&label, window, cx);
        let (color, over, accent) = (if danger { theme.danger } else { theme.text }, theme.card_high, theme.accent);
        div()
            .id(label.clone())
            .role(Role::Button)
            .aria_label(label.clone())
            .track_focus(&ring)
            .relative()
            .h(px(34.))
            .px(px(11.))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(7.))
            .cursor_pointer()
            .hover(|style| style)
            .text_color(color)
            .font_weight(FontWeight::MEDIUM)
            .child(surface(13., move |hovered, window| (if hovered { over } else { clear(over) }, mix(clear(accent), accent, focused(&ring, window)))))
            .child(svg().path(path).size(px(18.)).flex_none().text_color(color))
    }

    /// The picture that stands for a pack.
    fn cover(&self, shelf: &Shelf, theme: Theme) -> AnyElement {
        if shelf.is_tray() {
            let fill = theme.accent_fill;
            let tile = div().relative().flex_none().size(px(COVER)).flex().items_center().justify_center();
            return tile.child(surface(12., move |_, _| (fill, clear(fill)))).child(svg().path(icon::actions::outlined::DOWNLOAD).relative().size(px(20.)).text_color(gpui::rgb(0xFFFFFF))).into_any_element();
        }
        let image = shelf.all.first().and_then(|it| self.pictures.get(&it.sticker.id)).and_then(|it| it.image.clone());
        let tile = div().flex_none().size(px(COVER)).flex().items_center().justify_center();
        match image {
            Some(image) => tile.child(gpui::img(image).size(px(COVER)).object_fit(gpui::ObjectFit::Contain)).into_any_element(),
            None => tile.child(svg().path(icon::chat::outlined::STICKER).size(px(20.)).text_color(theme.muted)).into_any_element(),
        }
    }

    fn pack_row(&self, shelf: &Shelf, slim: bool, theme: Theme, window: &mut Frame, cx: &mut Context<Self>) -> Stateful<Div> {
        let (id, key) = (shelf.id.clone(), hex::encode(&shelf.id));
        let ring = focus(&key, window, cx);
        let on = self.open == id && self.search.read(cx).text().is_empty();
        let takes = shelf.mine && !shelf.is_tray();
        let aimed = self.over == Some(Over::Pack(id.clone()));
        let aimed = glide(&format!("{key} aimed"), aimed as u8 as f32, Motion::snappy, 0.2, window, cx);
        let (over, accent, edge) = (theme.card_high, theme.accent, ring.clone());
        let count: SharedString = match self.coming.iter().find(|it| it.into == id) {
            Some(it) if it.all > 0 => format!("{} of {}", it.done, it.all).into(),
            Some(_) => "Looking".into(),
            None => shelf.all.len().to_string().into(),
        };
        let name = if shelf.is_tray() && shelf.all.is_empty() { "Bring stickers in".into() } else { SharedString::from(shelf.name.clone()) };
        let words = (!slim).then(|| {
            let count = (!shelf.is_tray() || !shelf.all.is_empty() || self.coming.iter().any(|it| it.into == id)).then_some(count);
            div().relative().flex_1().min_w_0().flex().items_center().gap(px(8.))
                .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                .children(count.map(|it| div().flex_none().text_size(px(13.)).text_color(theme.muted).child(it)))
        });
        let (carry, files) = (id.clone(), id.clone());
        let drop_on = move |this: &mut Self, over: bool, id: &Id, cx: &mut Context<Self>| {
            this.aim(over.then(|| Over::Pack(id.clone())), |it| *it == Over::Pack(id.clone()), cx);
        };
        div()
            .id(SharedString::from(key))
            .role(Role::Tab)
            .aria_label(name)
            .aria_selected(on)
            .track_focus(&ring)
            .relative()
            .h(px(ROW))
            .px(px(if slim { 6. } else { 10. }))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(11.))
            .cursor_pointer()
            .hover(|style| style)
            .child(surface(16., move |hovered, window| {
                let fill = if on { over } else if hovered { over.alpha(over.a * 0.5) } else { clear(over) };
                (mix(fill, accent.alpha(0.16), aimed), mix(clear(accent), accent, aimed.max(focused(&edge, window))))
            }))
            .child(div().relative().child(self.cover(shelf, theme)))
            .children(words)
            .on_click(cx.listener(move |this, _, _, cx| this.go(id.clone(), cx)))
            .when(takes, |it| {
                it.on_drag_move(cx.listener(move |this, event: &DragMoveEvent<Carry>, _, cx| {
                    let over = event.bounds.contains(&event.event.position) && this.carried.iter().any(|key| key.0 != carry);
                    drop_on(this, over, &carry, cx);
                }))
                .on_drag_move(cx.listener(move |this, event: &DragMoveEvent<ExternalPaths>, _, cx| {
                    drop_on(this, event.bounds.contains(&event.event.position), &files, cx);
                }))
            })
    }

    fn sidebar(&self, wide: f32, slim: bool, theme: Theme, window: &mut Frame, cx: &mut Context<Self>) -> Div {
        let gone = |it: &&Shelf| it.is_tray() || it.is_new() || !it.all.is_empty();
        let mut rows = vec![];
        let (ours, others): (Vec<_>, Vec<_>) = self.shelves.iter().filter(gone).partition(|it| it.mine);
        let title = |text: &'static str| div().h(px(30.)).px(px(10.)).pt(px(8.)).text_size(px(12.5)).text_color(theme.muted).when(!slim, |it| it.child(text));
        for (i, shelf) in ours.iter().enumerate() {
            if i == 1 {
                rows.push(title("Your packs").into_any_element());
            }
            rows.push(self.pack_row(shelf, slim, theme, window, cx).into_any_element());
        }
        if !others.is_empty() {
            rows.push(title("From others").into_any_element());
        }
        for shelf in &others {
            rows.push(self.pack_row(shelf, slim, theme, window, cx).into_any_element());
        }
        let list = div()
            .id("sticker packs")
            .role(Role::TabList)
            .aria_label("Sticker packs")
            .absolute()
            .top(px(if slim { 52. } else { TOP }))
            .left_0()
            .right_0()
            .bottom(px(60.))
            .px(px(12.))
            .overflow_y_scroll()
            .track_scroll(&self.packs)
            .flex()
            .flex_col()
            .children(rows);
        let aimed = glide("new pack aimed", (self.over == Some(Over::New)) as u8 as f32, Motion::snappy, 0.2, window, cx);
        let accent = theme.accent;
        let new = self.tool("New pack".into(), icon::morph::outlined::PLUS, false, theme, window, cx).h(px(40.)).w_full().when(slim, |it| it.justify_center());
        let new = new
            .child(surface(13., move |_, _| (accent.alpha(0.16 * aimed), accent.alpha(aimed))).absolute().inset_0())
            .children((!slim).then(|| div().relative().child("New pack")))
            .on_click(cx.listener(|this, _, window, cx| this.name_pack(None, vec![], false, window, cx)))
            .on_drag_move(cx.listener(|this, event: &DragMoveEvent<Carry>, _, cx| {
                this.aim(event.bounds.contains(&event.event.position).then_some(Over::New), |it| *it == Over::New, cx);
            }));
        let new = div().absolute().bottom(px(10.)).left(px(12.)).right(px(12.)).child(new);
        let left = if cfg!(target_os = "macos") && !window.is_fullscreen() { 84. } else { 22. };
        let head = (!slim).then(|| div().absolute().top(px(11.)).left(px(left)).h(px(30.)).flex().items_center().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child("Stickers"));
        let search = (!slim).then(|| div().absolute().top(px(54.)).left(px(12.)).right(px(12.)).child(field(&self.search, theme, window, cx)));
        div().relative().w(px(wide)).h_full().child(list).children(search).children(head).child(new)
    }

    fn done(&self, theme: Theme, window: &mut Frame, cx: &mut Context<Self>) -> Stateful<Div> {
        let (ring, accent) = (focus("Close stickers", window, cx), theme.accent);
        div()
            .id("Done")
            .role(Role::Button)
            .aria_label("Done")
            .track_focus(&ring)
            .absolute()
            .top(px(11.))
            .right(px(8.))
            .h(px(30.))
            .px(px(9.))
            .flex()
            .items_center()
            .cursor_pointer()
            .font_weight(FontWeight::MEDIUM)
            .text_color(accent)
            .child(surface(11., move |_, window| (clear(accent), mix(clear(accent), accent, focused(&ring, window)))))
            .child(div().relative().child("Done"))
            .on_click(cx.listener(|this, _, window, cx| this.close(window, cx)))
    }

    /// The name of the pack, what can be done with it, and a line about it.
    fn head(&self, listed: usize, theme: Theme, window: &mut Frame, cx: &mut Context<Self>) -> Div {
        let (query, open) = (&self.query, self.shelf(&self.open));
        let (title, note): (SharedString, SharedString) = match open {
            _ if !query.is_empty() => ("Found".into(), some(listed).into()),
            Some(it) if it.is_tray() && it.all.is_empty() => ("Bring stickers in".into(), "From files, other apps and links.".into()),
            Some(it) if it.is_tray() => (it.name.clone().into(), "Only on this computer. Drag what you want into a pack.".into()),
            Some(it) if it.is_new() => (it.name.clone().into(), "It is published with its first sticker.".into()),
            Some(it) if it.mine => (it.name.clone().into(), format!("{} of {PACK_MAX_STICKERS}. Anyone you send one to can keep the pack.", it.all.len()).into()),
            Some(it) => (it.name.clone().into(), format!("{}, made by someone else. You can copy them.", some(it.all.len())).into()),
            None => Default::default(),
        };
        let note = if self.saving.is_some() { "Saving".into() } else { note };
        let mut tools = vec![];
        if let Some(open) = open.filter(|_| query.is_empty()) {
            if open.is_tray() {
                if !open.all.is_empty() {
                    let delete = self.tool("Delete the rest".into(), icon::actions::outlined::TRASH, true, theme, window, cx);
                    tools.push(delete.child(div().relative().child("Delete the rest")).on_click(cx.listener(Self::empty_tray)).into_any_element());
                }
            } else {
                if open.mine {
                    let ring = focus("Add stickers", window, cx);
                    let (fill, over, text) = (theme.accent_fill, mix(theme.accent_fill, gpui::rgb(0xFFFFFF), 0.12), theme.text);
                    tools.push(
                        div()
                            .id("Add stickers")
                            .role(Role::Button)
                            .aria_label("Add stickers")
                            .track_focus(&ring)
                            .relative()
                            .h(px(34.))
                            .px(px(14.))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .hover(|style| style)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(gpui::rgb(0xFFFFFF))
                            .child(surface(13., move |hovered, window| (if hovered { over } else { fill }, mix(clear(text), text, focused(&ring, window)))))
                            .child(div().relative().child("Add stickers"))
                            .on_click(cx.listener(|this, _, _, cx| this.pick_files(cx)))
                            .into_any_element(),
                    );
                }
                let more = self.tool("More".into(), icon::actions::outlined::MORE, false, theme, window, cx).px(px(8.));
                tools.push(more.on_click(cx.listener(|this, event: &ClickEvent, window, cx| this.pack_menu(event.position(), window, cx))).into_any_element());
            }
        }
        div()
            .h(px(HEAD))
            .pt(px(44.))
            .flex()
            .gap(px(6.))
            .child(
                div().flex_1().min_w_0()
                    .child(div().truncate().text_size(px(22.)).line_height(px(28.)).font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(div().truncate().text_size(px(13.)).line_height(px(18.)).text_color(theme.muted).child(note)),
            )
            .children(tools)
    }

    /// Where files are dropped and links are pasted.
    fn card(&self, wide: f32, theme: Theme, window: &mut Frame, cx: &mut Context<Self>) -> Div {
        let (fill, edge, accent, dash) = (theme.card, theme.divider, theme.accent, theme.muted.alpha(0.45));
        let aimed = glide("card aimed", (self.over == Some(Over::Page)) as u8 as f32, Motion::snappy, 0.25, window, cx);
        let ring = focus("Choose files", window, cx);
        let dashed = canvas(|_, _, _| (), move |bounds, _, window, _| {
            let box_ = Squircle::new(bounds.inset(px(0.75)), px(18.));
            box_.fill(accent.alpha(0.08 * aimed), window);
            box_.dashes(px(1.5), px(6.), mix(dash, accent, aimed.max(focused(&ring, window))), window);
        });
        let coming = self.coming.iter().find(|it| it.into == TRAY);
        let (title, note): (SharedString, SharedString) = match coming {
            Some(it) if it.all > 0 => (format!("Making stickers, {} of {}", it.done, it.all).into(), "You can close this. It goes on.".into()),
            Some(_) => ("Looking inside".into(), "You can close this. It goes on.".into()),
            None => ("Drop pictures, GIFs, a folder or a pack file".into(), "PNG, WebP, GIF, video, .zip and .wastickers".into()),
        };
        let arrow = svg().path(icon::actions::outlined::DOWNLOAD).size(px(24.)).text_color(mix(theme.muted, accent, aimed));
        let area = div()
            .id("choose files")
            .role(Role::Button)
            .aria_label("Choose files")
            .track_focus(&focus("Choose files", window, cx))
            .relative()
            .h(px(112.))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .child(dashed.absolute().size_full())
            .child(div().relative().top(px(aimed * 3.)).child(arrow))
            .child(div().relative().mt(px(6.)).max_w_full().truncate().font_weight(FontWeight::MEDIUM).child(title))
            .child(div().relative().max_w_full().truncate().text_size(px(13.)).text_color(theme.muted).child(note))
            .on_click(cx.listener(|this, _, _, cx| this.pick_files(cx)));
        let (note, color) = match &self.trouble {
            Some(why) => (why.clone(), theme.danger),
            None if self.linking => ("Opening the link".into(), theme.muted),
            None => ("Signal packs and Discord stickers. The link is opened by this computer.".into(), theme.muted),
        };
        let label = div().flex_none().when(wide < 460., |it| it.hidden()).text_color(theme.muted).child("Or paste a link");
        div()
            .relative()
            .h(px(CARD - 22.))
            .p(px(12.))
            .child(surface(22., move |_, _| (fill, edge)))
            .child(area)
            .child(div().relative().mt(px(12.)).px(px(4.)).flex().items_center().gap(px(12.)).child(label).child(field(&self.link, theme, window, cx).flex_1().min_w_0()))
            .child(div().relative().mt(px(5.)).px(px(4.)).truncate().text_size(px(12.5)).line_height(px(17.)).text_color(color).child(note))
    }

    fn cell(&self, (pack, it): &(Id, NamedSticker), (x, y, cell): (f32, f32, f32), image: Option<AnyElement>, theme: Theme, window: &mut Frame, cx: &mut Context<Self>) -> Stateful<Div> {
        let key = (pack.clone(), it.sticker.id.clone());
        let name = format!("{} {}", hex::encode(&key.0[..4]), hex::encode(&key.1));
        let (chosen, carried) = (self.chosen.contains(&key), self.carried.contains(&key));
        let x = glide(&format!("{name} x"), x, Motion::smooth, 0.3, window, cx);
        let y = glide(&format!("{name} y"), y, Motion::smooth, 0.3, window, cx);
        let on = glide(&format!("{name} on"), chosen as u8 as f32, Motion::bouncy, 0.25, window, cx);
        let ring = focus(&name, window, cx);
        let (high, accent, edge) = (theme.card_high, theme.accent, ring.clone());
        let (fill, line, page) = (theme.accent_fill, theme.switch_off, theme.card);
        let badge = canvas(|_, _, _| (), move |bounds, _, window, _| {
            let t = on.clamp(0., 1.);
            let disc = Squircle::new(bounds.inset(px(1.)), bounds.size.width / 2.);
            disc.fill(mix(page.alpha(0.7), fill, t), window);
            disc.stroke(px(1.5), mix(line, fill, t), window);
            if on > 0.05 {
                let at = |x: f32, y: f32| (x * on, y * on);
                let middle = bounds.center() - point(px(4.5 * on), px(3.5 * on));
                bubble::line(&[at(0., 3.5), at(3., 6.5), at(9., 0.5)], 1.8, middle, gpui::rgb(0xFFFFFF).alpha(t), window);
            }
        });
        let (pick, about, lift, this) = (key.clone(), key.clone(), key.clone(), cx.weak_entity());
        let badge = div()
            .id("choose")
            .role(Role::CheckBox)
            .aria_label("Choose")
            .aria_toggled(chosen.into())
            .absolute()
            .top(px(4.))
            .right(px(4.))
            .size(px(26.))
            .p(px(2.))
            .cursor_pointer()
            .child(badge.size_full())
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.choose(pick.clone(), window.modifiers().shift, cx);
            }));
        let mine = self.shelf(pack).is_some_and(|it| it.mine);
        let said = if it.name.is_empty() { it.emoji.clone() } else { it.name.clone() };
        let label = (!said.is_empty()).then(|| div().absolute().bottom(px(3.)).left(px(8.)).right(px(8.)).truncate().text_center().text_size(px(11.5)).line_height(px(15.)).text_color(theme.muted).child(said.clone()));
        div()
            .id(SharedString::from(name))
            .role(Role::Button)
            .aria_label(if said.is_empty() { "Sticker".into() } else { SharedString::from(said) })
            .aria_selected(chosen)
            .track_focus(&ring)
            .absolute()
            .left(px(x))
            .top(px(y))
            .size(px(cell))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|style| style)
            .opacity(if carried { 0.3 } else { 1. })
            .child(div().absolute().inset(px(3.)).child(surface(20., move |hovered, window| {
                let fill = mix(if hovered { high } else { clear(high) }, accent.alpha(0.14), on.clamp(0., 1.));
                (fill, mix(clear(accent), accent, focused(&edge, window)))
            })))
            .children(image)
            .children(label)
            .child(badge)
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| {
                this.focus.focus(window, cx);
                window.prevent_default();
            }))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                let held = event.modifiers();
                if held.shift || held.secondary(cx) || !this.chosen.is_empty() || !mine {
                    this.choose(about.clone(), held.shift, cx);
                } else if event.click_count() < 2 {
                    this.about(about.clone(), window, cx);
                }
            }))
            .on_drag(Carry, move |_, from, _, cx| {
                let carried = this.update(cx, |this, cx| this.lift(lift.clone(), from, cx)).ok();
                cx.new(|_| carried.unwrap_or(Carried { images: vec![], count: 0, from }))
            })
    }

    fn picture(&self, it: &NamedSticker, side: f32, theme: Theme) -> AnyElement {
        let media = media(it.sticker.clone());
        let (wide, tall) = fit(media.size, side);
        let picture = self.pictures.get(&it.sticker.id);
        let there = picture.filter(|it| it.image.is_some()).map_or(0., |it| it.shown.get().clamp(0., 1.));
        let image = picture.and_then(|it| it.image.clone()).map(|image| div().opacity(there).child(gpui::img(image).w(px(wide)).h(px(tall))));
        let soft = theme.card_high;
        let waits = (there < 1.).then(|| div().absolute().inset_0().opacity(1. - there).child(surface(20., move |_, _| (soft, clear(soft)))));
        div().relative().mb(px(if it.name.is_empty() && it.emoji.is_empty() { 0. } else { 12. })).size(px(side)).flex().items_center().justify_center().children(waits).children(image).into_any_element()
    }

    /// What can be done with the chosen ones, or what was just done.
    fn bar(&self, theme: Theme, window: &mut Frame, cx: &mut Context<Self>) -> Option<Div> {
        let (card, edge) = (theme.card, theme.divider);
        let count = self.chosen.len();
        let bar = div().relative().max_w_full().h(px(48.)).px(px(8.)).flex().items_center().gap(px(2.)).occlude().child(surface(18., move |_, _| (card, edge)));
        let words = |text: SharedString| div().relative().min_w_0().truncate().px(px(8.)).child(text);
        if count > 0 {
            let ours = self.chosen.iter().any(|key| self.shelf(&key.0).is_some_and(|it| it.mine));
            let packs = self.chosen.iter().any(|key| key.0 != TRAY);
            let act = |label: &'static str, path, danger, window: &mut Frame, cx: &mut Context<Self>| self.tool(label.into(), path, danger, theme, window, cx).child(div().relative().child(label));
            let go = ours.then(|| act("Move to", icon::chat::outlined::FORWARD, false, window, cx).on_click(cx.listener(|this, event: &ClickEvent, window, cx| this.choose_pack(false, event.position(), window, cx))));
            let copy = packs.then(|| act("Copy to", icon::actions::outlined::COPY, false, window, cx).on_click(cx.listener(|this, event: &ClickEvent, window, cx| this.choose_pack(true, event.position(), window, cx))));
            let gone = ours.then(|| act("Remove", icon::actions::outlined::TRASH, true, window, cx).on_click(cx.listener(|this, _, window, cx| this.remove_chosen(window, cx))));
            return Some(bar.child(words(format!("{count} chosen").into())).children(go).children(copy).children(gone));
        }
        let told = self.told.as_ref()?;
        let undo = (told.undo && !self.before.is_empty()).then(|| {
            self.tool("Undo".into(), icon::chat::outlined::REPLY, false, theme, window, cx).child(div().relative().child("Undo")).on_click(cx.listener(|this, _, window, cx| this.undo(window, cx)))
        });
        Some(bar.child(words(told.text.clone())).children(undo))
    }

    fn pane(&mut self, wide: f32, high: f32, slim: bool, theme: Theme, window: &mut Frame, cx: &mut Context<Self>) -> (Div, bool) {
        let column = WIDEST.min(wide - if slim { 24. } else { 56. });
        let (listed, scale, dt) = (self.listed(), window.scale_factor(), frame_time(self.drawn, cx));
        let (across, cell) = across(column);
        let side = (cell - 34.).min(104.);
        let tray = self.open == TRAY && self.query.is_empty();
        let top = if tray { CARD } else { 0. };
        let into = self.coming.iter().find(|it| it.into == self.open && it.into != TRAY && self.query.is_empty());
        // Those that are on their way have a place already.
        let coming: Vec<_> = into.map(|it| (0..it.all.saturating_sub(it.done - it.made.len()).min(PACK_MAX_STICKERS)).map(|i| it.made.get(i).cloned()).collect()).unwrap_or_default();
        let from = -f32::from(self.scroll.offset().y);
        let seen = |y: f32| y + cell > from - cell && y < from + high + cell;
        let place = |i: usize| ((i % across) as f32 * cell, top + (i / across) as f32 * cell);
        let (mut cells, mut moving, this) = (vec![], false, cx.weak_entity());
        let mut show = |this_: &mut Self, it: &NamedSticker, side: f32, cx: &mut Context<Self>| {
            let media = media(it.sticker.clone());
            let (wide, tall) = fit(media.size, side);
            let pixels = ((wide * scale).round() as u32, (tall * scale).round() as u32);
            moving |= this_.pictures.show(&vec![], &media, (pixels, [0.; 4]), dt, this.clone(), cx);
        };
        let mut drawn = HashSet::new();
        for (i, it) in listed.iter().enumerate() {
            let (x, y) = place(i);
            if !seen(y) {
                continue;
            }
            // One can be in several packs.
            if drawn.insert(it.1.sticker.id.clone()) {
                show(self, &it.1, side, cx);
            }
            let image = self.picture(&it.1, side, theme);
            cells.push(self.cell(it, (x, y, cell), Some(image), theme, window, cx).into_any_element());
        }
        for (i, it) in coming.iter().enumerate() {
            let (x, y) = place(listed.len() + i);
            if !seen(y) {
                continue;
            }
            let soft = theme.card_high;
            let inside = match it {
                Some(it) => {
                    show(self, it, side, cx);
                    self.picture(it, side, theme)
                },
                None => div().relative().size(px(side)).child(surface(20., move |_, _| (soft, clear(soft)))).into_any_element(),
            };
            cells.push(div().absolute().left(px(x)).top(px(y)).size(px(cell)).flex().items_center().justify_center().child(inside).into_any_element());
        }
        let covers: Vec<_> = self.shelves.iter().filter(|it| !it.is_tray()).filter_map(|it| it.all.first()).filter(|it| !drawn.contains(&it.sticker.id)).cloned().collect();
        for it in covers {
            show(self, &it, COVER, cx);
        }
        let count = listed.len() + coming.len();
        let nothing = (self.loaded && count == 0 && !tray).then(|| {
            let (title, note) = match self.query.is_empty() {
                false => ("Nothing found", "Stickers are found by the name and emoji you give them."),
                true => ("Nothing in it yet", "Drop files here, or drag stickers over from your other packs."),
            };
            div().absolute().top(px(70.)).w_full().text_center()
                .child(div().font_weight(FontWeight::MEDIUM).child(title))
                .child(div().mt(px(2.)).text_size(px(13.)).text_color(theme.muted).child(note))
        });
        let card = tray.then(|| self.card(column, theme, window, cx));
        let tall = top + count.div_ceil(across) as f32 * cell + 80.;
        let grid = self.grid.clone();
        let body = div()
            .id("sticker shelf")
            .role(Role::Group)
            .aria_label("Stickers")
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(div().relative().flex_none().w(px(column)).h(px(tall)).children(nothing).children(card).children(cells));
        let frame = div().absolute().top_0().bottom_0().left(px((wide - column) / 2.)).w(px(column));
        let frame = frame.child(canvas(move |bounds, _, _| grid.set(bounds), |_, _, _, _| ()).absolute().size_full());
        let bar = self.bar(theme, window, cx);
        let up = glide("sticker bar up", bar.is_some() as u8 as f32, Motion::bouncy, 0.35, window, cx);
        let pane = div()
            .relative()
            .size_full()
            .child(div().mx_auto().w(px(column)).child(self.head(listed.len(), theme, window, cx)))
            .child(
                div().absolute().top(px(HEAD)).left_0().right_0().bottom_0()
                    .child(frame)
                    .child(body)
                    .child(div().absolute().top_0().bottom_0().right(px(4.)).child(scrollbar("sticker shelf bar", &self.scroll, window, cx))),
            )
            .children(bar.map(|bar| div().absolute().bottom(px(16. - (1. - up) * 24.)).left(px(12.)).right(px(12.)).opacity(up.clamp(0., 1.)).flex().justify_center().child(bar)));
        (pane, moving)
    }

    /// Carrying to the upper or lower end scrolls.
    fn scroll_along(&mut self, dt: f32, window: &Frame) -> bool {
        let (Some(Over::Place(_)), view) = (&self.over, self.grid.get()) else { return false };
        let at = window.mouse_position().y;
        let pull = f32::from((view.top() + px(50.) - at).max(px(0.)) - (at - view.bottom() + px(50.)).max(px(0.)));
        let offset = self.scroll.offset();
        let y = (offset.y + px(pull * 12. * dt.max(1. / 120.))).clamp(-self.scroll.max_offset().y, px(0.));
        self.scroll.set_offset(point(offset.x, y));
        y != offset.y
    }
}

/// As large as it can be in a square with this side.
fn fit((wide, tall): (f32, f32), side: f32) -> (f32, f32) {
    let scale = side / wide.max(tall).max(1.);
    ((wide * scale).max(1.), (tall * scale).max(1.))
}

impl Render for Carried {
    fn render(&mut self, window: &mut Frame, _: &mut Context<Self>) -> impl IntoElement {
        let (theme, side) = (Theme::of(window), 72.);
        let images = self.images.iter().enumerate().rev().map(|(i, image)| {
            let away = i as f32 * 9.;
            let size = image.size(0);
            let (wide, tall) = fit((size.width.0 as f32, size.height.0 as f32), side);
            div().absolute().left(px(away + (side - wide) / 2.)).top(px(away * 0.6 + (side - tall) / 2.)).opacity(1. - i as f32 * 0.25).child(gpui::img(image.clone()).w(px(wide)).h(px(tall)))
        });
        let (fill, count) = (theme.accent_fill, self.count);
        let badge = (count > 1).then(|| {
            div().absolute().top(px(-6.)).left(px(side - 10.)).min_w(px(24.)).h(px(24.)).px(px(7.)).flex().items_center().justify_center()
                .text_size(half(12.5)).font_weight(FontWeight::SEMIBOLD).text_color(gpui::rgb(0xFFFFFF))
                .child(surface(12., move |_, _| (fill, clear(fill)))).child(div().relative().child(count.to_string()))
        });
        let at = self.from - point(px(side / 2.), px(side / 2.));
        div().pl(at.x.max(px(0.))).pt(at.y.max(px(0.))).child(div().relative().size(px(side)).children(images).children(badge))
    }
}

impl Render for StickerPage {
    fn render(&mut self, window: &mut Frame, cx: &mut Context<Self>) -> impl IntoElement {
        let (theme, dt) = (Theme::of(window), frame_time(self.drawn, cx));
        if !cx.has_active_drag() {
            self.carried.clear();
            self.over = None;
        }
        let size = window.viewport_size();
        let (wide, high) = (f32::from(size.width), f32::from(size.height));
        let slim = wide < NARROW;
        if slim && !self.query.is_empty() {
            self.search.update(cx, |field, cx| field.set_text(SharedString::default(), cx));
        }
        let side = if slim { STRIP } else { SIDE };
        let mut moving = self.shown.step(!self.closing as u8 as f32, dt) | self.scroll_along(dt, window);
        self.pictures.begin();
        let (pane, more) = self.pane(wide - side, high - HEAD, slim, theme, window, cx);
        self.pictures.end(window);
        moving |= more;
        self.drawn = moving.then(|| cx.background_executor().now());
        if moving {
            window.request_animation_frame();
        }
        let shown = self.shown.get().clamp(0., 1.);
        let list = self.sidebar(side - 1., slim, theme, window, cx).children((!slim).then(|| self.done(theme, window, cx)));
        let list = div().w(px(side)).h_full().flex_none().bg(theme.card).border_r_1().border_color(theme.divider).child(list);
        let pane = div().relative().flex_1().min_w_0().h_full().bg(theme.grouped_page).child(pane).children(slim.then(|| self.done(theme, window, cx)));
        div()
            .id("sticker page")
            .role(Role::Dialog)
            .aria_label("Stickers")
            .track_focus(&self.focus)
            .relative()
            .top(px((1. - shown) * 16.))
            .size_full()
            .opacity(shown)
            .flex()
            .text_size(px(14.))
            .line_height(px(20.))
            .text_color(theme.text)
            .when(!self.closing, |it| it.occlude())
            .on_key_down(cx.listener(Self::key))
            .on_any_mouse_down(stay)
            .on_action(cx.listener(|this, _: &FocusNext, window, cx| next_within(&this.focus, false, window, cx)))
            .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| next_within(&this.focus, true, window, cx)))
            .on_drag_move(cx.listener(|this, event: &DragMoveEvent<Carry>, _, cx| this.drag(event, cx)))
            .on_drag_move(cx.listener(|this, event: &DragMoveEvent<ExternalPaths>, _, cx| {
                let inside = event.bounds.contains(&event.event.position);
                if !matches!(this.over, Some(Over::Pack(_))) {
                    this.aim(inside.then_some(Over::Page), |it| *it == Over::Page, cx);
                }
            }))
            .on_drop(cx.listener(|this, _: &Carry, window, cx| this.put_down(window, cx)))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                let into = if let Some(Over::Pack(id)) = this.over.take() { Some(id) } else { None };
                this.bring(paths.paths().to_vec(), into, cx);
            }))
            .child(list)
            .child(pane)
    }
}
