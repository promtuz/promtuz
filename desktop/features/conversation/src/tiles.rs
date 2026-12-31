//! The pictures and files inside a bubble.

use gpui::AnyElement;
use gpui::Bounds;
use gpui::Context;
use gpui::Corners;
use gpui::Div;
use gpui::FontWeight;
use gpui::Pixels;
use gpui::Rgba;
use gpui::Role;
use gpui::SharedString;
use gpui::Size;
use gpui::Window as Frame;
use gpui::canvas;
use gpui::div;
use gpui::prelude::*;
use gpui::px;
use gpui::rgb;
use gpui::svg;
use pz::api::media::download_attachment;
use pz::api::media::follow_preparing;
use ui::amount;
use ui::Motion;
use ui::Squircle;
use ui::Tooltip;
use ui::clear;
use ui::icon;
use ui::surface;

use crate::Ask;
use crate::Conversation;
use crate::attach;
use crate::embed;
use crate::bubble::SHADE;
use crate::message::Id;
use crate::media::Media;
use crate::media::Sort;
use crate::media::State;
use crate::media::clock as length;
use crate::pictures::Picture;
use crate::pictures::Pictures;
use crate::pictures::Shows;
use crate::stage::Row;
use crate::viewer::cover;
use crate::voice;
use crate::voice::Voice;

/// The button on a picture, and the box beside a file's name.
const BUTTON: f32 = 44.;
const ICON: f32 = 21.;

impl Shows for Conversation {
    fn pictures(&mut self) -> &mut Pictures {
        &mut self.pictures
    }
}

impl Conversation {
    /// Reads the pictures in view. Returns whether something still moves.
    pub(crate) fn see(&mut self, dt: f32, window: &mut Frame, cx: &mut Context<Self>) -> bool {
        let (scale, this, mut moving) = (window.scale_factor(), cx.weak_entity(), false);
        self.pictures.begin();
        for i in 0..self.stage.placed.len() {
            let row = &self.stage.rows[self.stage.placed[i].0];
            if let (Some(link), Some(place)) = (row.message.link.as_ref().filter(|_| !row.leaving), row.laid.as_ref().and_then(|laid| laid.link)) {
                moving |= embed::see(&mut self.pictures, &self.chat, link, &place, scale, dt, this.clone(), cx);
            }
        }
        if let Some(link) = self.composer.linked.clone().filter(|_| self.composer.link_open.get() > 0.01) {
            moving |= embed::see(&mut self.pictures, &self.chat, &link, &embed::SMALL, scale, dt, this.clone(), cx);
        }
        for (i, y) in &self.stage.placed {
            let row = &self.stage.rows[*i];
            // One that leaves keeps the picture it has.
            let tiles = row.laid.iter().filter(|_| !row.leaving).flat_map(|laid| &laid.tiles);
            for (media, tile) in row.message.media.iter().zip(tiles) {
                let (top, side) = (y + f32::from(tile.bounds.top()), tile.bounds.size.map(|side| (f32::from(side) * scale).round() as u32));
                let near = top < self.size.1 + 200. && top + f32::from(tile.bounds.size.height) > -200.;
                if near {
                    let radii = tile.radii.map(|radius| radius * scale);
                    moving |= self.pictures.show(&self.chat, media, ((side.width, side.height), radii), dt, this.clone(), cx);
                }
            }
        }
        let (mut comes, mut left) = (false, f32::from(self.composer.scroll.offset().x));
        for it in &mut self.composer.attached {
            let side = (attach::TILE * scale).round() as u32;
            comes = it.come.step(!it.gone as u8 as f32, dt) && !it.gone;
            moving |= comes | it.gone;
            let wide = if it.media.is_picture() { attach::TILE } else { attach::FILE };
            if left + wide > -attach::TILE && left < self.column + attach::TILE {
                moving |= self.pictures.show(&self.chat, &it.media, ((side, side), [attach::ROUND * scale; 4]), dt, this.clone(), cx);
            }
            left += (wide + attach::GAP) * it.come.get();
        }
        // The newest one stays in view while it makes room for itself.
        if comes {
            self.composer.scroll.scroll_to_item(self.composer.attached.len() - 1);
        }
        self.composer.attached.retain(|it| !it.gone || it.come.get() > 0.01);
        self.pictures.end(window);
        moving
    }

