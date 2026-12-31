//! Photos and files on their way into a message: picked, dropped or pasted.

use std::path::Path;

use gpui::ClipboardEntry;
use gpui::ImageFormat;
use gpui::PathPromptOptions;
use gpui::svg;
use session::outbox::Quality;
use session::outbox::Source;
use ui::amount;
use ui::Choice;
use ui::Squircle;
use ui::clear;
use ui::icon;
use ui::mix;

use super::*;
use crate::composer::BANNER;
use crate::composer::BUTTON;
use crate::media::clock;
use crate::media::Media;
use crate::media::Sort;
use crate::media::file_name;
use crate::tiles::file_box;

/// The height of what is attached, above the text.
pub const STRIP: f32 = 78.;
pub const TILE: f32 = 60.;
pub const ROUND: f32 = 14.;
/// How wide a file is, with its name.
pub const FILE: f32 = 176.;
pub const GAP: f32 = 8.;

/// A photo on its way from the text bar into its bubble.
pub struct Flight {
    pub turn: usize,
    pub item: Id,
    pub from: Bounds<Pixels>,
}

pub struct Attached {
    item:      Item,
    pub media: Media,
    pub come:  Motion,
    pub gone:  bool,
}

impl composer::Composer {
    pub fn has_items(&self) -> bool {
        self.attached.iter().any(|it| !it.gone)
    }

    pub fn has_photos(&self) -> bool {
        self.attached.iter().any(|it| !it.gone && it.media.is_picture())
    }

    pub fn chosen(&self, id: &Id) -> Option<&Item> {
        self.attached.iter().find(|it| !it.gone && it.media.item == *id).map(|it| &it.item)
    }

    pub fn replace(&mut self, id: &Id, item: Item) {
        if let Some(it) = self.attached.iter_mut().find(|it| it.media.item == *id) {
            it.media = Media { item: id.clone(), ..Media::chosen(&item) };
            it.item = item;
        }
    }

    /// What is attached, to be sent as it was chosen.
    pub fn items(&self) -> Vec<Item> {
        let here = self.attached.iter().filter(|it| !it.gone);
        here.map(|it| Item { quality: self.quality, ..it.item.clone() }).collect()
    }
}

impl Media {
    /// One that was only chosen.
    pub(crate) fn chosen(item: &Item) -> Self {
        let (wide, tall) = item.size.unwrap_or_default();
        Self {
            item: rand::random::<[u8; 16]>().to_vec(),
            file: None,
            sort: match item.size {
                Some(_) if item.mime.starts_with("video/") => Sort::Video,
                Some(_) => Sort::Photo,
                None => Sort::File,
            },
            name: file_name(&item.name).into(),
            mime: item.mime.clone(),
            bytes: item.bytes,
            size: (wide as f32, tall as f32),
            secs: item.long() / 1000,
            sticker: None,
            thumb: item.thumb.clone().map(Into::into),
            state: State::Here,
            fresh: false,
            local: Some(item.source.clone()),
            link: false,
        }
    }
}

impl Conversation {
    pub(crate) fn put_items(&mut self, items: Vec<Item>, cx: &mut Context<Self>) {
        for item in items {
            self.composer.quality = item.quality;
            let media = Media::chosen(&item);
            self.composer.attached.push(Attached { item, media, come: Motion::bouncy(0., 0.3), gone: false });
        }
        self.look_up(cx);
        cx.notify();
    }

    /// Remembers where the photos are that are sent now, from the top left of the messages.
    pub(crate) fn lift_off(&mut self) {
        let composer = &self.composer;
        let top = self.size.1 - composer.space() + composer::ABOVE + composer.open.get() * BANNER + composer.strip.get() * STRIP - STRIP + 12.;
        let mut left = f32::from(composer.scroll.offset().x) + 10.;
        self.turn += 1;
        let turn = self.turn;
        // The ones before these are done or on their way.
        self.flights.retain(|it| it.turn + 3 > turn);
        for it in &composer.attached {
            let wide = if it.media.is_picture() { TILE } else { FILE };
            if it.media.is_picture() && !it.gone {
                let place = Bounds::new(point(px(left), px(top)), gpui::size(px(TILE), px(TILE)));
                // Out of view it starts from the nearer end of the row.
                let place = Bounds { origin: point(place.origin.x.clamp(px(0.), px(self.column - TILE)), place.origin.y), ..place };
                self.flights.push(Flight { turn, item: it.media.item.clone(), from: place });
            }
            left += (wide + GAP) * it.come.get();
        }
    }

