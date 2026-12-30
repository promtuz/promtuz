//! Gets photos and files ready to send after their messages were saved, a few at a time.

use std::collections::HashMap;
use std::fs::File;
use std::io::Cursor;
use std::io::Read;
use std::io::Seek;
use std::io::SeekFrom;
use std::panic::AssertUnwindSafe;
use std::panic::catch_unwind;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::time::Duration;

use anyhow::Context as _;
use anyhow::Result;
use anyhow::bail;
use anyhow::ensure;
use async_channel::Sender;
use image::ImageDecoder as _;
use image::ImageReader;
pub use image::RgbaImage;
use image::metadata::Orientation;
use platform::VideoPlan;
use pz::api::media::DecodedImageFrameRecord;
use pz::api::media::ImageFrameRequestRecord;
use pz::api::media::ImageProbeRecord;
use pz::api::media::MediaImport;
use pz::api::media::MediaSourceAdapter;
use pz::api::media::StickerArtifact;
use pz::api::media::TimeRangeRecord;
use pz::api::media::VideoAudioProbeRecord;
use pz::api::media::VideoFrameRequestRecord;
use pz::api::media::VideoProbeRecord;
use pz::api::media::VideoRenderReportRecord;
use pz::api::media::VideoRenderRequestRecord;
use pz::api::media::encode_poster;
use pz::api::media::inspect_avif;
use pz::api::privacy::private_conversation_ids;
use pz::api::staging::PreparingRecord;
use pz::api::staging::begin_preparing;
use pz::api::staging::cancel_preparing;
use pz::api::staging::discard_staged;
use pz::api::staging::fail_preparing;
use pz::api::staging::finish_preparing;
use pz::api::staging::resumable_preparing;
use pz::api::staging::staged_items;
use pz::media::MediaRequest;
use pz::media::ImageCropRecord;
use pz::media::image::DecodedStill;
use pz::media::image::crop_still;
use pz::media::image::decode_avif_sdr;
use pz::media::image::decode_sdr_still;
use pz::media::image::prepare_image;
use pz::platform::CoreError;

use crate::folder::data_dir;

type Id = Vec<u8>;

const LANES: usize = 3;
/// How many go into one message.
const ALBUM: usize = 10;
/// What core takes as a photo. Larger ones go as files.
const LARGEST: u64 = 100 << 20;
const PIXELS: u64 = 32_000_000;
/// As large as core makes one in high quality.
const EDGE: u32 = 4096;

#[derive(Clone, PartialEq, Debug)]
pub enum Source {
    Path(PathBuf),
    /// Pasted. It is never written to disk unsealed, so it doesn't outlive the app.
    Bytes(Arc<[u8]>),
}

/// As core counts them.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Quality {
    Standard,
    High,
    File,
}

impl Quality {
    pub fn preferred() -> Self {
        match pz::sync::app_prefs::get("send_quality").as_deref() {
            Some("HD") => Self::High,
            Some("Original") => Self::File,
            _ => Self::Standard,
        }
    }

    pub fn remember(self) -> Result<(), CoreError> {
        let value = match self {
            Self::Standard => "Standard",
            Self::High => "HD",
            Self::File => "Original",
        };
        Ok(pz::sync::app_prefs::set("send_quality", value)?)
    }
}

#[derive(Clone)]
pub struct Item {
    pub source:  Source,
    pub name:    String,
    pub mime:    String,
    pub bytes:   u64,
    /// `None` when it can't be shown.
    pub size:    Option<(u32, u32)>,
    /// A video's length in milliseconds, and a small picture of it.
    pub ms:      u32,
    pub thumb:   Option<Vec<u8>>,
    pub quality: Quality,
    /// Only this part of a video goes, in milliseconds.
    pub cut:     Option<(u32, u32)>,
}

/// One that is being prepared.
#[derive(Clone)]
pub struct Out {
    pub source: Source,
    /// How much of a file was read.
    pub part:   f32,
}

