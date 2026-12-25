//! The pictures in view, decoded in the background to the size they are shown at.

use std::collections::HashMap;
use std::io::Write;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

use anyhow::Context as _;
use anyhow::Result;
use anyhow::bail;
use gpui::App;
use gpui::AppContext as _;
use gpui::AsyncApp;
use gpui::Context;
use gpui::Bounds;
use gpui::RenderImage;
use gpui::Task;
use gpui::WeakEntity;
use gpui::Window;
use gpui::point;
use gpui::px;
use gpui::size;
use image::DynamicImage;
use image::Frame;
use image::RgbaImage;
use image::imageops::FilterType;
use pz::api::media::AvifDecoder;
use pz::api::media::get_message_media;
use pz::media::image::DecodedStill;
use pz::media::image::decode_avif_sdr;
use pz::media::image::decode_sdr_still;
use session::outbox;
use ui::Motion;
use ui::Squircle;

use crate::media::Media;
use crate::media::Sort;
use crate::media::State;
use crate::message::Id;

/// What all of them may take before those out of view are let go.
const ROOM: usize = 96 << 20;
/// Larger ones are only shown small, and can be saved.
const LARGEST: u64 = 64 << 20;
/// How long a click counts as an answer from core.
const ASKED: Duration = Duration::from_secs(4);

#[derive(Clone, PartialEq)]
enum Source {
    /// In the database, by chat.
    Message(Id),
    File([u8; 32]),
    Thumb(Arc<[u8]>),
    Local(outbox::Source),
}

/// What to draw: from where, how large in pixels, with which corners.
#[derive(Clone, PartialEq)]
struct Want {
    source: Source,
    size:   (u32, u32),
    radii:  [f32; 4],
}

pub struct Picture {
    want:      Option<Want>,
    pub image: Option<Arc<RenderImage>>,
    /// Below the new one while that comes in.
    pub old:   Option<Arc<RenderImage>>,
    pub shown: Motion,
    /// How much of it is here, for the ring.
    pub far:   Motion,
    /// Whether it still has to be asked for.
    pub away:  Motion,
    asked:     Option<Instant>,
    seen:      u64,
    /// When its image came, and whether more follow.
    came:      u64,
    moves:     bool,
    /// Being read for the first time as this.
    busy:      bool,
    work:      Option<Task<()>>,
}

/// Who shows pictures.
pub trait Shows: Sized + 'static {
    fn pictures(&mut self) -> &mut Pictures;
}

#[derive(Default)]
pub struct Pictures {
    all:  HashMap<Id, Picture>,
    turn: u64,
}

impl Pictures {
    pub fn get(&self, item: &Id) -> Option<&Picture> {
        self.all.get(item)
    }

    /// What it looks like is going on, which a click changes before core does.
    pub fn state(&self, media: &Media, cx: &App) -> State {
        let asked = self.all.get(&media.item).and_then(|it| it.asked);
        let waits = asked.is_some_and(|at| cx.background_executor().now() - at < ASKED);
        if waits && matches!(media.state, State::Away | State::Failed | State::Held) { State::Connecting } else { media.state }
    }

    /// What was shown as `from` is now shown as `to`, until that was read itself.
    pub fn pass(&mut self, from: &Id, to: &Id) {
        if let Some(mut it) = self.all.remove(from) {
            it.want = None;
            (it.work, it.busy) = (None, false);
            it.shown.jump(1.);
            self.all.insert(to.clone(), it);
        }
    }

    pub fn ask(&mut self, item: &Id, cx: &App) {
        if let Some(picture) = self.all.get_mut(item) {
            picture.asked = Some(cx.background_executor().now());
        }
    }

    /// Before those in view are shown with `show`, and `end` after.
    pub fn begin(&mut self) {
        self.turn += 1;
    }

