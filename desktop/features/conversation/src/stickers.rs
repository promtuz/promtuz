//! Sending a sticker, and the pack of one.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use gpui::App;
use gpui::Bounds;
use gpui::DismissEvent;
use gpui::Entity;
use gpui::Focusable;
use gpui::FontWeight;
use gpui::KeyDownEvent;
use gpui::ScrollHandle;
use gpui::canvas;
use gpui::size;
use gpui::svg;
use pz::api::stickers::StickerPackRecord;
use pz::api::stickers::install_sticker_pack;
use pz::api::stickers::recent_stickers;
use pz::api::stickers::remove_sticker_pack;
use pz::api::stickers::sticker_pack_preview;
use pz::api::stickers::sticker_packs;
use pz::data::app_prefs;
use ui::EmojiPicker;
use ui::button;
use ui::clear;
use ui::frame_time;
use ui::glide;
use ui::icon;
use ui::scrollbar;
use ui::segments;

use super::*;
use crate::attach::Flight;
use crate::media::Media;
use crate::media::Sort;
use crate::media::State;
use crate::pictures::Shows;

/// The room of the emoji beside them.
const WIDE: f32 = 348.;
const TALL: f32 = 287.;
const ACROSS: usize = 4;
const CELL: f32 = WIDE / ACROSS as f32;
const SIDE: f32 = CELL - 14.;
const TITLE: f32 = 32.;
const TABS: f32 = 32.;
/// Which of the two was open last.
const LAST: &str = "sticker_tab";

/// The one that was picked, and where it is in the window.
struct Picked(StickerRecord, Bounds<Pixels>);

struct Pack {
    title: SharedString,
    all:   Vec<Media>,
    /// Where it begins.
    top:   f32,
}

/// Packs of stickers, one below the other.
struct Grid {
    packs:    Vec<Pack>,
    loaded:   bool,
    pictures: Pictures,
    /// The one under the pointer or the arrow keys: its pack and its place there.
    at:       (usize, usize),
    scroll:   ScrollHandle,
    place:    Rc<Cell<Bounds<Pixels>>>,
    focus:    FocusHandle,
    drawn:    Option<Instant>,
}

impl EventEmitter<Picked> for Grid {}

impl Shows for Grid {
    fn pictures(&mut self) -> &mut Pictures {
        &mut self.pictures
    }
}

fn media(sticker: StickerRecord) -> Media {
    Media {
        item: sticker.id.clone(),
        file: None,
        sort: Sort::Sticker,
        name: SharedString::default(),
        mime: String::new(),
        bytes: 0,
        size: (sticker.width.clamp(1, 20_000) as f32, sticker.height.clamp(1, 20_000) as f32),
        secs: 0,
        thumb: None,
        sticker: Some(sticker),
        state: State::Here,
        local: None,
    }
}

