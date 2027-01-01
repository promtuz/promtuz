//! Changes a sticker's picture: what is cut off, cut out and written on it.

use std::cell::Cell;
use std::time::Instant;

use anyhow::Context as _;
use anyhow::Result;
use gpui::App;
use gpui::Corners;
use gpui::DismissEvent;
use gpui::FontWeight;
use gpui::PathBuilder;
use gpui::PathStyle;
use gpui::RenderImage;
use gpui::StrokeOptions;
use gpui::checkerboard;
use gpui::fill;
use gpui::rgb;
use gpui::size;
use gpui::svg;
use image::GrayImage;
use image::RgbaImage;
use picture::Edit;
use picture::Guess;
use picture::Kind as Brush;
use picture::Stroke;
use picture::Text;
use picture::View;
use pz::api::media::AvifDecoder;
use pz::api::media::inspect_avif;
use pz::api::stickers::NamedSticker;
use pz::api::stickers::add_to_sticker_tray;
use session::outbox::Source;
use ui::FocusNext;
use ui::FocusPrevious;
use ui::Squircle;
use ui::button;
use ui::clear;
use ui::field;
use ui::focus;
use ui::focused;
use ui::icon;
use ui::mix;
use ui::next_within;
use ui::segments;
use ui::slider;

use super::*;
use crate::trim::FRAMES;
use crate::trim::followed;
use crate::trim::moved;
use crate::trim::strip;
use crate::composer::stay;

const WIDE: f32 = 548.;
const TALL: f32 = 384.;
/// Between the picture and the edge of the stage.
const AROUND: f32 = 22.;
const NEAR: f32 = 14.;
/// The shortest part that stays, in seconds.
const SHORT: f32 = 0.2;
/// All frames of a moving one together, while it is changed.
const MEMORY: f32 = 200e6;
const KEEP: Rgba = Rgba { r: 0.11, g: 0.576, b: 0.96, a: 0.85 };
const REMOVE: Rgba = Rgba { r: 0.94, g: 0.39, b: 0.35, a: 0.85 };
const COLORS: [(&str, [u8; 3]); 6] = [
    ("White", [255, 255, 255]),
    ("Black", [16, 17, 19]),
    ("Yellow", [245, 197, 66]),
    ("Red", [239, 100, 90]),
    ("Blue", [56, 189, 248]),
    ("Green", [84, 196, 120]),
];

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Crop,
    Cut,
    Text,
    Trim,
}

#[derive(Clone, Copy, PartialEq)]
enum Held {
    /// Which sides move, or all of it. Where it was held, and how it was cropped.
    Crop([i8; 2], [f32; 2], [f32; 4]),
    Draw,
    Words([f32; 2], [f32; 2]),
    /// How far from the middle, and how tall the letters were.
    Size(f32, f32),
    /// An end of the part, and how far beside it the pointer took it.
    Trim(usize, f32),
}

/// A sticker's frames, and until when each is shown.
pub struct Frames {
    bytes: Vec<u8>,
    all:   Vec<RgbaImage>,
    ends:  Vec<f32>,
    clear: bool,
}

/// Pictures and how long each shows, in milliseconds.
type Each = Box<dyn Iterator<Item = Result<(RgbaImage, u32)>>>;

fn each(bytes: &[u8]) -> Result<Each> {
    if !inspect_avif(bytes.to_vec())?.is_some_and(|it| it.animated) {
        let still = pictures::pixels(bytes)?;
        let image = RgbaImage::from_raw(still.width, still.height, still.rgba).context("no pixels")?;
        return Ok(Box::new(std::iter::once(Ok((image, 0)))));
    }
    let decoder = AvifDecoder::open(bytes.to_vec())?;
    Ok(Box::new(std::iter::from_fn(move || match decoder.next_sdr_frame() {
        Ok(frame) => frame.map(|it| Ok((RgbaImage::from_raw(it.width, it.height, it.pixels).context("no pixels")?, it.duration_ms.max(20)))),
        Err(error) => Some(Err(error.into())),
    })))
}