    pub(crate) fn tiles(&self, row: &Row, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let (Some(laid), message) = (&row.laid, &row.message) else { return vec![] };
        let there = if row.leaving { (row.come.get() * 3. - 2.).max(0.) } else { 1. };
        let ink = if message.ours { laid.theme.on_bubble_out } else { laid.theme.text };
        let tint = if message.ours { ink } else { laid.theme.accent };
        let tiles = message.media.iter().zip(&laid.tiles).enumerate().filter_map(|(i, (media, tile))| {
            let picture = self.pictures.get(&media.item)?;
            let state = self.pictures.state(media, cx);
            let note = if self.saving.contains(&media.item) { "Saving".into() } else { media.note(state) };
            let bounds = self.flown(row, &media.item, tile.bounds);
            let base = div()
                .id(("tile", i))
                .role(Role::Button)
                .aria_label(if media.sort == Sort::Sticker { "Sticker".into() } else { format!("{}, {note}{}", media.word(), if media.fresh { ", not played yet" } else { "" }) })
                .absolute()
                .left(bounds.left())
                .top(bounds.top())
                .w(bounds.size.width)
                .h(bounds.size.height)
                .opacity(if self.viewing.as_ref().is_some_and(|(item, _)| *item == media.item) { 0. } else { there });
            let base = match media.is_picture() {
                false if media.sort == Sort::Voice => base.child(voice::message(media, self.voices.get(&media.item).map_or(0., Motion::get), ink, tint, laid.theme.accent_fill, cx)),
                true => base.children(crate::tiles::picture(media, state, tile.radii, tile.bounds.size, picture, tint)),
                false => {
                    let name = div().text_ellipsis_middle().overflow_hidden().whitespace_nowrap().font_weight(FontWeight::MEDIUM).text_color(ink);
                    let note = div().text_size(px(12.)).line_height(px(16.)).whitespace_nowrap().text_color(Rgba { a: 0.6, ..ink }).child(note);
                    let words = div().flex_1().min_w_0().child(name.child(self.marked(message, &media.name, laid.theme))).child(note);
                    base.flex().items_center().gap(px(10.)).child(file_box(media, state, picture, tint)).child(words)
                },
            };
            let wait = matches!(state, State::Paused(_) | State::Held | State::Failed | State::Preparing(_) | State::Growing) && media.is_picture();
            let base = base.when(wait, |base| {
                let why: SharedString = media.note(state).into();
                base.tooltip(move |_, cx| cx.new(|_| Tooltip(why.clone())).into())
            });
            let (media, busy) = (media.clone(), row.leaving || self.picks.on());
            let base = base.when(!busy && (media.file.is_some() || !matches!(state, State::Preparing(_) | State::Connecting | State::Coming(_))), |base| {
                base.on_click(cx.listener(move |this, _, window, cx| this.open_media(&media, window, cx)))
            });
            Some(base.into_any_element())
        });
        tiles.collect()
    }

    /// Where a picture is in the window.
    pub(crate) fn place_of(&self, item: &Id, window: &Frame) -> Option<Bounds<Pixels>> {
        let origin = self.origin(window);
        self.stage.placed.iter().find_map(|(i, y)| {
            let row = self.stage.rows.get(*i).filter(|row| !row.leaving)?;
            let at = row.message.media.iter().position(|it| it.item == *item)?;
            let tile = row.laid.as_ref()?.tiles.get(at)?;
            Some(tile.bounds + origin + row.bounds(*y).origin)
        })
    }