    /// The photos of messages that were just sent are those from the composer.
    pub(crate) fn land(&mut self, turn: usize) {
        let sent = self.stage.rows.iter().filter(|row| row.from.is_some_and(|from| from.turn == turn));
        let pictures = sent.flat_map(|row| &row.message.media).filter(|it| it.is_picture());
        for (media, flight) in pictures.zip(self.flights.iter_mut().filter(|it| it.turn == turn)) {
            self.pictures.pass(&flight.item, &media.item);
            flight.item.clone_from(&media.item);
        }
    }

    /// Where a picture is in its bubble while that flies.
    pub(crate) fn flown(&self, row: &Row, item: &Id, to: Bounds<Pixels>) -> Bounds<Pixels> {
        let from = self.flights.iter().find(|it| it.item == *item && row.from.is_some()).map(|it| it.from);
        let y = self.stage.placed.iter().find(|(i, _)| std::ptr::eq(&self.stage.rows[*i], row));
        let (Some(from), Some((_, y))) = (from, y) else { return to };
        let bubble = row.bounds(*y).origin;
        viewer::between(Bounds::new(from.origin - bubble, from.size), to, row.come.get())
    }

    pub(crate) fn attach_paths(&mut self, paths: &[PathBuf], whole: bool, window: &mut Frame, cx: &mut Context<Self>) {
        let name = |path: &Path| path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        self.attach(paths.iter().map(|path| (Source::Path(path.clone()), name(path))).collect(), whole, window, cx);
    }