struct Job {
    chat: Id,
    id:   Id,
    item: Item,
}

static OUT: Mutex<Option<HashMap<Id, Out>>> = Mutex::new(None);
static QUEUE: LazyLock<Sender<Job>> = LazyLock::new(|| {
    let (queue, todo) = async_channel::unbounded();
    for _ in 0..LANES {
        let todo = todo.clone();
        std::thread::spawn(move || {
            while let Ok(job) = todo.recv_blocking() {
                run(job);
            }
        });
    }
    queue
});

fn out() -> MutexGuard<'static, Option<HashMap<Id, Out>>> {
    let mut out = OUT.lock().unwrap_or_else(|it| it.into_inner());
    out.get_or_insert_default();
    out
}

/// Ours that isn't ready yet, or couldn't be made ready.
pub fn get(id: &Id) -> Option<Out> {
    out().as_ref()?.get(id).cloned()
}

impl Source {
    fn read(&self) -> Result<Arc<[u8]>> {
        match self {
            Self::Bytes(bytes) => Ok(bytes.clone()),
            Self::Path(path) => {
                let mut bytes = vec![];
                File::open(path)?.take(LARGEST + 1).read_to_end(&mut bytes)?;
                ensure!(bytes.len() as u64 <= LARGEST, "This photo is too large");
                Ok(bytes.into())
            },
        }
    }

    /// Only for the person's own pictures: the system may help to read them.
    pub fn pixels(&self, edge: u32) -> Result<DecodedStill> {
        let bytes = self.read()?;
        if let Ok(still) = decode_avif_sdr(&bytes, edge).or_else(|_| decode_sdr_still(&bytes)) {
            return Ok(still);
        }
        let (rgba, width, height) = platform::photo_pixels(&bytes, edge).context("This photo can’t be read")?;
        Ok(DecodedStill { rgba, width, height })
    }
}

/// Upright.
fn size(bytes: &[u8]) -> Option<(u32, u32)> {
    if let Ok(Some(it)) = inspect_avif(bytes.to_vec()) {
        return Some((it.width, it.height));
    }
    let known = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?.into_decoder().ok().map(|mut it| {
        let (wide, tall) = it.dimensions();
        use Orientation::*;
        let turned = matches!(it.orientation(), Ok(Rotate90 | Rotate270 | Rotate90FlipH | Rotate270FlipH));
        if turned { (tall, wide) } else { (wide, tall) }
    });
    known.or_else(|| platform::photo_size(bytes))
}

impl Item {
    /// Looks at it, which takes a moment for a large one.
    pub fn new(source: Source, name: String) -> Result<Self> {
        let bytes = match &source {
            Source::Bytes(bytes) => bytes.len() as u64,
            Source::Path(path) => {
                let about = path.metadata()?;
                ensure!(!about.is_dir(), "Folders can’t be sent. Compress it first.");
                ensure!(about.is_file(), "This isn’t a file.");
                File::open(path)?;
                about.len()
            },
        };
        ensure!(bytes > 0, "This file is empty.");
        let mime = mime_guess::from_path(&name).first_or_octet_stream().essence_str().to_string();
        let photo = mime.starts_with("image/") && bytes <= LARGEST;
        let size = if photo { size(&source.read()?) } else { None };
        let mut this = Self { source, name, mime, bytes, size, ms: 0, thumb: None, quality: Quality::preferred(), cut: None };
        if let (true, Source::Path(path)) = (this.mime.starts_with("video/"), &this.source)
            && let Some(look) = platform::look_at_video(path)
            && let Some((rgba, wide, tall)) = platform::video_pixels(path, 0., 320)
        {
            this.size = Some((look.width as u32, look.height as u32));
            this.ms = (look.seconds * 1000.) as u32;
            this.thumb = encode_poster(rgba, wide, tall).ok();
        }
        Ok(this)
    }

    /// How long what goes is.
    pub fn long(&self) -> u32 {
        self.cut.map_or(self.ms, |(from, to)| to - from)
    }