impl Frames {
    /// Blocks.
    pub fn read(bytes: Vec<u8>) -> Result<Self> {
        let count = inspect_avif(bytes.clone())?.map_or(1, |it| it.frame_count.max(1));
        let most = (MEMORY / 4. / count as f32).sqrt();
        let (mut all, mut ends) = (vec![], vec![]);
        for frame in each(&bytes)? {
            let (frame, ms) = frame?;
            let less = most / frame.width().max(frame.height()) as f32;
            let side = |it: u32| ((it as f32 * less) as u32).max(1);
            all.push(if less < 1. { image::imageops::thumbnail(&frame, side(frame.width()), side(frame.height())) } else { frame });
            ends.push(ends.last().unwrap_or(&0.) + ms as f32 / 1000.);
        }
        let first = all.first().context("no frames")?;
        let clear = first.pixels().filter(|it| it.0[3] < 250).count() > first.len() / 400;
        Ok(Self { bytes, all, ends, clear })
    }

    fn long(&self) -> f32 {
        if self.all.len() > 1 { self.ends[self.ends.len() - 1] } else { 0. }
    }

    fn view(&self, edit: &Edit, spin: f32) -> View {
        View::new(edit, self.all[0].dimensions(), self.clear, spin)
    }

    /// Blocks.
    fn save(&self, edit: &Edit, made: &mut Made) -> Result<Vec<u8>> {
        made.follow(self, edit);
        let apply = |frame: &RgbaImage| {
            edit.apply(&View::new(edit, frame.dimensions(), self.clear, 0.), frame, made.kept.as_ref(), made.words.as_ref())
        };
        if self.all.len() == 1 {
            return picture::png(1, std::iter::once(Ok((apply(&self.all[0]), 0))));
        }
        let mut from = 0.;
        let part: Vec<u32> = self.ends.iter().map(|&end| {
            let stays = end.min(edit.part[1]) - std::mem::replace(&mut from, end).max(edit.part[0]);
            (stays * 1000.).round().max(0.) as u32
        }).collect();
        let frames = each(&self.bytes)?.zip(part.iter()).filter(|(_, ms)| **ms >= 10).map(|(frame, ms)| Ok((apply(&frame?.0), *ms)));
        picture::png(part.iter().filter(|ms| **ms >= 10).count(), frames)
    }
}

/// What takes longer to make, and what for.
#[derive(Default)]
struct Made {
    guess: Option<Guess>,
    rough: Option<(Vec<Stroke>, GrayImage)>,
    kept:  Option<GrayImage>,
    of:    Option<(bool, Arc<Vec<Stroke>>)>,
    words: Option<RgbaImage>,
    text:  Option<(String, [u8; 3])>,
}

impl Made {
    fn follow(&mut self, frames: &Frames, edit: &Edit) {
        let of = (edit.cut, edit.strokes.clone());
        if self.of.as_ref() != Some(&of) {
            self.kept = self.cut(&frames.all[0], edit);
            self.of = Some(of);
        }
        let text = edit.text.as_ref().map(|it| (it.words.clone(), it.color));
        if self.text != text {
            self.words = text.as_ref().and_then(|(words, color)| picture::words(words, *color));
            self.text = text;
        }
    }

    fn cut(&mut self, picture: &RgbaImage, edit: &Edit) -> Option<GrayImage> {
        if !edit.cut && edit.strokes.is_empty() {
            return None;
        }
        let strokes: Vec<_> = edit.strokes.iter().filter(|it| it.is_rough()).cloned().collect();
        let mut kept = GrayImage::from_pixel(picture.width(), picture.height(), image::Luma([255]));
        if edit.cut || !strokes.is_empty() {
            if self.guess.is_none() {
                self.guess = Guess::new(picture).inspect_err(|error| log::warn!("STICKERS: no background found: {error:#}")).ok();
            }
            if let Some(guess) = &self.guess {
                if self.rough.as_ref().is_none_or(|it| it.0 != strokes) {
                    self.rough = Some((strokes.clone(), picture::rough(guess, &strokes, picture.dimensions())));
                }
                kept = self.rough.as_ref()?.1.clone();
            }
        }
        edit.strokes.iter().skip_while(|it| it.is_rough()).for_each(|it| picture::paint(&mut kept, it));
        Some(kept)
    }
}