    /// They come in one after the other, as they were looked at. Photos go as files when they stay `whole`.
    fn attach(&mut self, sources: Vec<(Source, String)>, whole: bool, window: &mut Frame, cx: &mut Context<Self>) {
        self.dropping = false;
        if self.closed.is_some() || self.left || self.records() {
            return;
        }
        self.end_picks(cx);
        if self.composer.about.as_ref().is_some_and(|about| about.edit) {
            self.end_about(cx);
        }
        self.focus(window, cx);
        self.composer.looking += 1;
        let unsent = self.unsent.clone();
        cx.spawn_in(window, async move |this, cx| {
            let (mut failed, mut late) = (None, vec![]);
            for (source, name) in sources {
                let looked = cx.background_spawn(async move { Item::new(source, name) }).await;
                match looked {
                    Ok(item) => late.push(Item { quality: if whole && item.size.is_some() { Quality::File } else { item.quality }, ..item }),
                    Err(error) => failed = failed.or(Some(error)),
                }
                this.update(cx, |this, cx| {
                    if !this.left {
                        // The first goes as Settings says, the others like it.
                        let picked = this.composer.has_photos().then_some(this.composer.quality);
                        this.put_items(late.drain(..).map(|it| Item { quality: picked.unwrap_or(it.quality), ..it }).collect(), cx);
                    }
                })
                .ok();
            }
            // The chat was left meanwhile. They are there when it is opened again.
            if !late.is_empty() {
                unsent.borrow_mut().push((SharedString::default(), None, late));
            }
            this.update_in(cx, |this, window, cx| {
                this.composer.looking -= 1;
                if let Some(error) = failed {
                    this.composer.waits = false;
                    this.complain("Couldn’t attach everything", &error, window, cx);
                } else if this.composer.looking == 0 && std::mem::take(&mut this.composer.waits) && !this.left {
                    this.send(window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn paste(&mut self, item: &ClipboardItem, window: &mut Frame, cx: &mut Context<Self>) {
        for entry in item.entries() {
            match entry {
                ClipboardEntry::ExternalPaths(paths) => self.attach_paths(paths.paths(), false, window, cx),
                ClipboardEntry::Image(image) => {
                    let end = match image.format {
                        ImageFormat::Jpeg => "jpg",
                        ImageFormat::Webp => "webp",
                        ImageFormat::Gif => "gif",
                        ImageFormat::Svg => "svg",
                        ImageFormat::Bmp => "bmp",
                        ImageFormat::Tiff => "tiff",
                        _ => "png",
                    };
                    self.attach(vec![(Source::Bytes(image.bytes.clone().into()), format!("Pasted.{end}"))], false, window, cx);
                },
                ClipboardEntry::String(_) => {},
            }
        }
    }

    pub fn choose_files(&mut self, whole: bool, window: &mut Frame, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("Attach".into()) });
        let chosen = crate::saving::choosing(chosen, cx);
        cx.spawn_in(window, async move |this, cx| {
            let chosen = chosen.await;
            this.update_in(cx, |this, window, cx| match chosen {
                Ok(Ok(Some(paths))) => this.attach_paths(&paths, whole, window, cx),
                Ok(Err(error)) => this.complain("Couldn’t open your files", &error, window, cx),
                _ => {},
            })
            .ok();
        })
        .detach();
    }

    fn attach_menu(&mut self, window: &mut Frame, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let files = |whole| {
            let this = this.clone();
            move |window: &mut Frame, cx: &mut gpui::App| drop(this.update(cx, |this, cx| this.choose_files(whole, window, cx)))
        };
        let (photos, file) = (files(false), files(true));
        let choices = vec![
            Choice::new("Photo or video", photos).icon(icon::media::outlined::IMAGE),
            Choice::new("File", file).icon(icon::media::outlined::FILE),
            Choice::new("Contact", move |_, cx| drop(this.update(cx, |_, cx| cx.emit(Event::Contact)))).icon(icon::people::outlined::USER),
        ];
        // There is no room below, so it opens above this.
        let at = self.origin(window) + point(px(0.), px(self.size.1 - self.composer.space() + composer::ABOVE - 6.));
        let menu = cx.new(|cx| Popup::menu(at, choices, window, cx));
        cx.emit(Event::Open(menu));
    }

    pub(crate) fn clip_button(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let high = theme.card_high;
        div()
            .id("attach")
            .role(Role::Button)
            .aria_label("Attach")
            .absolute()
            .left(px(4.))
            .bottom(px(4.))
            .size(px(BUTTON))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|style| style)
            .child(surface(BUTTON / 2.6, move |over, _| (if over { high } else { clear(high) }, clear(high))))
            .child(div().relative().child(svg().path(icon::media::outlined::PAPERCLIP).size(px(19.)).text_color(theme.muted)))
            .on_mouse_down(MouseButton::Left, stay)
            .on_click(cx.listener(|this, _, window, cx| this.attach_menu(window, cx)))
    }

    /// What is attached, in a row that scrolls.
    pub(crate) fn strip(&self, theme: Theme, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let composer = &self.composer;
        let shown = composer.strip.get();
        if shown < 0.01 {
            return None;
        }
        let tiles: Vec<_> = composer.attached.iter().map(|it| self.attached(it, theme, cx)).collect();
        let tiles = div()
            .id("attached")
            .role(Role::List)
            .aria_label("Attached")
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .overflow_x_scroll()
            .track_scroll(&composer.scroll)
            .children(tiles);
        let strip = div()
            .absolute()
            .top(px(composer.open.get() * BANNER))
            .left_0()
            .right_0()
            .h(px(STRIP * shown))
            .overflow_hidden()
            .opacity(shown.clamp(0., 1.));
        let row = div().absolute().bottom_0().left(px(10.)).right(px(10.)).h(px(STRIP)).pt(px(6.)).flex().items_center();
        Some(strip.child(row.child(tiles)))
    }

    fn attached(&self, it: &Attached, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let come = it.come.get();
        let (media, id) = (&it.media, it.media.item.clone());
        let picture = self.pictures.get(&media.item);
        let wide = if media.is_picture() { TILE } else { FILE };
        let trims = trim::can_trim(&it.item);
        let inside = match (media.is_picture(), picture) {
            (true, picture) => {
                let image = picture.and_then(|it| Some((it.image.clone()?, it.shown.get().clamp(0., 1.))));
                div().children(image.map(|(image, shown)| {
                    let image = canvas(|_, _, _| (), move |bounds: Bounds<_>, _, window, _| {
                        window.paint_image(bounds, bounds, Default::default(), image.clone(), 0, false).ok();
                    });
                    div().absolute().size_full().opacity(shown).child(image.size_full())
                }))
                .children((media.sort == Sort::Video).then(|| {
                    let mark = trims.then(|| svg().path(icon::media::outlined::SCISSORS).size(px(12.)).text_color(gpui::rgb(0xFFFFFF)));
                    let long = div().absolute().left(px(4.)).bottom(px(4.)).px(px(5.)).text_size(px(10.5)).line_height(px(15.)).text_color(gpui::rgb(0xFFFFFF));
                    long.child(surface(6., |_, _| (bubble::SHADE, clear(bubble::SHADE)))).child(div().relative().flex().items_center().gap(px(3.)).children(mark).child(clock(media.secs)))
                }))
            },
            (false, None) => div(),
            (false, Some(picture)) => {
                let name = div().text_ellipsis_middle().overflow_hidden().whitespace_nowrap().text_size(px(12.5)).line_height(px(17.)).child(media.name.clone());
                let size = div().text_size(px(11.5)).line_height(px(15.)).text_color(theme.muted).child(amount(media.bytes));
                let words = div().flex_1().min_w_0().pr(px(18.)).child(name).child(size);
                div().flex().items_center().gap(px(8.)).pl(px(8.)).child(file_box(media, State::Here, picture, theme.accent)).child(words)
            },
        };
        let cross = canvas(|_, _, _| (), move |bounds, _, window, _| {
            let at = bounds.center() - point(px(4.), px(4.));
            bubble::line(&[(0.5, 0.5), (7.5, 7.5)], 1., at, gpui::rgb(0xFFFFFF), window);
            bubble::line(&[(7.5, 0.5), (0.5, 7.5)], 1., at, gpui::rgb(0xFFFFFF), window);
        });
        let remove = div()
            .id("remove")
            .role(Role::Button)
            .aria_label(format!("Remove {}", media.name))
            .absolute()
            .top(px(4.))
            .right(px(4.))
            .size(px(20.))
            .cursor_pointer()
            .hover(|style| style)
            .child(surface(7., |over, _| (if over { gpui::rgb(0x3A3C40) } else { bubble::SHADE }, clear(bubble::SHADE))))
            .child(cross.absolute().size_full())
            .on_mouse_down(MouseButton::Left, stay)
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.composer.attached.iter_mut().filter(|it| it.media.item == id).for_each(|it| it.gone = true);
                this.look_up(cx);
                cx.notify();
            }));
        let back = theme.card_high;
        let tile = inside.absolute().top(px((1. - come) * 24.)).left_0().w(px(wide)).h(px(TILE));
        let trim = trims.then(|| {
            let id = media.item.clone();
            div()
                .id("trim this")
                .role(Role::Button)
                .aria_label(format!("Trim {}", media.name))
                .absolute()
                .size_full()
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, stay)
                .on_click(cx.listener(move |this, _, window, cx| this.trim(&id, window, cx)))
        });
        let tile = tile.children(trim).child(remove);
        // It makes room before it is there.
        div()
            .id(SharedString::from(hex::encode(&media.item)))
            .role(Role::ListItem)
            .aria_label(format!("{}, {}", media.name, amount(media.bytes)))
            .relative()
            .flex_none()
            .w(px((wide + GAP) * come.max(0.)))
            .h(px(TILE))
            .opacity(come.clamp(0., 1.))
            .child(div().absolute().top(px((1. - come) * 24.)).left_0().w(px(wide)).h(px(TILE)).child(surface(ROUND, move |_, _| (back, clear(back)))))
            .child(tile)
            .into_any_element()
    }