    /// Keeps that part of it, and shows how it starts. Blocks.
    pub fn cut(&mut self, cut: Option<(u32, u32)>) {
        self.cut = cut;
        if let Source::Path(path) = &self.source
            && let Some((rgba, wide, tall)) = platform::video_pixels(path, cut.map_or(0., |cut| cut.0 as f64 / 1000.), 320)
        {
            self.thumb = encode_poster(rgba, wide, tall).ok().or(self.thumb.take());
        }
    }
}

/// Saves them as messages and starts on them. Gives back those that couldn't be saved.
pub fn send(chat: &Id, mut items: Vec<Item>, words: &str, reply: Option<Id>) -> Result<(), Vec<Item>> {
    let Ok(private) = private_conversation_ids() else { return Err(items) };
    let hidden = private.contains(chat);
    let mut words = words.to_string();
    let mut reply = reply;
    while !items.is_empty() {
        let some = &items[..items.len().min(ALBUM)];
        let records = some.iter().map(|it| {
            let (width, height) = it.size.unwrap_or_default();
            let source = match &it.source {
                // The whole one would go after a restart.
                Source::Path(path) if !hidden && it.cut.is_none() => path.to_str().map(Into::into),
                _ => None,
            };
            let (mime, name) = (it.mime.clone(), it.name.clone());
            PreparingRecord { mime, name, size: it.bytes, width, height, duration_ms: it.long(), source, quality: it.quality as u8, thumb: it.thumb.clone() }
        });
        let Ok(ids) = begin_preparing(chat.clone(), records.collect(), std::mem::take(&mut words), reply.take()) else { return Err(items) };
        for (id, item) in ids.into_iter().zip(items.drain(..items.len().min(ALBUM))) {
            queue(Job { chat: chat.clone(), id, item });
        }
    }
    Ok(())
}

fn queue(job: Job) {
    out().get_or_insert_default().insert(job.id.clone(), Out { source: job.item.source.clone(), part: 0. });
    QUEUE.try_send(job).ok();
}

/// Goes on with what the app was closed over. Once, before anything is sent.
pub(crate) fn resume() {
    making().map(std::fs::remove_dir_all).ok();
    for it in resumable_preparing() {
        let quality = [Quality::Standard, Quality::High, Quality::File][it.quality.min(2) as usize];
        let item = Item { source: Source::Path(it.source.into()), name: it.name, mime: it.mime, bytes: 0, size: None, ms: 0, thumb: None, quality, cut: None };
        queue(Job { chat: it.conversation_id, id: it.dispatch_id, item });
    }
}

/// Whether it was still here to be taken back, which removes its message.
pub fn cancel(chat: &Id, id: &Id) -> bool {
    out().as_mut().is_some_and(|out| out.remove(id).is_some()) && cancel_preparing(chat.clone(), id.clone()).is_ok()
}

fn run(job: Job) {
    if get(&job.id).is_none() {
        return;
    }
    // A picture that breaks a decoder must not stop the ones after it.
    let ready = catch_unwind(AssertUnwindSafe(|| prepare(&job))).unwrap_or_else(|_| bail!("Couldn’t prepare this"));
    match ready.and_then(|staged| Ok(finish_preparing(job.chat.clone(), job.id.clone(), staged)?)) {
        Ok(_) => drop(out().as_mut().and_then(|out| out.remove(&job.id))),
        // It still shows what it was.
        Err(error) => drop(fail_preparing(job.chat, job.id, error.to_string())),
    }
}

/// What core takes as a photo. `None` for one that can only go as a file.
fn photo(source: &Source) -> Result<Option<Source>> {
    if Reader::open(source)?.length()?.is_none_or(|bytes| bytes > LARGEST) {
        return Ok(None);
    }
    let Some((wide, tall)) = size(&source.read()?) else { return Ok(None) };
    if wide as u64 * tall as u64 <= PIXELS {
        return Ok(Some(source.clone()));
    }
    Ok(Some(Source::Bytes(png(source.pixels(EDGE)?)?.into())))
}