pub struct Editor {
    sticker: NamedSticker,
    frames:  Arc<Frames>,
    edit:    Edit,
    /// What it was before each change, and what the last one was.
    before:  Vec<Edit>,
    last:    &'static str,
    tab:     Tab,
    brush:   usize,
    wide:    f32,
    /// What is being drawn, or was and isn't followed yet.
    drawn:   Option<Stroke>,
    write:   Entity<TextField>,
    /// Its text is made as wide as fits, until someone sets how tall it is.
    fits:    bool,
    held:    Option<Held>,
    pointer: Option<Point<Pixels>>,
    /// It plays, and where it is.
    on:      bool,
    at:      f32,
    frame:   usize,
    strip:   Vec<Arc<RenderImage>>,
    made:    Option<Made>,
    stale:   bool,
    saving:  bool,
    failed:  bool,
    image:   Option<Arc<RenderImage>>,
    /// Seen until the new one is all there.
    old:     Option<Arc<RenderImage>>,
    /// The turned picture's shape, and what it shows of the strokes, as they were drawn last.
    view:    View,
    shown:   (bool, usize),
    words:   Option<Arc<RenderImage>>,
    fade:    Motion,
    spin:    Motion,
    flip:    Motion,
    zoom:    Motion,
    stage:   Rc<Cell<Bounds<Pixels>>>,
    line:    Rc<Cell<Bounds<Pixels>>>,
    ends:    [FocusHandle; 2],
    focus:   FocusHandle,
    around:  FocusHandle,
    buttons: [FocusHandle; 2],
    tick: Option<Instant>,
    work:    Option<Task<()>>,
}

impl EventEmitter<DismissEvent> for Editor {}
/// The sticker with its new picture.
impl EventEmitter<NamedSticker> for Editor {}

impl gpui::Focusable for Editor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// The middle part between two.
fn between(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    [0, 1, 2, 3].map(|i| a[i] + (b[i] - a[i]) * t)
}

/// A crop with some sides moved, or all of it. It stays inside, and `least` wide and tall.
fn cropped(was: [f32; 4], sides: [i8; 2], by: [f32; 2], least: [f32; 2]) -> [f32; 4] {
    let mut to = was;
    for i in 0..2 {
        let (low, high, by) = (was[i], was[i + 2], by[i]);
        let least = least[i].min(high - low);
        match sides {
            [0, 0] => {
                let by = by.clamp(-low, 1. - high);
                (to[i], to[i + 2]) = (low + by, high + by);
            },
            _ if sides[i] < 0 => to[i] = (low + by).clamp(0., high - least),
            _ if sides[i] > 0 => to[i + 2] = (high + by).clamp(low + least, 1.),
            _ => {},
        }
    }
    to
}