    /// Keeps one that is in view and moves it on. Its size and corners are in pixels of the screen.
    /// Returns whether something still moves.
    pub fn show<T: Shows>(&mut self, chat: &Id, media: &Media, (size, radii): ((u32, u32), [f32; 4]), dt: f32, this: WeakEntity<T>, cx: &mut App) -> bool {
        let state = self.state(media, cx);
        let part = if let State::Coming(part) | State::Preparing(part) = state { part } else { (state == State::Here) as u8 as f32 };
        let away = match state {
            State::Here => false,
            State::Preparing(part) => part > 0. && media.sort == Sort::File,
            _ => media.file.is_some(),
        };
        let away = away as u8 as f32;
        let picture = self.all.entry(media.item.clone()).or_insert_with(|| Picture {
            want: None,
            image: None,
            old: None,
            shown: Motion::new(0., 120., 22.),
            far: Motion::new(part, 90., 19.),
            away: Motion::new(away, 420., 30.),
            asked: None,
            seen: 0,
            came: 0,
            moves: false,
            busy: false,
            work: None,
        });
        picture.seen = self.turn;
        let mut moving = picture.far.step(part, dt) | (state == State::Connecting && !cx.reduce_motion());
        // The ring closes before it goes.
        let goes = away == 0. && part >= 1. && picture.far.get() < 0.97;
        moving |= goes | picture.away.step(if goes { picture.away.get() } else { away }, dt);
        moving |= picture.image.is_some() && picture.shown.step(1., dt);
        if let Some(old) = picture.old.take_if(|_| picture.shown.get() >= 1.) {
            cx.drop_image(old, None);
        }
        let source = match (media.sort, media.file) {
            (Sort::File, _) => return moving,
            (Sort::Photo, _) if let Some(source) = &media.local => Source::Local(source.clone()),
            (Sort::Photo, Some(file)) if media.state == State::Here && media.bytes <= LARGEST => Source::File(file),
            (Sort::Photo, None) if media.state == State::Here => Source::Message(chat.clone()),
            _ => match &media.thumb {
                Some(thumb) => Source::Thumb(thumb.clone()),
                None => return moving,
            },
        };
        let want = Want { source, size, radii };
        let fresh = picture.want.as_ref().is_none_or(|had| had.source != want.source);
        // Another size waits for the one that is being read.
        if picture.want.as_ref() != Some(&want) && (fresh || !picture.busy) {
            picture.busy = true;
            picture.want = Some(want.clone());
            picture.work = Some(read(media.item.clone(), want, media.thumb.clone(), fresh, this, cx));
        }
        moving
    }

    /// Lets go of what isn't in view, the pictures only when they take too much.
    pub fn end(&mut self, window: &mut Window) {
        let turn = self.turn;
        let took = |it: &Arc<RenderImage>| it.as_bytes(0).map_or(0, <[u8]>::len);
        self.all.retain(|_, it| it.seen == turn || it.image.is_some());
        // Nobody sees these move.
        for it in self.all.values_mut().filter(|it| it.seen != turn && it.moves) {
            (it.want, it.work, it.moves, it.busy) = (None, None, false, false);
        }
        let mut all: usize = self.all.values().filter_map(|it| it.image.as_ref()).map(took).sum();
        let mut rest: Vec<_> = self.all.iter().filter(|(_, it)| it.seen != turn).map(|(id, it)| (it.seen, id.clone())).collect();
        rest.sort();
        for (_, id) in rest {
            if all <= ROOM {
                break;
            }
            let Some(gone) = self.all.remove(&id) else { continue };
            for image in [gone.image, gone.old].into_iter().flatten() {
                all = all.saturating_sub(took(&image));
                window.drop_image(image).ok();
            }
        }
    }

    pub fn clear(&mut self, cx: &mut App) {
        for (_, it) in self.all.drain() {
            for image in [it.image, it.old].into_iter().flatten() {
                cx.drop_image(image, None);
            }
        }
    }

    /// `fresh` for another picture, not the same one in another size or its next frame.
    fn put(&mut self, item: &Id, image: RenderImage, fresh: bool, moves: bool, cx: &mut App) {
        let Some(it) = self.all.get_mut(item) else { return };
        (it.came, it.moves, it.busy) = (self.turn, moves, false);
        let before = it.image.replace(Arc::new(image));
        let gone = if fresh {
            it.shown.jump(0.);
            std::mem::replace(&mut it.old, before)
        } else {
            before
        };
        if let Some(gone) = gone {
            cx.drop_image(gone, None);
        }
    }
}

/// An animated picture between two frames.
struct Reel {
    bytes:   Vec<u8>,
    decoder: Arc<AvifDecoder>,
}

fn read<T: Shows>(item: Id, want: Want, thumb: Option<Arc<[u8]>>, mut fresh: bool, this: WeakEntity<T>, cx: &mut App) -> Task<()> {
    let still = cx.reduce_motion();
    cx.spawn(async move |cx: &mut AsyncApp| {
        let mut want = want;
        let mut reel = None;
        loop {
            let drawn = cx.background_spawn({
                let (item, want) = (item.clone(), want.clone());
                async move { draw(&item, &want, reel, still) }
            });
            let (image, next, wait) = match drawn.await {
                Ok(drawn) => drawn,
                Err(_) => match thumb.clone().map(Source::Thumb).filter(|it| *it != want.source) {
                    Some(source) => {
                        (want.source, reel) = (source, None);
                        continue;
                    },
                    None => {
                        let failed = |this: &mut T, _: &mut Context<T>| this.pictures().all.get_mut(&item).map(|it| it.busy = false);
                        return drop(this.update(cx, failed));
                    },
                },
            };
            let put = this.update(cx, |this, cx| {
                this.pictures().put(&item, image, fresh, wait.is_some(), cx);
                cx.notify();
            });
            let Some(wait) = wait.filter(|_| put.is_ok()) else { return };
            (reel, fresh) = (next, false);
            cx.background_executor().timer(wait).await;
            // Behind other windows none of them was drawn.
            let unseen = |this: &mut T, _: &mut Context<T>| {
                let pictures = this.pictures();
                pictures.all.get(&item).is_some_and(|it| it.came == pictures.turn)
            };
            while this.update(cx, unseen).unwrap_or(false) {
                cx.background_executor().timer(Duration::from_millis(250)).await;
            }
        }
    })
}