fn png(still: DecodedStill) -> Result<Vec<u8>> {
    let mut png = Cursor::new(vec![]);
    image::write_buffer_with_format(&mut png, &still.rgba, still.width, still.height, image::ExtendedColorType::Rgba8, image::ImageFormat::Png)?;
    Ok(png.into_inner())
}

/// Large enough to make a picture of a person or a group from. Blocks.
pub fn open_photo(path: PathBuf) -> Result<RgbaImage> {
    let source = Source::Path(path);
    ensure!(Reader::open(&source)?.length()?.is_some_and(|bytes| bytes <= LARGEST), "This photo is too large");
    let read = || {
        let still = source.pixels(2048)?;
        let photo = RgbaImage::from_raw(still.width, still.height, still.rgba).context("This photo can’t be read")?;
        // Not every kind is decoded smaller.
        let (wide, tall) = photo.dimensions();
        let less = 2048. / wide.max(tall) as f32;
        let part = |side: u32| ((side as f32 * less) as u32).max(1);
        Ok(if less < 1. { image::imageops::thumbnail(&photo, part(wide), part(tall)) } else { photo })
    };
    catch_unwind(AssertUnwindSafe(read)).unwrap_or_else(|_| bail!("This photo can’t be read"))
}

/// The square around `at`, which goes from 0 to 1, as core takes it for a picture. Blocks.
pub fn portrait(photo: &RgbaImage, at: [f32; 2], zoom: f32) -> Result<Vec<u8>> {
    let (width, height) = photo.dimensions();
    let still = DecodedStill { rgba: photo.as_raw().clone(), width, height };
    let part = crop_still(still, ImageCropRecord { center_x: at[0], center_y: at[1], zoom })?;
    let whole = ImageCropRecord { center_x: 0.5, center_y: 0.5, zoom: 1. };
    Ok(prepare_image(&png(part)?, MediaRequest::Avatar { crop: whole })?.bytes)
}

/// As core takes it for a pack of stickers. Blocks.
pub fn sticker(item: &Item) -> Result<Arc<StickerArtifact>> {
    let source = if item.mime.starts_with("image/") { photo(&item.source)?.context("This picture can’t be used")? } else { item.source.clone() };
    let made = || Ok(MediaImport::from_source(Arc::new(Reader::open(&source)?))?.begin_sticker(None)?.prepare()?.artifact);
    catch_unwind(AssertUnwindSafe(made)).unwrap_or_else(|_| bail!("This picture can’t be used"))
}