    pub(crate) fn open_media(&mut self, media: &Media, window: &mut Frame, cx: &mut Context<Self>) {
        match (media.file, self.pictures.state(media, cx)) {
            (Some(_), State::Coming(_) | State::Connecting) => self.view_transfer(media, window, cx),
            (Some(file), state @ (State::Away | State::Paused(_) | State::Failed | State::Held)) => {
                self.pictures.ask(&media.item, cx);
                if state == State::Held {
                    self.view_transfer(media, window, cx);
                }
                cx.background_spawn(async move { download_attachment(file.to_vec()) }).detach_and_log_err(cx);
            },
            (None, State::Growing | State::Held) => {
                self.pictures.ask(&media.item, cx);
                let item = media.item.clone();
                let asked = cx.background_spawn(async move { follow_preparing(item) });
                cx.spawn(async move |this, cx| {
                    asked.await?;
                    // Core starts on it on its own.
                    cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
                    this.update(cx, |this, _| this.ask(Ask::Again))
                })
                .detach_and_log_err(cx);
            },
            (_, State::Here) if matches!(media.sort, Sort::Photo | Sort::Video) => self.view_photo(&media.item, window, cx),
            (_, State::Here) if media.sort == Sort::Voice => {
                let part = self.place_of(&media.item, window).and_then(|tile| voice::part_at(tile, window.mouse_position().x));
                Voice::get(cx).update(cx, |voice, cx| match part.filter(|_| voice.is(&media.item)) {
                    Some(part) => voice.seek(&media.item, part, cx),
                    None => voice.toggle(&self.chat, &media.item, cx),
                });
            },
            (_, State::Here) if let Some(sticker) = &media.sticker => self.view_pack(sticker.clone(), window, cx),
            (_, State::Here) => self.save(vec![media.clone()], window, cx),
            _ => {},
        }
        cx.notify();
    }
}

/// `radii` are clockwise from the top right.
pub fn picture(media: &Media, state: State, radii: [f32; 4], size: Size<Pixels>, picture: &Picture, tint: Rgba) -> Vec<AnyElement> {
    let shown = picture.shown.get().clamp(0., 1.);
    let mut parts = vec![];
    if shown < 1. && picture.old.is_none() {
        let back = canvas(|_, _, _| (), move |bounds, _, window, _| Squircle::uneven(bounds, radii).fill(Rgba { a: 0.12, ..tint }, window));
        parts.push(back.absolute().size_full().into_any_element());
    }
    for (image, shown) in [(&picture.old, 1.), (&picture.image, shown)] {
        let Some(image) = image.clone() else { continue };
        let image = canvas(|_, _, _| (), move |bounds: Bounds<_>, _, window, _| {
            // On its way out of the composer it has another shape than the place it goes to.
            let own = image.size(0).map(|side| i32::from(side) as f32);
            let all = cover((own.width, own.height), bounds);
            let apart = (all.size.width - bounds.size.width).max(all.size.height - bounds.size.height);
            let (all, radius) = if apart > px(2.) { (all, 13.) } else { (bounds, 0.) };
            window.paint_image(bounds, all, Corners::all(px(radius)), image.clone(), 0, false).ok();
        });
        parts.push(div().absolute().size_full().opacity(shown).child(image.size_full()).into_any_element());
    }
    let away = picture.away.get().clamp(0., 1.2);
    if away > 0.01 {
        let button = badge(state, picture, rgb(0xFFFFFF), SHADE);
        parts.push(div().absolute().size_full().flex().items_center().justify_center().opacity(away.min(1.)).child(button).into_any_element());
    }
    if media.sort == Sort::Video && state == State::Here && away <= 0.01 {
        let disc = div().relative().size(px(BUTTON)).flex().items_center().justify_center().child(surface(BUTTON / 2.875, |_, _| (SHADE, clear(SHADE))));
        let disc = disc.child(div().relative().child(svg().path(icon::media::filled::PLAY).size(px(22.)).text_color(rgb(0xFFFFFF))));
        parts.push(div().absolute().size_full().flex().items_center().justify_center().child(disc).into_any_element());
    }
    let label = match media.sort {
        Sort::Video if matches!(state, State::Here | State::Preparing(_) | State::Growing) || media.bytes == 0 => length(media.secs),
        Sort::Video => format!("{}, {}", length(media.secs), amount(media.bytes)),
        _ => amount(media.bytes),
    };
    let there = if media.sort == Sort::Video { 1. } else { away.min(1.) };
    // On the small ones of an album there is no room.
    if there > 0. && size.width > px(110.) && size.height > px(80.) {
        let pill = div().absolute().left(px(7.)).top(px(7.)).px(px(7.)).py(px(2.)).opacity(there).text_size(px(11.)).line_height(px(15.)).text_color(rgb(0xFFFFFF));
        let mark = (media.sort == Sort::Video).then(|| svg().path(icon::media::filled::VIDEO).size(px(12.)).text_color(rgb(0xFFFFFF)));
        let label = div().relative().flex().items_center().gap(px(4.)).children(mark).child(label);
        parts.push(pill.child(surface(8., |_, _| (SHADE, clear(SHADE)))).child(label).into_any_element());
    }
    parts
}