impl Editor {
    pub fn new(sticker: NamedSticker, frames: Frames, window: &mut Frame, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| {
            let all = [this.image.take(), this.old.take(), this.words.take()].into_iter().flatten().chain(this.strip.drain(..));
            all.for_each(|it| cx.drop_image(it, None));
        })
        .detach();
        let write = cx.new(|cx| TextField::new("Write something", 60, window, cx));
        cx.observe(&write, |this, write, cx| {
            let words = write.read(cx).text().to_string();
            this.say(words, cx);
        })
        .detach();
        cx.subscribe_in(&write, window, |this, _, event, window, cx| if matches!(event, FieldEvent::Cancel) { this.focus.focus(window, cx) }).detach();
        let (frames, edit) = (Arc::new(frames), Edit::new(0.));
        let edit = Edit { part: [0., frames.long()], ..edit };
        let handle = |cx: &mut Context<Self>| cx.focus_handle().tab_stop(true);
        let mut this = Self {
            sticker,
            view: frames.view(&edit, 0.),
            edit,
            before: vec![],
            last: "",
            tab: Tab::Crop,
            brush: 0,
            wide: 0.3,
            drawn: None,
            write,
            fits: true,
            held: None,
            pointer: None,
            on: frames.all.len() > 1 && !cx.reduce_motion(),
            at: 0.,
            frame: 0,
            strip: vec![],
            made: Some(Made::default()),
            stale: true,
            saving: false,
            failed: false,
            image: None,
            old: None,
            shown: (false, 0),
            words: None,
            fade: Motion::smooth(0., 0.35),
            spin: Motion::smooth(0., 0.35),
            flip: Motion::smooth(1., 0.35),
            zoom: Motion::smooth(0., 0.35),
            stage: Rc::default(),
            line: Rc::default(),
            ends: [handle(cx), handle(cx)],
            focus: handle(cx),
            around: cx.focus_handle(),
            buttons: [handle(cx), handle(cx)],
            tick: None,
            work: None,
            frames,
        };
        if this.frames.all.len() > 1 {
            let (frames, side) = (this.frames.clone(), (crate::trim::STRIP * window.scale_factor()) as u32);
            let strip = cx.background_spawn(async move {
                let at = |i: usize| (i * 2 + 1) * frames.all.len() / (FRAMES * 2);
                (0..FRAMES).filter_map(|i| ui::cut(frames.all[at(i)].clone(), (side, side), [0.; 4])).map(Arc::new).collect()
            });
            cx.spawn(async move |this, cx| {
                let strip = strip.await;
                this.update(cx, |this, cx| {
                    this.strip = strip;
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        this.work(cx);
        this
    }

    /// Call it before a change. Changes of the same kind in a row are undone at once.
    fn note(&mut self, what: &'static str) {
        if what.is_empty() || self.last != what {
            self.before.push(self.edit.clone());
        }
        (self.last, self.failed) = (what, false);
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let Some(edit) = self.before.pop() else { return };
        (self.edit, self.last, self.held, self.drawn) = (edit, "", None, None);
        let words = self.edit.text.as_ref().map_or_else(String::new, |it| it.words.clone());
        if *self.write.read(cx).text() != *words {
            self.write.update(cx, |write, cx| write.set_text(words.into(), cx));
        }
        self.redraw(cx);
    }

    fn redraw(&mut self, cx: &mut Context<Self>) {
        self.stale = true;
        self.work(cx);
        cx.notify();
    }

    /// Draws what changed, or saves it. One after the other, so that it can't fall behind.
    fn work(&mut self, cx: &mut Context<Self>) {
        let Some(mut made) = (self.saving || self.stale).then(|| self.made.take()).flatten() else { return };
        let (frames, mut edit) = (self.frames.clone(), self.edit.clone());
        if self.saving {
            let sticker = self.sticker.clone();
            let work = cx.background_spawn(async move {
                let made_of = frames.save(&edit, &mut made).and_then(|png| outbox::sticker(&Source::Bytes(png.into()), true));
                (made, made_of)
            });
            self.work = Some(cx.spawn(async move |this, cx| {
                let (made, sticker_of) = work.await;
                // Only now, so that nothing is left of one that was closed.
                let kept = match sticker_of {
                    Ok(it) => cx.background_spawn(async move { Ok(add_to_sticker_tray(it, sticker.name, sticker.emoji)?) }).await,
                    Err(error) => Err(error),
                };
                this.update(cx, |this, cx| {
                    this.made = Some(made);
                    this.saving = false;
                    match kept {
                        Ok(sticker) => {
                            cx.emit(sticker);
                            cx.emit(DismissEvent);
                        },
                        Err(error) => {
                            log::warn!("STICKERS: couldn't change a picture: {error:#}");
                            // Words may have been written meanwhile, and none of it was drawn.
                            if let Some(made) = &mut this.made {
                                made.text = None;
                            }
                            this.say(this.write.read(cx).text().to_string(), cx);
                            this.redraw(cx);
                            this.failed = true;
                        },
                    }
                    cx.notify();
                })
                .ok();
            }));
            return;
        }
        self.stale = false;
        if let Some(stroke) = self.drawn.clone().filter(|it| !it.is_rough()) {
            Arc::make_mut(&mut edit.strokes).push(stroke);
        }
        let (frame, spin) = (self.frame, self.spin.get());
        let work = cx.background_spawn(async move {
            let text = made.text.clone();
            made.follow(&frames, &edit);
            let view = frames.view(&edit, spin);
            let image = view.draw(&frames.all[frame], made.kept.as_ref());
            let size = image.dimensions();
            let words = (made.text != text).then(|| made.words.clone().and_then(|it| { let size = it.dimensions(); ui::cut(it, size, [0.; 4]) }));
            (made, view, ui::cut(image, size, [0.; 4]), words, (edit.cut, edit.strokes.len()))
        });
        self.work = Some(cx.spawn(async move |this, cx| {
            let (made, view, image, words, shown) = work.await;
            this.update(cx, |this, cx| {
                this.made = Some(made);
                if let Some(words) = words {
                    if let Some(old) = std::mem::replace(&mut this.words, words.map(Arc::new)) {
                        cx.drop_image(old, None);
                    }
                    this.fit();
                }
                if let Some(image) = image {
                    this.put(Arc::new(image), view, shown, cx);
                }
                this.work(cx);
                cx.notify();
            })
            .ok();
        }));
    }

    fn put(&mut self, image: Arc<RenderImage>, view: View, shown: (bool, usize), cx: &mut Context<Self>) {
        let before = self.image.replace(image);
        // What was erased exactly is gone as the pointer moves.
        let soft = shown != self.shown && !(self.held == Some(Held::Draw) || self.edit.strokes.last().is_some_and(|it| !it.is_rough()));
        if soft && self.old.is_none() {
            self.old = before;
            self.fade.jump(0.);
        } else if let Some(before) = before.filter(|it| self.old.as_ref().is_none_or(|old| !Arc::ptr_eq(old, it))) {
            cx.drop_image(before, None);
        }
        (self.view, self.shown) = (view, shown);
        if self.held != Some(Held::Draw) && self.old.is_none() {
            self.drawn = None;
        }
    }

    /// The old one was seen for long enough.
    fn settle(&mut self, cx: &mut Context<Self>) {
        self.drawn = self.drawn.take().filter(|_| self.held == Some(Held::Draw) || self.shown.1 < self.edit.strokes.len());
        if let Some(old) = self.old.take().filter(|old| self.image.as_ref().is_none_or(|it| !Arc::ptr_eq(old, it))) {
            cx.drop_image(old, None);
        }
    }

    fn say(&mut self, mut words: String, cx: &mut Context<Self>) {
        if words.trim().is_empty() {
            words.clear();
        }
        if words == self.edit.text.as_ref().map_or("", |it| &it.words) || self.saving {
            return;
        }
        self.note(if words.is_empty() { "" } else { "text" });
        if words.is_empty() {
            (self.edit.text, self.fits) = (None, true);
        } else if let Some(text) = &mut self.edit.text {
            text.words = words;
        } else {
            let [left, top, right, bottom] = self.edit.crop;
            let at = [(left + right) / 2., bottom - (bottom - top) * 0.12];
            self.edit.text = Some(Text { words, color: COLORS[0].1, at, tall: 0.14 });
        }
        self.redraw(cx);
    }

    /// Makes what was written small enough for the picture.
    fn fit(&mut self) {
        let (size, [left, _, right, _]) = (self.frames.view(&self.edit, 0.).size, self.edit.crop);
        let (Some(text), Some(words)) = (self.edit.text.as_mut().filter(|_| self.fits), &self.words) else { return };
        let wide = i32::from(words.size(0).width) as f32 / picture::SIZE;
        text.tall = ((right - left) * size[0] * 0.92 / wide / size[0].max(size[1])).min(0.14);
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if self.edit == (Edit { part: [0., self.frames.long()], ..Edit::new(0.) }) {
            return cx.emit(DismissEvent);
        }
        if !self.saving {
            (self.saving, self.failed, self.held) = (true, false, None);
            self.work(cx);
            cx.notify();
        }
    }

    fn open(&mut self, tab: Tab, cx: &mut Context<Self>) {
        (self.tab, self.last) = (tab, "");
        self.on = self.on || (tab != Tab::Trim && self.frames.all.len() > 1 && !cx.reduce_motion());
        cx.notify();
    }

    /// Where the whole turned picture is, and how large one of its pixels.
    fn place(&self) -> (Bounds<Pixels>, f32) {
        let (stage, t) = (self.stage.get(), self.zoom.get());
        let [left, top, right, bottom] = between([0., 0., 1., 1.], self.edit.crop, t);
        let [wide, tall] = self.view.size;
        let room = [stage.size.width, stage.size.height].map(|it| f32::from(it) - 2. * AROUND);
        let scale = (room[0] / ((right - left) * wide)).min(room[1] / ((bottom - top) * tall)).max(0.01);
        let size = size(px(wide * scale), px(tall * scale));
        let middle = point(size.width * ((left + right) / 2.), size.height * ((top + bottom) / 2.));
        (Bounds::new(stage.center() - middle, size), scale)
    }

    fn part(&self, at: Point<Pixels>) -> [f32; 2] {
        let (whole, _) = self.place();
        [(at.x - whole.left()) / whole.size.width, (at.y - whole.top()) / whole.size.height]
    }

    /// Around what is written, on the screen.
    fn written(&self) -> Option<Bounds<Pixels>> {
        let (text, words, (whole, scale)) = (self.edit.text.as_ref()?, self.words.as_ref()?, self.place());
        let scale = text.tall * self.view.size[0].max(self.view.size[1]) * scale / picture::SIZE;
        // It goes around with the picture, upright.
        let (sin, cos) = self.spin.get().to_radians().sin_cos();
        let size_ = self.frames.view(&self.edit, 0.).size;
        let (x, y) = ((text.at[0] - 0.5) * size_[0] * self.flip.get(), (text.at[1] - 0.5) * size_[1]);
        let one = f32::from(whole.size.width) / self.view.size[0];
        let middle = whole.center() + point(px((x * cos - y * sin) * one), px((x * sin + y * cos) * one));
        let own = words.size(0).map(|it| px(i32::from(it) as f32 * scale));
        Some(Bounds::centered_at(middle, own))
    }

    /// The sides of the crop near this place, or none of them inside it.
    fn sides(&self, at: Point<Pixels>) -> Option<[i8; 2]> {
        let (whole, _) = self.place();
        let [left, top, right, bottom] = self.edit.crop;
        let side = |at: Pixels, from: Pixels, long: Pixels, low: f32, high: f32| {
            let (low, high) = (f32::from(at - from - long * low), f32::from(at - from - long * high));
            (low > -NEAR && high < NEAR).then(|| if high.abs() < NEAR && high.abs() <= low.abs() { 1 } else if low.abs() < NEAR { -1 } else { 0 })
        };
        Some([side(at.x, whole.left(), whole.size.width, left, right)?, side(at.y, whole.top(), whole.size.height, top, bottom)?])
    }

    fn grab(&mut self, event: &MouseDownEvent, window: &mut Frame, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        self.focus.focus(window, cx);
        let at = self.part(event.position);
        self.last = "";
        match self.tab {
            Tab::Crop => self.held = self.sides(event.position).map(|sides| Held::Crop(sides, at, self.edit.crop)),
            Tab::Cut => {
                let kind = match self.brush {
                    0 => Brush::Keep,
                    1 => Brush::Remove,
                    _ if event.modifiers.alt => Brush::Restore,
                    _ => Brush::Erase,
                };
                // As wide as it looks, however much of the picture is seen.
                let wide = self.ring() / self.place().1 / self.view.zoom / self.view.size[0].max(self.view.size[1]);
                (self.held, self.drawn) = (Some(Held::Draw), Some(Stroke { kind, wide, line: vec![self.view.back(at)] }));
                if kind == Brush::Erase || kind == Brush::Restore {
                    self.redraw(cx);
                }
            },
            Tab::Text => {
                let (Some(bounds), Some(text)) = (self.written(), &self.edit.text) else {
                    return self.write.focus_handle(cx).focus(window, cx);
                };
                let (corner, middle) = (event.position - bounds.bottom_right(), event.position - bounds.center());
                if f32::from(corner.x).hypot(corner.y.into()) < NEAR {
                    self.held = Some(Held::Size(f32::from(middle.x).hypot(middle.y.into()).max(1.), text.tall));
                } else if bounds.contains(&event.position) {
                    self.held = Some(Held::Words(at, text.at));
                }
            },
            Tab::Trim => self.on = !self.on,
        }
        cx.notify();
    }

    fn drag(&mut self, to: Point<Pixels>, cx: &mut Context<Self>) {
        let (Some(held), at) = (self.held, self.part(to)) else { return };
        self.pointer = Some(to);
        match held {
            Held::Crop(sides, from, was) => {
                let least = self.view.size.map(|it| 32. / it);
                self.note("crop");
                self.edit.crop = cropped(was, sides, [at[0] - from[0], at[1] - from[1]], least);
            },
            Held::Draw => {
                let at = self.view.back(at);
                let Some(stroke) = &mut self.drawn else { return };
                if stroke.line.last().is_none_or(|last| (last[0] - at[0]).hypot(last[1] - at[1]) > 0.004) {
                    stroke.line.push(at);
                    if !stroke.is_rough() {
                        self.stale = true;
                        self.work(cx);
                    }
                }
            },
            Held::Words(from, was) => {
                self.note("move");
                if let Some(text) = &mut self.edit.text {
                    text.at = [0, 1].map(|i| (was[i] + at[i] - from[i]).clamp(0., 1.));
                }
            },
            Held::Size(from, was) => {
                let Some(bounds) = self.written() else { return };
                let far = to - bounds.center();
                self.note("size");
                self.fits = false;
                if let Some(text) = &mut self.edit.text {
                    text.tall = (was * f32::from(far.x).hypot(far.y.into()) / from).clamp(0.03, 0.8);
                }
            },
            Held::Trim(end, beside) => {
                let line = self.line.get();
                let to = (f32::from(to.x - line.left()) - beside) / f32::from(line.size.width).max(1.) * self.frames.long();
                self.cut_short(end, to, cx);
            },
        }
        cx.notify();
    }

    fn let_go(&mut self, cx: &mut Context<Self>) {
        let Some(held) = self.held.take() else { return };
        if held == Held::Draw && let Some(stroke) = self.drawn.clone() {
            self.note("");
            self.edit.cut |= stroke.is_rough();
            Arc::make_mut(&mut self.edit.strokes).push(stroke.clone());
            // An exact one is seen already.
            if !stroke.is_rough() {
                self.drawn = None;
            }
            self.redraw(cx);
        }
        self.last = "";
        cx.notify();
    }

    fn cut_short(&mut self, end: usize, to: f32, cx: &mut Context<Self>) {
        self.note("trim");
        self.on = false;
        self.edit.part = moved(self.edit.part, end, to, self.frames.long(), SHORT);
        // The last moment of it is the frame before.
        self.seek(self.edit.part[end] - if end == 1 { 0.01 } else { 0. }, cx);
    }

    fn seek(&mut self, to: f32, cx: &mut Context<Self>) {
        self.at = to;
        let frame = self.frames.ends.iter().position(|end| *end > to).unwrap_or(self.frames.all.len() - 1);
        if frame != self.frame {
            self.frame = frame;
            self.redraw(cx);
        }
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Frame, cx: &mut Context<Self>) {
        let held = event.keystroke.modifiers;
        let by = if held.shift { 0.05 } else { 0.01 };
        let way = match &*event.keystroke.key {
            "left" => [-by, 0.],
            "right" => [by, 0.],
            "up" => [0., -by],
            "down" => [0., by],
            "escape" if self.held.is_some() => {
                (self.held, self.drawn) = (None, None);
                self.redraw(cx);
                return cx.stop_propagation();
            },
            "escape" => {
                cx.emit(DismissEvent);
                return cx.stop_propagation();
            },
            "z" if held.secondary(cx) && !held.shift => {
                self.undo(cx);
                return cx.stop_propagation();
            },
            "space" if self.focus.is_focused(window) && self.tab == Tab::Trim => {
                self.on = !self.on;
                cx.notify();
                return cx.stop_propagation();
            },
            _ => return,
        };
        if self.saving {
            return;
        }
        if let Some(end) = self.ends.iter().position(|it| it.is_focused(window)) {
            self.cut_short(end, self.edit.part[end] + way[0] * 10., cx);
        } else if !self.focus.is_focused(window) {
            return;
        } else if self.tab == Tab::Crop {
            // With Alt the lower right corner moves.
            self.note("crop");
            let least = self.view.size.map(|it| 32. / it);
            self.edit.crop = cropped(self.edit.crop, if held.alt { [1, 1] } else { [0, 0] }, way, least);
        } else if self.tab == Tab::Text && self.edit.text.is_some() {
            self.note("move");
            if let Some(text) = &mut self.edit.text {
                text.at = [0, 1].map(|i| (text.at[i] + way[i]).clamp(0., 1.));
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// How wide the brush is on the screen.
    fn ring(&self) -> f32 {
        6. + 60. * self.wide
    }

    fn step(&mut self, cx: &mut Context<Self>, window: &Frame) {
        let dt = frame_time(self.tick, cx);
        let was = self.spin.get();
        let spins = self.spin.step(0., dt);
        if self.spin.get() != was {
            self.stale = true;
            self.work(cx);
        }
        let fades = self.fade.step(1., dt);
        let flips = self.flip.step(1., dt);
        if self.old.is_some() && !fades && !flips {
            self.settle(cx);
        }
        let zooms = self.zoom.step((self.tab != Tab::Crop) as u8 as f32, dt);
        let plays = self.on && !matches!(self.held, Some(Held::Trim(..)));
        if plays {
            // It goes on with less motion too, where no time passes by frames.
            let to = self.at + self.tick.map_or(0., |it| (cx.background_executor().now() - it).as_secs_f32().min(0.05));
            let [from, end] = self.edit.part;
            self.seek(if to >= end || to < from { from } else { to }, cx);
        }
        let moving = spins | fades | flips | zooms | plays;
        self.tick = moving.then(|| cx.background_executor().now());
        if moving {
            window.request_animation_frame();
        }
    }
}

mod draw;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crop_stays_inside() {
        let was = [0.2, 0.2, 0.6, 0.6];
        let near = |a: [f32; 4], b: [f32; 4]| assert!((0..4).all(|i| (a[i] - b[i]).abs() < 1e-5), "{a:?}");
        near(cropped(was, [0, 0], [0.9, -0.9], [0.1; 2]), [0.6, 0., 1., 0.4]);
        near(cropped(was, [-1, 1], [0.9, 0.9], [0.1; 2]), [0.5, 0.2, 0.6, 1.]);
        near(cropped(was, [0, -1], [0.3, 0.1], [0.1; 2]), [0.2, 0.3, 0.6, 0.6]);
    }
}