fn prepare(Job { chat, id, item }: &Job) -> Result<u64> {
    let photo = if item.quality != Quality::File && item.mime.starts_with("image/") { photo(&item.source)? } else { None };
    let film = (item.quality != Quality::File || item.cut.is_some()) && item.mime.starts_with("video/") && matches!(&item.source, Source::Path(path) if platform::look_at_video(path).is_some());
    ensure!(film || item.cut.is_none(), "Couldn’t trim this video");
    let source = Arc::new(Reader { job: Some(id.clone()), ..Reader::open(photo.as_ref().unwrap_or(&item.source))? });
    let hidden = private_conversation_ids()?.contains(chat);
    let import = |source| if hidden { MediaImport::from_private_source(source, chat.clone()) } else { MediaImport::from_source(source) };
    if film {
        let trim = item.cut.map(|(from, to)| TimeRangeRecord { start_ms: from.into(), end_ms: to.into() });
        // Never as it is when this fails, because it may say where it was taken.
        return Ok(import(source)?.begin_chat_video(trim, item.quality != Quality::Standard)?.stage()?.id);
    }
    let import = import(source)?;
    if photo.is_some() && import.media_kind() == 1 {
        return Ok(import.begin_chat_image(item.quality == Quality::High)?.stage()?.id);
    }
    let staged = import.stage_attachment(item.name.clone(), item.mime.clone(), None)?;
    loop {
        let it = staged_items().into_iter().find(|it| it.id == staged).context("This file is no longer there")?;
        match (it.state, out().as_mut().and_then(|out| out.get_mut(id))) {
            (1, _) => return Ok(staged),
            (0, Some(out)) => out.part = (it.progress as f64 / it.size.max(1) as f64) as f32,
            _ => {
                discard_staged(staged);
                bail!(it.error.unwrap_or("Couldn’t read this file".into()));
            },
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Lets core read a source.
struct Reader {
    source: Source,
    file:   Option<Mutex<File>>,
    /// The message it is for.
    job:    Option<Id>,
}

impl Reader {
    fn open(source: &Source) -> Result<Self> {
        let file = if let Source::Path(path) = source { Some(Mutex::new(File::open(path)?)) } else { None };
        Ok(Self { source: source.clone(), file, job: None })
    }

    /// Says how much is done. False once it was taken back.
    fn tell(&self, part: f32) -> bool {
        self.job.as_ref().is_some_and(|id| out().as_mut().and_then(|out| out.get_mut(id)).map(|out| out.part = part).is_some())
    }

    fn path(&self) -> Result<&Path, CoreError> {
        if let Source::Path(path) = &self.source { Ok(path) } else { refuse("Not a video") }
    }
}

fn refuse<T>(msg: &str) -> Result<T, CoreError> {
    Err(CoreError::Refused { msg: msg.into() })
}

impl MediaSourceAdapter for Reader {
    fn length(&self) -> Result<Option<u64>, CoreError> {
        Ok(Some(match (&self.source, &self.file) {
            (_, Some(file)) => file.lock().unwrap().metadata().map_err(anyhow::Error::from)?.len(),
            (Source::Bytes(bytes), _) => bytes.len() as u64,
            _ => 0,
        }))
    }

    fn read(&self, offset: u64, max_bytes: u32) -> Result<Vec<u8>, CoreError> {
        let mut part = vec![];
        let read = match (&self.source, &self.file) {
            (_, Some(file)) => {
                let mut file = file.lock().unwrap();
                file.seek(SeekFrom::Start(offset)).and_then(|_| file.by_ref().take(max_bytes as u64).read_to_end(&mut part))
            },
            (Source::Bytes(bytes), _) => bytes.get(offset as usize..).unwrap_or_default().take(max_bytes as u64).read_to_end(&mut part),
            _ => Ok(0),
        };
        read.map_err(anyhow::Error::from)?;
        Ok(part)
    }

    /// Opened again, because a duplicate would share its place with the one above.
    fn duplicate_fd(&self) -> Option<i32> {
        #[cfg(unix)]
        if let Source::Path(path) = &self.source {
            return File::open(path).ok().map(std::os::fd::IntoRawFd::into_raw_fd);
        }
        None
    }

    fn inspect_image(&self) -> Result<ImageProbeRecord, CoreError> {
        let (width, height) = size(&self.source.read()?).context("This photo can’t be read")?;
        Ok(ImageProbeRecord { width, height, animated: false, source_is_hdr: false })
    }

    fn decode_image(&self, request: ImageFrameRequestRecord) -> Result<DecodedImageFrameRecord, CoreError> {
        let DecodedStill { rgba, width, height } = self.source.pixels(request.max_edge)?;
        Ok(DecodedImageFrameRecord { pixels: rgba, width, height, rgba16: false, source_is_hdr: false })
    }

    fn inspect_video(&self) -> Result<VideoProbeRecord, CoreError> {
        probe(self.path()?)
    }

    fn open_video_frame(&self, request: VideoFrameRequestRecord) -> Result<DecodedImageFrameRecord, CoreError> {
        frame(self.path()?, request.timestamp_us as f64 / 1e6, request.max_edge)
    }

    fn render_video(&self, VideoRenderRequestRecord { output_path, plan, trim }: VideoRenderRequestRecord) -> Result<VideoRenderReportRecord, CoreError> {
        // ponytail: the bright ones go dimmed until HEVC in 10 bits is written here. Core asks again without.
        if plan.keep_hdr || !self.tell(0.) {
            return refuse("Not like this");
        }
        // The system only writes to a file with a name of its own.
        std::fs::create_dir_all(making()?).map_err(anyhow::Error::from)?;
        let made = Made(making()?.join(format!("{:032x}.mp4", rand::random::<u128>())));
        let as_asked = VideoPlan {
            width: plan.width,
            height: plan.height,
            rate: plan.max_frame_rate.into(),
            bitrate: plan.video_bitrate.into(),
            audio_bitrate: plan.audio_bitrate,
            cut: trim.map(|it| (it.start_ms as f64 / 1000., it.end_ms as f64 / 1000.)),
        };
        if !platform::convert_video(self.path()?, &made.0, &as_asked, |part| self.tell(part)) {
            return refuse("Couldn’t convert this video");
        }
        let copy = || std::io::copy(&mut File::open(&made.0)?, &mut File::options().write(true).open(output_path)?);
        copy().map_err(anyhow::Error::from)?;
        let output = VideoProbeRecord { container_mime: Some("video/mp4".into()), ..probe(&made.0)? };
        Ok(VideoRenderReportRecord { output, poster: frame(&made.0, 0., 320)?, audio_removed: false })
    }

    fn cancel(&self) {}

    fn release(&self) {}
}

/// Emptied at every start.
fn making() -> Result<PathBuf> {
    Ok(data_dir()?.join("making"))
}

/// Gone with this.
struct Made(PathBuf);

impl Drop for Made {
    fn drop(&mut self) {
        std::fs::remove_file(&self.0).ok();
    }
}

fn frame(path: &Path, seconds: f64, edge: u32) -> Result<DecodedImageFrameRecord, CoreError> {
    let Some((pixels, width, height)) = platform::video_pixels(path, seconds, edge) else { return refuse("This video can’t be read") };
    Ok(DecodedImageFrameRecord { pixels, width, height, rgba16: false, source_is_hdr: false })
}

fn probe(path: &Path) -> Result<VideoProbeRecord, CoreError> {
    let Some(look) = platform::look_at_video(path) else { return refuse("This video can’t be read") };
    let us = |seconds: f64| (seconds * 1e6).max(0.) as u64;
    let audio = (look.audio != 0).then(|| VideoAudioProbeRecord {
        mime: if &look.audio.to_be_bytes() == b"aac " { "audio/mp4a-latm" } else { "audio/other" }.into(),
        duration_us: Some(us(look.audio_seconds)),
        bitrate: None,
        channels: Some(look.channels),
    });
    Ok(VideoProbeRecord {
        container_mime: None,
        video_mime: if &look.video.to_be_bytes() == b"avc1" { "video/avc" } else { "video/other" }.into(),
        video_tracks: 1,
        audio_tracks: audio.is_some() as u32,
        display_width: look.width,
        display_height: look.height,
        duration_us: us(look.seconds),
        frame_rate: (look.rate > 0.).then_some(look.rate),
        video_bitrate: (look.bitrate >= 1.).then_some(look.bitrate as u32),
        audio,
        hdr: look.hdr != 0,
        dynamic_hdr: false,
        color_primaries: None,
        color_transfer: None,
        full_range: None,
        bit_depth: None,
        hdr_static_metadata: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_photo_is_made_smaller() {
        let path = std::env::temp_dir().join(format!("pz-large-{}.png", std::process::id()));
        RgbaImage::from_fn(3000, 1500, |x, y| image::Rgba([(x * y) as u8, (x ^ y) as u8, x as u8, 255])).save(&path).unwrap();
        let photo = open_photo(path.clone());
        std::fs::remove_file(path).unwrap();
        let photo = photo.unwrap();
        assert_eq!(photo.dimensions(), (2048, 1024));
        assert!(!portrait(&photo, [0.9, 0.5], 3.).unwrap().is_empty());
    }
}
