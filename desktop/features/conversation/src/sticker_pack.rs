//! A pack of stickers: looking at one, making one and adding to it.

use std::time::Instant;

use common::proto::sticker::PACK_MAX_STICKERS;
use common::proto::sticker::PACK_NAME_MAX;
use gpui::App;
use gpui::DismissEvent;
use gpui::FontWeight;
use gpui::PathPromptOptions;
use gpui::ScrollHandle;
use gpui::svg;
use pz::api::stickers::StickerPackRecord;
use pz::api::stickers::add_to_sticker_pack;
use pz::api::stickers::create_sticker_pack;
use pz::api::stickers::install_sticker_pack;
use pz::api::stickers::remove_sticker_pack;
use pz::api::stickers::sticker_pack_preview;
use pz::api::stickers::sticker_packs;
use pz::platform::CoreError;
use ui::Choice;
use ui::FocusNext;
use ui::FocusPrevious;
use ui::button;
use ui::clear;
use ui::field;
use ui::focused;
use ui::glide;
use ui::icon;
use ui::mix;
use ui::scrollbar;

use super::*;
use crate::media::Media;
use crate::pictures::Shows;
use crate::stickers::ACROSS;
use crate::stickers::CELL;
use crate::stickers::Grid;
use crate::stickers::SIDE;
use crate::stickers::TALL;
use crate::stickers::WIDE;

impl Conversation {
    pub(crate) fn view_pack(&mut self, sticker: StickerRecord, window: &mut Frame, cx: &mut Context<Self>) {
        let pack = cx.new(|cx| PackView::new(sticker, window, cx));
        cx.subscribe_in(&pack, window, |_, _, ask, window, cx| match ask {
            PackAsk::Add(pack) => cx.emit(Event::MakePack(Some(pack.clone()))),
            PackAsk::Remove(pack) => {
                let pack = pack.clone();
                cx.defer_in(window, move |this, window, cx| this.ask_to_remove(pack, window, cx));
            },
        })
        .detach();
        let popup = cx.new(|cx| Popup::view(None, pack, window, cx));
        cx.emit(Event::Open(popup));
    }

    fn ask_to_remove(&mut self, pack: StickerPackRecord, window: &mut Frame, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let remove = Choice::new("Remove", move |window, cx| {
            if let Err(error) = remove_sticker_pack(pack.pack) {
                this.update(cx, |this, cx| this.complain("Couldn’t remove the pack", &error.into(), window, cx)).ok();
            }
        });
        let text = "You made this pack. It can only come back from a sticker of it in one of your chats, and without one you can’t add to it again.";
        let choices = vec![Choice::new("Cancel", |_, _| {}), remove.danger()];
        let popup = cx.new(|cx| Popup::dialog(format!("Remove {}?", pack.name), text, choices, window, cx));
        cx.emit(Event::Open(popup));
    }
}

/// How it went.
pub struct Made(pub Result<(), SharedString>);

struct Chosen {
    item:  Item,
    media: Media,
    come:  Motion,
    gone:  bool,
    /// It can't be made into a sticker.
    bad:   bool,
}

/// The dialog that makes a pack.
pub struct PackMaker {
    into:     Option<StickerPackRecord>,
    name:     Entity<TextField>,
    chosen:   Vec<Chosen>,
    pictures: Pictures,
    /// Files that are still being looked at.
    looking:  usize,
    /// How many are ready while it is published.
    done:     Option<usize>,
    error:    Option<SharedString>,
    scroll:   ScrollHandle,
    focus:    [FocusHandle; 2],
    drawn:    Option<Instant>,
}

impl EventEmitter<DismissEvent> for PackMaker {}
impl EventEmitter<Made> for PackMaker {}

impl gpui::Focusable for PackMaker {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self.into {
            None => self.name.focus_handle(cx),
            Some(_) => self.focus[!self.adds() as usize].clone(),
        }
    }
}

impl Shows for PackMaker {
    fn pictures(&mut self) -> &mut Pictures {
        &mut self.pictures
    }
}