impl Grid {
    fn new(cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| this.pictures.clear(cx)).detach();
        Self {
            packs: vec![],
            loaded: false,
            pictures: Pictures::default(),
            at: (0, 0),
            scroll: ScrollHandle::new(),
            place: Rc::default(),
            focus: cx.focus_handle(),
            drawn: None,
        }
    }

    fn fill(&mut self, packs: Vec<(SharedString, Vec<StickerRecord>)>, cx: &mut Context<Self>) {
        let mut top = 0.;
        let packs = packs.into_iter().filter(|(_, all)| !all.is_empty()).map(|(title, all)| {
            let pack = Pack { title, all: all.into_iter().map(media).collect(), top };
            top = pack.end();
            pack
        });
        (self.packs, self.loaded) = (packs.collect(), true);
        cx.notify();
    }

    fn pick(&mut self, at: (usize, usize), cx: &mut Context<Self>) {
        let Some(pack) = self.packs.get(at.0) else { return };
        if let Some(sticker) = pack.all.get(at.1).and_then(|it| it.sticker.clone()) {
            let cell = pack.cell(at.1);
            cx.emit(Picked(sticker, cell + self.place.get().origin + point(px(0.), self.scroll.offset().y)));
        }
    }

    fn point_at(&mut self, at: (usize, usize), cx: &mut Context<Self>) {
        if at != self.at {
            self.at = at;
            cx.notify();
        }
    }

    fn key(&mut self, event: &KeyDownEvent, _: &mut Frame, cx: &mut Context<Self>) {
        let (pack, at) = self.at;
        let Some(count) = self.packs.get(pack).map(|it| it.all.len()) else { return };
        let to = match &*event.keystroke.key {
            "enter" | "space" => return self.pick(self.at, cx),
            "left" if at > 0 => (pack, at - 1),
            "left" if pack > 0 => (pack - 1, self.packs[pack - 1].all.len() - 1),
            "right" if at + 1 < count => (pack, at + 1),
            "right" => (pack + 1, 0),
            "up" if at >= ACROSS => (pack, at - ACROSS),
            "up" if pack > 0 => {
                let last = self.packs[pack - 1].all.len() - 1;
                (pack - 1, (last / ACROSS * ACROSS + at).min(last))
            },
            "down" if at / ACROSS < (count - 1) / ACROSS => (pack, (at + ACROSS).min(count - 1)),
            "down" if let Some(next) = self.packs.get(pack + 1) => (pack + 1, (at % ACROSS).min(next.all.len() - 1)),
            _ => return,
        };
        cx.stop_propagation();
        let Some(under) = self.packs.get(to.0) else { return };
        let (cell, view) = (under.cell(to.1), self.place.get().size.height);
        let offset = self.scroll.offset();
        let y = offset.y.min(view - cell.bottom()).max(-cell.top() + px(if to.1 < ACROSS { TITLE } else { 0. })).min(px(0.));
        self.scroll.set_offset(point(offset.x, y));
        self.point_at(to, cx);
    }

    fn tabs(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let at = -f32::from(self.scroll.offset().y);
        let end = at > 0. && at + 1. >= f32::from(self.scroll.max_offset().y);
        let now = if end { self.packs.len() - 1 } else { self.packs.iter().rposition(|it| it.top <= at + CELL / 2.).unwrap_or(0) };
        let tabs = self.packs.iter().enumerate().map(|(i, pack)| {
            let (on, high, top) = (i == now, theme.card_high, pack.top);
            let cover = pack.all.first().and_then(|it| self.pictures.get(&it.item)).and_then(|it| it.image.clone());
            let cover = match cover.filter(|_| pack.title != "Recent") {
                Some(image) => gpui::img(image).size(px(24.)).object_fit(gpui::ObjectFit::Contain).into_any_element(),
                None => svg().path(if pack.title == "Recent" { icon::chat::outlined::CLOCK } else { icon::chat::outlined::STICKER }).size(px(17.)).text_color(theme.text).into_any_element(),
            };
            div()
                .id(("pack", i))
                .role(Role::Tab)
                .aria_label(pack.title.clone())
                .aria_selected(on)
                .relative()
                .flex_none()
                .w(px(40.))
                .h(px(TABS))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|style| style)
                .child(surface(11., move |over, _| (if on || over { high } else { clear(high) }, clear(high))))
                .child(div().relative().opacity(if on { 1. } else { 0.6 }).child(cover))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.scroll.set_offset(point(px(0.), px(-top)));
                    this.point_at((i, 0), cx);
                    cx.notify();
                }))
        });
        div().id("packs").mt(px(6.)).h(px(TABS)).flex().overflow_x_scroll().children(tabs.collect::<Vec<_>>())
    }
}

impl Pack {
    fn end(&self) -> f32 {
        self.top + self.head() + self.all.len().div_ceil(ACROSS) as f32 * CELL
    }

    fn head(&self) -> f32 {
        if self.title.is_empty() { 0. } else { TITLE }
    }

    fn cell(&self, i: usize) -> Bounds<Pixels> {
        let y = self.top + self.head() + (i / ACROSS) as f32 * CELL;
        Bounds::new(point(px((i % ACROSS) as f32 * CELL), px(y)), size(px(CELL), px(CELL)))
    }
}