/// What a message says about a file's size may be wrong.
struct Small(Vec<u8>);

impl Write for Small {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if (self.0.len() + bytes.len()) as u64 > LARGEST {
            return Err(std::io::ErrorKind::FileTooLarge.into());
        }
        self.0.write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

type Drawn = (RenderImage, Option<Reel>, Option<Duration>);

fn draw(item: &Id, want: &Want, reel: Option<Reel>, still: bool) -> Result<Drawn> {
    let bytes = match (reel, &want.source) {
        (Some(reel), _) => {
            if let Some(drawn) = next(&reel, want)? {
                return Ok((drawn.0, Some(reel), Some(drawn.1)));
            }
            reel.bytes
        },
        (_, Source::Thumb(bytes)) => bytes.to_vec(),
        (_, Source::Local(source)) => return Ok((shape(source.pixels(want.size.0.max(want.size.1) * 3)?, want)?, None, None)),
        (_, Source::Message(chat)) => get_message_media(chat.clone(), item.clone())?.and_then(|it| it.blob).context("no picture")?,
        (_, Source::File(file)) => {
            let mut bytes = Small(vec![]);
            pz::transfer::export(file, &mut bytes)?;
            bytes.0
        },
    };
    let moves = !still && is_avif(&bytes) && pz::api::media::inspect_avif(bytes.clone())?.is_some_and(|it| it.animated);
    if !moves {
        return Ok((shape(pixels(&bytes)?, want)?, None, None));
    }
    let reel = Reel { decoder: AvifDecoder::open(bytes.clone())?, bytes };
    let (image, wait) = next(&reel, want)?.context("no frames")?;
    Ok((image, Some(reel), Some(wait)))
}

fn is_avif(bytes: &[u8]) -> bool {
    bytes.get(4..).is_some_and(|it| it.starts_with(b"ftyp"))
}

pub fn pixels(bytes: &[u8]) -> Result<DecodedStill> {
    if is_avif(bytes) { decode_avif_sdr(bytes, u32::MAX) } else { decode_sdr_still(bytes) }
}

fn next(reel: &Reel, want: &Want) -> Result<Option<(RenderImage, Duration)>> {
    let Some(frame) = reel.decoder.next_sdr_frame()? else { return Ok(None) };
    let wait = Duration::from_millis(frame.duration_ms.clamp(20, 10_000).into());
    let still = DecodedStill { rgba: frame.pixels, width: frame.width, height: frame.height };
    Ok(Some((shape(still, want)?, wait)))
}

/// What every graphics card takes.
const WIDEST: f32 = 8192.;

/// Fills the wanted size, and cuts the corners off. Without corners all of it is kept.
fn shape(still: DecodedStill, want: &Want) -> Result<RenderImage> {
    let (wide, tall) = (still.width, still.height);
    let Some(all) = RgbaImage::from_raw(wide, tall, still.rgba).filter(|_| wide > 0 && tall > 0) else { bail!("no pixels") };
    let (w, h) = (want.size.0.max(1), want.size.1.max(1));
    let whole = want.radii == [0.; 4];
    let (across, down) = (wide as f32 / w as f32, tall as f32 / h as f32);
    let scale = if whole { across.max(down) } else { across.min(down) };
    let cut = |all: u32, side: u32| ((side as f32 * scale).round() as u32).clamp(1, all);
    let (cw, ch) = (cut(wide, w), cut(tall, h));
    // A tiny one that is stretched should look soft, not blocky.
    let filter = if scale < 0.5 { FilterType::Gaussian } else { FilterType::Triangle };
    // Through `DynamicImage` this is quick in debug builds too.
    let part = DynamicImage::from(all).crop_imm((wide - cw) / 2, (tall - ch) / 2, cw, ch);
    // One that is smaller and keeps its corners is scaled up while it is painted.
    let (w, h) = if whole {
        let less = scale.max(1.).max(cw.max(ch) as f32 / WIDEST);
        [cw, ch].map(|side| ((side as f32 / less).round() as u32).max(1)).into()
    } else {
        (w, h)
    };
    let mut image = if (w, h) == (cw, ch) { part } else { part.resize_exact(w, h, filter) }.into_rgba8();
    let edge = Squircle::uneven(Bounds::new(point(px(0.), px(0.)), size(px(w as f32), px(h as f32))), want.radii);
    let near = want.radii.iter().fold(0., |a: f32, b| a.max(*b)) * 1.7;
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        pixel.0.swap(0, 2);
        let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
        if near > 0. && fx.min(w as f32 - fx) <= near && fy.min(h as f32 - fy) <= near {
            let inside = (edge.depth(point(px(fx), px(fy))) + 0.5).clamp(0., 1.);
            pixel.0[3] = (pixel.0[3] as f32 * inside) as u8;
        }
    }
    Ok(RenderImage::new([Frame::new(image)]))
}
