//! A look at the pack of a sticker.

use gpui::App;
use gpui::DismissEvent;
use gpui::FontWeight;
use pz::api::stickers::StickerPackRecord;
use pz::api::stickers::install_sticker_pack;
use pz::api::stickers::remove_sticker_pack;
use pz::api::stickers::sticker_pack_preview;
use pz::api::stickers::sticker_packs;
use ui::button;
use ui::glide;

use super::*;
use crate::stickers::ACROSS;
use crate::stickers::CELL;
use crate::stickers::Grid;
use crate::stickers::TALL;
use crate::stickers::WIDE;

impl Conversation {
    pub(crate) fn view_pack(&mut self, sticker: StickerRecord, window: &mut Frame, cx: &mut Context<Self>) {
        let pack = cx.new(|cx| PackView::new(sticker, window, cx));
        cx.subscribe(&pack, |_, _, EditPack(pack), cx| cx.emit(Event::Stickers(Some(pack.clone())))).detach();
        let popup = cx.new(|cx| Popup::view(None, pack, window, cx));
        cx.emit(Event::Open(popup));
    }
}

/// To change a pack of ours.
struct EditPack(Id);

/// The pack of a sticker, to add or to remove.
struct PackView {
    sticker: StickerRecord,
    grid:    Entity<Grid>,
    pack:    Option<(StickerPackRecord, bool)>,
    why:     Option<&'static str>,
    busy:    bool,
    focus:   FocusHandle,
}

impl EventEmitter<DismissEvent> for PackView {}
impl EventEmitter<EditPack> for PackView {}

impl gpui::Focusable for PackView {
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
        let act = self.pack.as_ref().map(|(pack, has)| {
            if pack.mine && *has {
                let id = pack.pack.clone();
                let edit = button("Edit pack", true, &self.focus, theme).on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(DismissEvent);
                    cx.emit(EditPack(id.clone()));
                }));
                return edit.into_any_element();
            }
            button(if *has { "Remove stickers" } else { "Add stickers" }, !has, &self.focus, theme)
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
            .when(self.pack.is_none(), |it| it.track_focus(&self.focus))
            .child(div().px(px(6.)).truncate().text_size(px(17.)).line_height(px(24.)).font_weight(FontWeight::SEMIBOLD).child(name))
            .child(div().px(px(6.)).truncate().text_size(px(13.)).text_color(color).child(note))
            .child(div().mt(px(8.)).mx(px(-8.)).h(px(tall)).child(self.grid.clone()))
            .child(div().mt(px(8.)).h(px(44.)).children(act))
    }
}