impl Focusable for Grid {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Grid {
    fn render(&mut self, window: &mut Frame, cx: &mut Context<Self>) -> impl IntoElement {
        let (theme, scale) = (Theme::of(window), window.scale_factor());
        let dt = frame_time(self.drawn, cx);
        let from = -f32::from(self.scroll.offset().y);
        let seen = |y: f32, tall: f32| y + tall > from - CELL && y < from + TALL + CELL;
        let (mut parts, mut moving, this) = (vec![], false, cx.weak_entity());
        self.pictures.begin();
        for (p, pack) in self.packs.iter().enumerate(){
            if !pack.title.is_empty() && seen(pack.top, TITLE) {
                let title = div().absolute().top(px(pack.top + 10.)).left(px(6.)).right(px(12.)).truncate().text_size(px(12.5)).text_color(theme.muted);
                parts.push(title.child(pack.title.clone()).into_any_element());
            }
            for (i, media) in pack.all.iter().enumerate() {
                let (cell, at) = (pack.cell(i), self.at == (p, i));
                let near = seen(cell.top().into(), CELL);
                // The first is in the tabs as well.
                if !near && i > 0 {
                    continue;
                }
                let (wide, tall) = media.size;
                let fit = SIDE / wide.max(tall);
                let (wide, tall) = ((wide * fit).max(1.), (tall * fit).max(1.));
                let pixels = ((wide * scale * 1.1).round() as u32, (tall * scale * 1.1).round() as u32);
                moving |= self.pictures.show(&vec![], media, (pixels, [0.; 4]), dt, this.clone(), cx);
                if !near {
                    continue;
                }
                let grown = glide(&format!("sticker {p} {i}"), at as u8 as f32, Motion::bouncy, 0.3, window, cx);
                let grown = 1. + 0.1 * grown;
                let picture = self.pictures.get(&media.item);
                let there = picture.filter(|it| it.image.is_some()).map_or(0., |it| it.shown.get().clamp(0., 1.));
                let image = picture.and_then(|it| it.image.clone()).map(|image| {
                    div().relative().opacity(there).child(gpui::img(image).w(px(wide * grown)).h(px(tall * grown)))
                });
                let (high, soft) = (theme.card_high, theme.card_high);
                let waits = (there < 1.).then(|| div().absolute().inset(px(9.)).opacity(1. - there).child(surface(20., move |_, _| (soft, clear(soft)))));
                parts.push(
                    div()
                        .id(SharedString::from(format!("{p} {i}")))
                        .role(Role::Button)
                        .aria_label("Sticker")
                        .aria_selected(at)
                        .absolute()
                        .left(cell.left())
                        .top(cell.top())
                        .size(px(CELL))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .child(surface(20., move |_, _| (if at { high } else { clear(high) }, clear(high))))
                        .children(waits)
                        .children(image)
                        .on_mouse_move(cx.listener(move |this, _, _, cx| this.point_at((p, i), cx)))
                        .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                            // It takes clicks until it has faded out.
                            if event.click_count() < 2 || window.modifiers().shift {
                                this.pick((p, i), cx);
                            }
                        }))
                        .into_any_element(),
                );
            }
        }
        self.pictures.end(window);
        self.drawn = moving.then(|| cx.background_executor().now());
        if moving {
            window.request_animation_frame();
        }
        let nothing = self.loaded && self.packs.is_empty();
        let nothing = nothing.then(|| div().absolute().top(px(TALL / 2. - 10.)).w_full().text_center().text_color(theme.muted).child("No stickers yet"));
        let tall = self.packs.last().map_or(0., Pack::end);
        let (place, bar) = (self.place.clone(), scrollbar("sticker bar", &self.scroll, window, cx));
        let all = div().id("stickers").size_full().overflow_y_scroll().track_scroll(&self.scroll).child(div().relative().w_full().h(px(tall)).children(parts));
        div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .relative()
            .size_full()
            .child(canvas(move |bounds, _, _| place.set(bounds), |_, _, _, _| ()).absolute().size_full())
            .child(all)
            .children(nothing)
            .child(div().absolute().top_0().bottom_0().right(px(-6.)).child(bar))
    }
}

/// Emoji and stickers, one beside the other.
pub struct Panel {
    emoji:    Entity<EmojiPicker>,
    grid:     Entity<Grid>,
    stickers: bool,
}

impl EventEmitter<DismissEvent> for Panel {}

impl Focusable for Panel {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        if self.stickers { self.grid.focus_handle(cx) } else { self.emoji.focus_handle(cx) }
    }
}