/// What it is, or what has to happen first.
pub fn file_box(media: &Media, state: State, picture: &Picture, tint: Rgba) -> Div {
    let away = picture.away.get().clamp(0., 1.);
    let kind = media.name.rsplit_once('.').map(|(_, end)| end.to_uppercase()).filter(|it| (1..=4).contains(&it.chars().count()));
    let what = match kind {
        Some(kind) => div().relative().text_size(px(if kind.len() > 3 { 11. } else { 12.5 })).font_weight(FontWeight::BOLD).text_color(tint).child(kind),
        None => div().relative().child(svg().path(icon::media::outlined::FILE).size(px(20.)).text_color(tint)),
    };
    let what = div().absolute().size_full().flex().items_center().justify_center().opacity(1. - away).child(what);
    badge(state, picture, Rgba { a: tint.a * away, ..tint }, Rgba { a: 0.13, ..tint }).child(what)
}

/// How much is here goes around it.
fn badge(state: State, picture: &Picture, ink: Rgba, back: Rgba) -> Div {
    let far = picture.far.get().clamp(0., 1.);
    let part = |path| svg().absolute().left_0().size(px(ICON)).path(path).text_color(ink);
    let mark = div().relative().size(px(ICON));
    let mark = match state {
        State::Held => mark.child(part(icon::chat::outlined::CLOCK)),
        State::Preparing(_) => mark.child(part(icon::actions::outlined::EXPORT)),
        _ => {
            // It speeds up on its way into the tray, the next one slows down on its way in.
            let (into, from) = ((picture.dive / 0.4).min(1.), ((picture.dive - 0.4) / 0.4).clamp(0., 1.));
            let at = if into < 1. { into.powi(2) * 0.8 } else { -0.7 * (1. - from).powi(3) };
            let shaft = div().absolute().top_0().left_0().w_full().h(px(ICON * 0.83)).overflow_hidden();
            mark.child(shaft.child(part(icon::actions::outlined::DOWNLOAD_ARROW).top(px(at * ICON)))).child(part(icon::actions::outlined::DOWNLOAD_TRAY).top_0())
        },
    };
    let ring = canvas(|_, _, _| (), move |bounds, _, window, _| {
        Squircle::new(bounds.inset(px(2.)), px(BUTTON / 2.875 - 2.)).trace(px(2.5), far, ink, window);
    });
    div()
        .relative()
        .flex_none()
        .size(px(BUTTON))
        .flex()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .child(surface(BUTTON / 2.875, move |_, _| (back, clear(back))))
        .child(mark)
        .child(ring.absolute().top_0().left_0().size_full())
}