impl PackMaker {
    /// Without a pack it makes a new one.
    pub fn new(into: Option<StickerPackRecord>, window: &mut Frame, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| this.pictures.clear(cx)).detach();
        let name = cx.new(|cx| TextField::new("Pack name", PACK_NAME_MAX, window, cx));
        cx.subscribe_in(&name, window, |this, _, event, window, cx| match event {
            FieldEvent::Submit if this.count() == 0 => this.choose(cx),
            FieldEvent::Submit => this.publish(window, cx),
            FieldEvent::Paste(_) => {},
            FieldEvent::Cancel => cx.emit(DismissEvent),
        })
        .detach();
        Self {
            into,
            name,
            chosen: vec![],
            pictures: Pictures::default(),
            looking: 0,
            done: None,
            error: None,
            scroll: ScrollHandle::new(),
            focus: [0; 2].map(|_| cx.focus_handle().tab_stop(true)),
            drawn: None,
        }
    }

    pub fn is_for(&self, pack: &Option<StickerPackRecord>) -> bool {
        let id = |pack: &Option<StickerPackRecord>| pack.as_ref().map(|it| it.pack.clone());
        id(&self.into) == id(pack)
    }

    fn adds(&self) -> bool {
        self.done.is_none() && self.room() > 0
    }

    fn count(&self) -> usize {
        self.chosen.iter().filter(|it| !it.gone).count()
    }

    fn room(&self) -> usize {
        PACK_MAX_STICKERS.saturating_sub(self.into.as_ref().map_or(0, |it| it.stickers.len()) + self.count())
    }

    fn choose(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("Choose".into()) });
        let chosen = crate::saving::choosing(chosen, cx);
        cx.spawn(async move |this, cx| {
            let chosen = chosen.await;
            this.update(cx, |this, cx| match chosen {
                Ok(Ok(Some(paths))) => this.take(&paths, cx),
                Ok(Err(_)) => {
                    this.error = Some("Your files couldn’t be opened".into());
                    cx.notify();
                },
                _ => {},
            })
            .ok();
        })
        .detach();
    }

    fn take(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        if self.done.is_some() {
            return;
        }
        let paths = paths.to_vec();
        self.looking += 1;
        self.error = None;
        cx.spawn(async move |this, cx| {
            let (mut bad, mut over) = (0, 0);
            for path in paths {
                let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let looked = cx.background_spawn(async move { Item::new(outbox::Source::Path(path), name) }).await;
                let went = this.update(cx, |this, cx| {
                    match looked {
                        Ok(item) if item.size.is_some() && this.room() > 0 => {
                            let media = Media::chosen(&item);
                            this.chosen.push(Chosen { item, media, come: Motion::bouncy(0., 0.3), gone: false, bad: false });
                        },
                        Ok(item) if item.size.is_some() => over += 1,
                        _ => bad += 1,
                    }
                    cx.notify();
                });
                if went.is_err() {
                    return;
                }
            }
            this.update(cx, |this, cx| {
                this.looking -= 1;
                match (bad, over) {
                    (0, 0) => {},
                    (0, _) => this.error = Some(format!("A pack holds up to {PACK_MAX_STICKERS} stickers").into()),
                    (1, _) => this.error = Some("1 file couldn’t be read as a picture or video".into()),
                    (n, _) => this.error = Some(format!("{n} files couldn’t be read as pictures or videos").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn publish(&mut self, window: &mut Frame, cx: &mut Context<Self>) {
        if self.done.is_some() || self.looking > 0 || self.count() == 0 {
            return;
        }
        let name = self.name.read(cx).text().trim().to_string();
        if self.into.is_none() && name.is_empty() {
            self.error = Some("Give it a name first".into());
            self.name.focus_handle(cx).focus(window, cx);
            return cx.notify();
        }
        (self.done, self.error) = (Some(0), None);
        self.chosen.retain(|it| !it.gone);
        let items: Vec<_> = self.chosen.iter().map(|it| it.item.clone()).collect();
        let into = self.into.as_ref().map(|it| it.pack.clone());
        // It goes on while the dialog is closed.
        let this = cx.entity();
        // ponytail: one after another, lanes as in the outbox if a hundred videos take too long
        cx.spawn(async move |_, cx| {
            let mut ready = vec![];
            for (i, item) in items.into_iter().enumerate() {
                let made = cx.background_spawn(async move { outbox::sticker(&item) }).await;
                this.update(cx, |this, cx| {
                    this.done = Some(i + 1);
                    this.chosen[i].bad = made.is_err();
                    cx.notify();
                });
                ready.extend(made);
            }
            let whole = this.update(cx, |this, _| ready.len() == this.chosen.len());
            let made = if !whole {
                Err("Remove the marked ones and try again".into())
            } else {
                let made = cx.background_spawn(async move {
                    match into {
                        Some(pack) => add_to_sticker_pack(pack, ready).await,
                        None => create_sticker_pack(name, ready).await.map(drop),
                    }
                });
                made.await.map_err(|error| match error {
                    CoreError::Refused { msg } => msg.into(),
                    _ => SharedString::from("Couldn’t publish. Check your connection."),
                })
            };
            this.update(cx, |this, cx| {
                (this.done, this.error) = (None, made.as_ref().err().cloned());
                if made.is_ok() {
                    cx.emit(DismissEvent);
                }
                cx.emit(Made(made));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn turn(&self, back: bool, window: &mut Frame, cx: &mut Context<Self>) {
        let mut all = self.focus[!self.adds() as usize..].to_vec();
        if self.into.is_none() {
            all.insert(0, self.name.focus_handle(cx));
        }
        let at = all.iter().position(|it| it.is_focused(window)).unwrap_or(0);
        all[(at + if back { all.len() - 1 } else { 1 }) % all.len()].focus(window, cx);
    }

    fn tile(&self, i: usize, at: (f32, f32), theme: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let it = &self.chosen[i];
        let (come, id) = (it.come.get().max(0.), it.media.item.clone());
        let (wide, tall) = fit(&it.media);
        let picture = self.pictures.get(&it.media.item).and_then(|it| Some((it.image.clone()?, it.shown.get().clamp(0., 1.))));
        // While it is published, those that are ready stand out.
        let waits = self.done.is_some_and(|done| i >= done);
        let picture = picture.map(|(image, shown)| {
            let shown = shown * if waits || it.bad { 0.35 } else { 1. };
            div().opacity(shown).child(gpui::img(image).w(px(wide * come)).h(px(tall * come)))
        });
        let cross = canvas(|_, _, _| (), move |bounds, _, window, _| {
            let at = bounds.center() - point(px(4.), px(4.));
            bubble::line(&[(0.5, 0.5), (7.5, 7.5)], 1., at, gpui::rgb(0xFFFFFF), window);
            bubble::line(&[(7.5, 0.5), (0.5, 7.5)], 1., at, gpui::rgb(0xFFFFFF), window);
        });
        let remove = div()
            .id("remove")
            .role(Role::Button)
            .aria_label(format!("Remove {}", it.media.name))
            .absolute()
            .top(px(4.))
            .right(px(4.))
            .size(px(20.))
            .opacity(come.clamp(0., 1.))
            .cursor_pointer()
            .hover(|style| style)
            .child(surface(7., |over, _| (if over { gpui::rgb(0x3A3C40) } else { bubble::SHADE }, clear(bubble::SHADE))))
            .child(cross.absolute().size_full())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.chosen.iter_mut().filter(|it| it.media.item == id).for_each(|it| it.gone = true);
                this.error = None;
                cx.notify();
            }));
        let (danger, high) = (theme.danger, theme.card_high);
        let bad = it.bad;
        div()
            .id(SharedString::from(hex::encode(&it.media.item)))
            .role(Role::ListItem)
            .aria_label(if bad { format!("{}, can’t be a sticker", it.media.name) } else { it.media.name.to_string() })
            .absolute()
            .left(px(at.0))
            .top(px(at.1))
            .size(px(CELL))
            .flex()
            .items_center()
            .justify_center()
            .child(div().absolute().inset(px(3.)).child(surface(18., move |_, _| (clear(high), if bad { danger } else { clear(danger) }))))
            .children(picture)
            .children((self.done.is_none() && !it.gone).then_some(remove))
    }
}

/// As large as a sticker is in the panel.
fn fit(media: &Media) -> (f32, f32) {
    let (wide, tall) = media.size;
    let fit = SIDE / wide.max(tall).max(1.);
    ((wide * fit).max(1.), (tall * fit).max(1.))
}

impl Render for PackMaker {
    fn render(&mut self, window: &mut Frame, cx: &mut Context<Self>) -> impl IntoElement {
        let (theme, scale) = (Theme::of(window), window.scale_factor());
        let dt = frame_time(self.drawn, cx);
        let this = cx.weak_entity();
        let mut moving = false;
        self.pictures.begin();
        for it in &mut self.chosen {
            moving |= it.come.step(!it.gone as u8 as f32, dt);
            let (wide, tall) = fit(&it.media);
            let pixels = ((wide * scale).round() as u32, (tall * scale).round() as u32);
            moving |= self.pictures.show(&vec![], &it.media, (pixels, [0.; 4]), dt, this.clone(), cx);
        }
        self.pictures.end(window);
        self.chosen.retain(|it| !it.gone || it.come.get() > 0.01);
        self.drawn = moving.then(|| cx.background_executor().now());
        if moving {
            window.request_animation_frame();
        }

        let (count, more) = (self.count(), self.adds());
        if !more && self.focus[0].is_focused(window) {
            self.focus[1].focus(window, cx);
        }
        let place = |i: usize| ((i % ACROSS) as f32 * CELL, (i / ACROSS) as f32 * CELL);
        let mut cells = vec![];
        let mut at = more as usize;
        for i in 0..self.chosen.len() {
            let (x, y) = place(at);
            at += !self.chosen[i].gone as usize;
            let id = hex::encode(&self.chosen[i].media.item);
            let x = glide(&format!("{id} x"), x, Motion::smooth, 0.3, window, cx);
            let y = glide(&format!("{id} y"), y, Motion::smooth, 0.3, window, cx);
            cells.push(self.tile(i, (x, y), theme, cx).into_any_element());
        }
        if more {
            let (ring, high, over, accent) = (self.focus[0].clone(), theme.card_high, theme.divider, theme.accent);
            let add = div()
                .id("add")
                .role(Role::Button)
                .aria_label("Choose pictures or videos")
                .track_focus(&self.focus[0])
                .absolute()
                .size(px(CELL))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|style| style)
                .child(div().absolute().inset(px(5.)).child(surface(18., move |hovered, window| {
                    (if hovered { over } else { high }, mix(clear(accent), accent, focused(&ring, window)))
                })))
                .child(svg().path(icon::morph::outlined::PLUS).relative().size(px(22.)).text_color(theme.text))
                .on_click(cx.listener(|this, _, _, cx| this.choose(cx)));
            cells.push(add.into_any_element());
        }
        let rows = at.div_ceil(ACROSS).max(1) as f32;
        let tall = glide("pack rows", (rows * CELL).min(TALL), Motion::smooth, 0.3, window, cx);
        let bar = scrollbar("pack bar", &self.scroll, window, cx);
        let grid = div()
            .id("chosen")
            .role(Role::List)
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(div().relative().w_full().h(px(rows * CELL)).children(cells));

        let new = self.into.is_none();
        let title: SharedString = match &self.into {
            Some(pack) => format!("Add to {}", pack.name).into(),
            None => "New sticker pack".into(),
        };
        let (note, color) = match &self.error {
            Some(error) => (error.clone(), theme.danger),
            None if self.looking > 0 => ("Looking at your files".into(), theme.muted),
            None => ("Videos become moving stickers".into(), theme.muted),
        };
        let label: SharedString = match (self.done, count) {
            (Some(done), _) if done < self.chosen.len() => format!("Preparing {} of {}", done + 1, self.chosen.len()).into(),
            (Some(_), _) => "Publishing".into(),
            (_, 0) => "Choose pictures first".into(),
            (_, 1) if new => "Create with 1 sticker".into(),
            (_, n) if new => format!("Create with {n} stickers").into(),
            (_, 1) => "Add 1 sticker".into(),
            (_, n) => format!("Add {n} stickers").into(),
        };
        let done = button(label, true, &self.focus[1], theme).when(count == 0 || self.looking > 0, |it| it.opacity(0.5));
        div()
            .id("maker")
            .role(Role::Dialog)
            .aria_label(title.clone())
            .w(px(WIDE + 12.))
            .p(px(6.))
            .on_mouse_down(MouseButton::Left, stay)
            .on_action(cx.listener(|this, _: &FocusNext, window, cx| this.turn(false, window, cx)))
            .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| this.turn(true, window, cx)))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.take(paths.paths(), cx)))
            .child(div().px(px(6.)).truncate().text_size(px(17.)).line_height(px(24.)).font_weight(FontWeight::SEMIBOLD).child(title))
            .children(new.then(|| field(&self.name, theme, window, cx).mt(px(10.)).mx(px(2.))))
            .child(
                div()
                    .relative()
                    .mt(px(10.))
                    .h(px(tall))
                    .child(grid)
                    .child(div().absolute().top_0().bottom_0().right(px(-6.)).child(bar)),
            )
            .child(div().mt(px(8.)).px(px(6.)).min_h(px(18.)).text_center().text_size(px(13.)).line_height(px(18.)).text_color(color).child(note))
            .child(div().mt(px(10.)).child(done.on_click(cx.listener(|this, _, window, cx| this.publish(window, cx)))))
    }
}

/// What to do with a pack of our own.
enum PackAsk {
    Add(StickerPackRecord),
    Remove(StickerPackRecord),
}

/// The pack of a sticker, to add or to remove.
struct PackView {
    sticker: StickerRecord,
    grid:    Entity<Grid>,
    pack:    Option<(StickerPackRecord, bool)>,
    why:     Option<&'static str>,
    busy:    bool,
    focus:   [FocusHandle; 2],
}

impl EventEmitter<DismissEvent> for PackView {}
impl EventEmitter<PackAsk> for PackView {}

impl gpui::Focusable for PackView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus[0].clone()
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
        Self { sticker, grid, pack: None, why: None, busy: false, focus: [0; 2].map(|_| cx.focus_handle().tab_stop(true)) }
    }

    /// Only a pack of our own has a second button.
    fn turn(&self, window: &mut Frame, cx: &mut Context<Self>) {
        let ours = self.pack.as_ref().is_some_and(|(pack, has)| pack.mine && *has);
        self.focus[(ours && self.focus[0].is_focused(window)) as usize].focus(window, cx);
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
        let act = self.pack.as_ref().map(|(pack, has)| {
            if pack.mine && *has {
                let (more, gone) = (pack.clone(), pack.clone());
                let ask = |ask: PackAsk, cx: &mut Context<Self>| {
                    cx.emit(DismissEvent);
                    cx.emit(ask);
                };
                let more = button("Add pictures", true, &self.focus[0], theme).flex_1().on_click(cx.listener(move |_, _, _, cx| ask(PackAsk::Add(more.clone()), cx)));
                let gone = button("Remove", false, &self.focus[1], theme).on_click(cx.listener(move |_, _, _, cx| ask(PackAsk::Remove(gone.clone()), cx)));
                return div().flex().gap(px(8.)).child(gone).child(more).into_any_element();
            }
            button(if *has { "Remove stickers" } else { "Add stickers" }, !has, &self.focus[0], theme)
                .opacity(if self.busy { 0.6 } else { 1. })
                .on_click(cx.listener(Self::act))
                .into_any_element()
        });
        let rows = self.pack.as_ref().map_or(1, |(pack, _)| pack.stickers.len().div_ceil(ACROSS)) as f32;
        let tall = glide("pack view", (rows * CELL).min(TALL), Motion::smooth, 0.3, window, cx);
        div()
            .relative()
            .w(px(WIDE))
            .p(px(8.))
            // Until there are buttons.
            .when(self.pack.is_none(), |it| it.track_focus(&self.focus[0]))
            .on_action(cx.listener(|this, _: &FocusNext, window, cx| this.turn(window, cx)))
            .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| this.turn(window, cx)))
            .child(div().px(px(6.)).truncate().text_size(px(17.)).line_height(px(24.)).font_weight(FontWeight::SEMIBOLD).child(name))
            .child(div().px(px(6.)).truncate().text_size(px(13.)).text_color(color).child(note))
            .child(div().mt(px(8.)).mx(px(-8.)).h(px(tall)).child(self.grid.clone()))
            .child(div().mt(px(8.)).h(px(44.)).children(act))
    }
}