pub fn panel(emoji: Entity<EmojiPicker>, stickers: bool, window: &mut Frame, cx: &mut Context<Conversation>) -> Entity<Panel> {
    let grid = cx.new(Grid::new);
    let packs = cx.background_spawn(async {
        let packs = sticker_packs().into_iter().map(|it| (it.name.into(), it.stickers));
        std::iter::once(("Recent".into(), recent_stickers(2 * ACROSS as u32))).chain(packs).collect()
    });
    let filled = grid.downgrade();
    cx.spawn(async move |_, cx| {
        let packs = packs.await;
        filled.update(cx, |grid, cx| grid.fill(packs, cx)).ok();
    })
    .detach();
    let panel = cx.new(|cx| {
        cx.subscribe(&emoji, |_, _, _: &DismissEvent, cx| cx.emit(DismissEvent)).detach();
        Panel { emoji, grid: grid.clone(), stickers }
    });
    let shown = panel.downgrade();
    cx.subscribe_in(&grid, window, move |this, _, Picked(sticker, place), window, cx| {
        // It takes clicks until it has faded out.
        if this.left || this.closed.is_some() {
            return;
        }
        this.send_sticker(sticker.clone(), *place, window, cx);
        // Shift is for several.
        if !window.modifiers().shift {
            shown.update(cx, |_, cx| cx.emit(DismissEvent)).ok();
        }
    })
    .detach();
    panel
}

/// Whether the stickers were open last.
pub fn were_last() -> bool {
    app_prefs::get(LAST).is_some_and(|it| it == "1")
}

impl Render for Panel {
    fn render(&mut self, window: &mut Frame, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(window);
        let at = glide("panel", self.stickers as u8 as f32, Motion::smooth, 0.3, window, cx);
        // One leaves before the other comes.
        let (shown, aside) = ((at * 2. - 1.).abs().clamp(0., 1.), if at < 0.5 { -at * 40. } else { (1. - at) * 40. });
        let page = if at < 0.5 {
            self.emoji.clone().into_any_element()
        } else {
            let tabs = self.grid.update(cx, |grid, cx| (!grid.packs.is_empty()).then(|| grid.tabs(theme, cx).into_any_element()));
            div().w_full().child(div().h(px(TALL)).child(self.grid.clone())).children(tabs).into_any_element()
        };
        let this = cx.entity();
        let which = segments("Panel", &["Emoji", "Stickers"], self.stickers as usize, 92., window, cx, move |at, window, cx| {
            this.update(cx, |this, cx| {
                this.stickers = at == 1;
                this.focus_handle(cx).focus(window, cx);
                cx.background_spawn(async move { app_prefs::set(LAST, if at == 1 { "1" } else { "0" }) }).detach();
                cx.notify();
            });
        });
        div()
            .relative()
            .w(px(WIDE))
            .child(div().h(px(TALL + 6. + TABS)).child(div().relative().left(px(aside)).opacity(shown).child(page)))
            .child(div().mt(px(8.)).pb(px(2.)).flex().justify_center().child(which))
    }
}

impl Conversation {
    /// It flies out of the panel.
    fn send_sticker(&mut self, sticker: StickerRecord, place: Bounds<Pixels>, window: &mut Frame, cx: &mut Context<Self>) {
        let editing = self.composer.about.as_ref().is_some_and(|about| about.edit);
        let to = self.composer.about.take_if(|_| !editing);
        let view = window.viewport_size();
        let origin = point(view.width - px(self.size.0 - self.left()), view.height - px(self.size.1));
        let bounds = (place - origin).inset(px((CELL - SIDE) / 2.));
        self.turn += 1;
        self.flights.push(Flight { turn: self.turn, item: sticker.id.clone(), from: bounds });
        self.jobs.try_send(Job::Sticker(sticker, to, From { bounds, field: true, turn: self.turn })).ok();
        cx.notify();
    }

    pub(crate) fn view_pack(&mut self, sticker: StickerRecord, window: &mut Frame, cx: &mut Context<Self>) {
        let pack = cx.new(|cx| PackView::new(sticker, window, cx));
        let popup = cx.new(|cx| Popup::view(None, pack, window, cx));
        cx.emit(Event::Open(popup));
    }
}