    /// Beside the send button. It lights up when photos go in high quality.
    pub(crate) fn quality_button(&self, theme: Theme, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let label = |quality| match quality {
            Quality::Standard => "Standard quality",
            Quality::High => "High quality",
            Quality::File => "Send as files",
        };
        let composer = &self.composer;
        let [there, high, file] = [&composer.photos, &composer.high, &composer.as_files].map(|it| it.get().clamp(0., 1.));
        let (rest, lit, on) = (theme.muted, theme.text, theme.card);
        let edge = mix(rest, lit, high);
        let mark = div().relative().w(px(25.)).h(px(18.)).flex().items_center().justify_center().text_size(px(10.5)).line_height(px(18.));
        let mark = mark
            .font_weight(gpui::FontWeight::BOLD)
            .text_color(mix(rest, on, high))
            .opacity(1. - file)
            .child(surface(6., move |_, _| (Rgba { a: high, ..edge }, edge)))
            .child(div().relative().child("HD"));
        let files = div().absolute().size_full().flex().items_center().justify_center().opacity(file);
        let files = files.child(svg().path(icon::media::outlined::FILE).size(px(19.)).text_color(lit));
        let over = theme.card_high;
        let button = div()
            .id("quality")
            .role(Role::Button)
            .aria_label(format!("Photo quality: {}", label(composer.quality)))
            .absolute()
            .right(px(4. + 2. * BUTTON + 2.))
            .bottom(px(4. - (1. - there) * 10.))
            .size(px(BUTTON))
            .flex()
            .items_center()
            .justify_center()
            .opacity(there)
            .child(surface(BUTTON / 2.6, move |hovered, _| (if hovered { over } else { clear(over) }, clear(over))))
            .child(mark)
            .child(files);
        (there > 0.01).then(|| {
            button.cursor_pointer().hover(|style| style).on_mouse_down(MouseButton::Left, stay).on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                let choices = [Quality::Standard, Quality::High, Quality::File].map(|quality| {
                    let weak = cx.weak_entity();
                    let choice = Choice::new(label(quality), move |_, cx| {
                        weak.update(cx, |this, cx| {
                            this.composer.quality = quality;
                            quality.remember().ok();
                            cx.notify();
                        })
                        .ok();
                    });
                    if quality == this.composer.quality { choice.icon(icon::actions::outlined::CHECK) } else { choice }
                });
                let above = event.position() - point(px(0.), px(20.));
                let menu = cx.new(|cx| Popup::menu(above, choices.into(), window, cx));
                cx.emit(Event::Open(menu));
            }))
        })
    }

    /// Says that files can be let go of here.
    pub(crate) fn drop_here(&self, theme: Theme) -> Option<impl IntoElement> {
        let shown = self.drop.get();
        let seen = shown.clamp(0., 1.);
        let (accent, card) = (theme.accent, theme.card);
        (shown > 0.01).then(|| {
            let frame = canvas(|_, _, _| (), move |bounds, _, window, _| {
                let frame = Squircle::new(bounds.inset(px(10. + (1. - shown) * 26.)), px(24.));
                frame.fill(Rgba { a: 0.1, ..accent }, window);
                frame.trace(px(2.5), seen, accent, window);
            });
            let clip = svg().path(icon::media::outlined::PAPERCLIP).size(px(22.)).text_color(accent);
            let label = div()
                .relative()
                .top(px((1. - shown) * 30.))
                .px(px(18.))
                .py(px(12.))
                .child(surface(18., move |_, _| (card, clear(card))))
                .child(div().relative().flex().items_center().gap(px(10.)).child(clip).child("Drop to attach"));
            let page = div().absolute().size_full().opacity(seen).bg(Rgba { a: 0.55, ..theme.wallpaper });
            page.child(frame.absolute().size_full()).child(div().absolute().size_full().flex().items_center().justify_center().child(label))
        })
    }
}