/// The pack of a sticker in a chat, to add or to remove.
struct PackView {
    sticker: StickerRecord,
    grid:    Entity<Grid>,
    pack:    Option<(StickerPackRecord, bool)>,
    why:     Option<&'static str>,
    busy:    bool,
    focus:   FocusHandle,
}

impl EventEmitter<DismissEvent> for PackView {}

impl Focusable for PackView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl PackView {
    fn new(sticker: StickerRecord, window: &mut Frame, cx: &mut Context<Self>) -> Self {
        // This one is here while the others are on their way.
        let grid = cx.new(|cx| {
            let mut grid = Grid::new(cx);
            grid.fill(vec![(SharedString::default(), vec![sticker.clone()])], cx);
            grid.at.0 = usize::MAX;
            grid
        });
        let of = sticker.clone();
        cx.spawn_in(window, async move |this, cx| {
            let kept = cx.background_spawn({
                let pack = of.pack.clone();
                async move { sticker_packs().into_iter().find(|it| it.pack == pack) }
            });
            let kept = kept.await;
            let has = kept.is_some();
            if let Some(kept) = kept {
                this.update(cx, |this, cx| this.show(kept, true, cx)).ok();
            }
            let found = sticker_pack_preview(of).await;
            this.update(cx, |this, cx| match found {
                Ok(it) => this.show(StickerPackRecord { pack: it.pack, name: it.name, mine: it.mine, stickers: it.stickers }, it.installed, cx),
                Err(_) if !has => {
                    this.why = Some("Couldn’t load the others");
                    cx.notify();
                },
                Err(_) => {},
            })
            .ok();
        })
        .detach();
        Self { sticker, grid, pack: None, why: None, busy: false, focus: cx.focus_handle().tab_stop(true) }
    }

    fn show(&mut self, pack: StickerPackRecord, installed: bool, cx: &mut Context<Self>) {
        self.grid.update(cx, |grid, cx| grid.fill(vec![(SharedString::default(), pack.stickers.clone())], cx));
        self.pack = Some((pack, installed));
        cx.notify();
    }

    fn act(&mut self, _: &ClickEvent, window: &mut Frame, cx: &mut Context<Self>) {
        let Some((pack, installed)) = &self.pack else { return };
        if std::mem::replace(&mut self.busy, true) {
            return;
        }
        let (id, sticker, has) = (pack.pack.clone(), self.sticker.clone(), *installed);
        cx.spawn_in(window, async move |this, cx| {
            let done = cx.background_spawn(async move { if has { remove_sticker_pack(id) } else { install_sticker_pack(sticker).await } });
            let done = done.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match done {
                    Ok(()) => cx.emit(DismissEvent),
                    Err(_) => this.why = Some("That didn’t work. Try again."),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}

impl Render for PackView {
    fn render(&mut self, window: &mut Frame, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(window);
        let (name, note) = match &self.pack {
            Some((pack, _)) if pack.stickers.len() == 1 => (pack.name.clone(), "1 sticker".into()),
            Some((pack, _)) => (pack.name.clone(), format!("{} stickers", pack.stickers.len())),
            None => ("Stickers".into(), "Loading".into()),
        };
        let (note, color) = self.why.map_or((note, theme.muted), |why| (why.into(), theme.danger));
        let act = self.pack.as_ref().map(|(_, has)| {
            button(if *has { "Remove stickers" } else { "Add stickers" }, !has, &self.focus, theme)
                .opacity(if self.busy { 0.6 } else { 1. })
                .on_click(cx.listener(Self::act))
        });
        div()
            .relative()
            .w(px(WIDE))
            .p(px(8.))
            .child(div().px(px(6.)).truncate().text_size(px(17.)).line_height(px(24.)).font_weight(FontWeight::SEMIBOLD).child(name))
            .child(div().px(px(6.)).truncate().text_size(px(13.)).text_color(color).child(note))
            .child(div().mt(px(8.)).mx(px(-8.)).h(px(TALL)).child(self.grid.clone()))
            .child(div().mt(px(8.)).h(px(44.)).children(act))
    }
}
