//! Media FFI: platform source adapters, images, attachments, voice notes and transfer state.

use std::sync::Arc;

use common::types::bytes::fixed;

use crate::platform::CoreError;
use crate::state::core;

/// The host keeps URI, browser-file, or platform bookmark details on its side.
/// Core owns the lease lifetime and requests bounded reads or platform frames.
#[uniffi::export(with_foreign)]
pub trait MediaSourceAdapter: Send + Sync {
    fn length(&self) -> Result<Option<u64>, CoreError>;
    fn read(&self, offset: u64, max_bytes: u32) -> Result<Vec<u8>, CoreError>;
    /// A duplicate descriptor core owns and closes, for whole-file copies.
    fn duplicate_fd(&self) -> Option<i32>;
    fn inspect_image(&self) -> Result<ImageProbeRecord, CoreError>;
    fn decode_image(
        &self, request: ImageFrameRequestRecord,
    ) -> Result<DecodedImageFrameRecord, CoreError>;
    fn inspect_video(&self) -> Result<VideoProbeRecord, CoreError>;
    fn open_video_frame(
        &self, request: VideoFrameRequestRecord,
    ) -> Result<DecodedImageFrameRecord, CoreError>;
    fn render_video(
        &self, request: VideoRenderRequestRecord,
    ) -> Result<VideoRenderReportRecord, CoreError>;
    fn cancel(&self);
    fn release(&self);
}

struct SourceAdapter(Arc<dyn MediaSourceAdapter>,Option<([u8;16],u64)>);
impl SourceAdapter {
    fn check(&self)->anyhow::Result<()> {
        if let Some((conv,generation))=self.1 {
            if generation!=core().private_generation.load(std::sync::atomic::Ordering::SeqCst) {return Err(anyhow::anyhow!("Chat is locked").into())}
            let _access = crate::privacy::require_access(&conv)?;
        } Ok(())
    }
}

impl crate::media::ports::MediaSource for SourceAdapter {
    fn length(&self) -> anyhow::Result<Option<u64>> {
        self.check()?;
        self.0.length().map_err(source_error)
    }

    fn read(&mut self, offset: u64, max_bytes: u32) -> anyhow::Result<Vec<u8>> {
        self.check()?;
        self.0.read(offset, max_bytes).map_err(source_error)
    }

    fn release(&mut self) {
        self.0.release();
    }

    fn check(&mut self) -> anyhow::Result<()> {
        SourceAdapter::check(self)
    }

    fn file(&mut self) -> Option<std::fs::File> {
        self.check().ok()?;
        let fd = self.0.duplicate_fd()?;
        #[cfg(unix)]
        // SAFETY: the host hands over a fresh duplicate that nothing else closes.
        return (fd >= 0).then(|| unsafe { std::os::fd::FromRawFd::from_raw_fd(fd) });
        #[cfg(not(unix))]
        { let _ = fd; None }
    }

    fn inspect_image(&mut self) -> anyhow::Result<crate::media::ports::ImageProbe> {
        self.check()?;
        let probe = self.0.inspect_image().map_err(source_error)?;
        Ok(crate::media::ports::ImageProbe {
            width: probe.width,
            height: probe.height,
            animated: probe.animated,
            source_is_hdr: probe.source_is_hdr,
        })
    }

    fn decode_image(
        &mut self, request: crate::media::ports::ImageFrameRequest,
    ) -> anyhow::Result<crate::media::ports::DecodedImageFrame> {
        self.check()?;
        let frame = self
            .0
            .decode_image(ImageFrameRequestRecord { max_edge: request.max_edge })
            .map_err(source_error)?;
        Ok(crate::media::ports::DecodedImageFrame {
            pixels: frame.pixels,
            width: frame.width,
            height: frame.height,
            format: if frame.rgba16 {
                crate::media::frames::PixelFormat::Rgba16
            } else {
                crate::media::frames::PixelFormat::Rgba8
            },
            source_is_hdr: frame.source_is_hdr,
        })
    }

    fn inspect_video(&mut self) -> anyhow::Result<crate::media::video::VideoProbe> {
        self.check()?;
        self.0.inspect_video().map(VideoProbeRecord::into_core).map_err(source_error)
    }

    fn open_video_frame(
        &mut self, request: crate::media::ports::VideoFrameRequest,
    ) -> anyhow::Result<crate::media::ports::DecodedImageFrame> {
        self.check()?;
        let frame = self
            .0
            .open_video_frame(VideoFrameRequestRecord {
                timestamp_us: request.timestamp_us,
                max_edge: request.max_edge,
            })
            .map_err(source_error)?;
        Ok(crate::media::ports::DecodedImageFrame {
            pixels: frame.pixels,
            width: frame.width,
            height: frame.height,
            format: if frame.rgba16 {
                crate::media::frames::PixelFormat::Rgba16
            } else {
                crate::media::frames::PixelFormat::Rgba8
            },
            source_is_hdr: frame.source_is_hdr,
        })
    }

    fn render_video(
        &mut self, request: crate::media::ports::VideoRenderRequest,
    ) -> anyhow::Result<crate::media::ports::VideoRenderReport> {
        self.check()?;
        let report = self
            .0
            .render_video(VideoRenderRequestRecord {
                output_path: request.output.to_string_lossy().into_owned(),
                plan: VideoEncodingPlanRecord::from_core(request.plan),
                trim: request.trim.map(TimeRangeRecord::from_core),
            })
            .map_err(source_error)?;
        Ok(crate::media::ports::VideoRenderReport {
            output: report.output.into_core(),
            poster: crate::media::ports::DecodedImageFrame {
                pixels: report.poster.pixels,
                width: report.poster.width,
                height: report.poster.height,
                format: if report.poster.rgba16 {
                    crate::media::frames::PixelFormat::Rgba16
                } else {
                    crate::media::frames::PixelFormat::Rgba8
                },
                source_is_hdr: report.poster.source_is_hdr,
            },
            audio_removed: report.audio_removed,
        })
    }
}

fn source_error(error: CoreError) -> anyhow::Error {
    match error {
        CoreError::Refused { msg } => crate::platform::Refused(msg).into(),
        CoreError::Internal { msg } => anyhow::anyhow!(msg),
    }
}

/// Owns one opaque source lease until a media job consumes or discards it.
#[derive(uniffi::Object)]
pub struct MediaImport {
    source: parking_lot::Mutex<Option<crate::media::ports::SourceLease>>,
    cancellation: crate::media::MediaCancellation,
}

#[derive(uniffi::Record)]
pub struct ImageProbeRecord {
    pub width: u32,
    pub height: u32,
    pub animated: bool,
    pub source_is_hdr: bool,
}

#[derive(uniffi::Record)]
pub struct ImageFrameRequestRecord {
    pub max_edge: u32,
}

#[derive(uniffi::Record)]
pub struct DecodedImageFrameRecord {
    pub pixels: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub rgba16: bool,
    pub source_is_hdr: bool,
}

#[derive(uniffi::Record)]
pub struct VideoRenderRequestRecord {
    pub output_path: String,
    pub plan: VideoEncodingPlanRecord,
    pub trim: Option<TimeRangeRecord>,
}

#[derive(uniffi::Record)]
pub struct TimeRangeRecord {
    pub start_ms: u64,
    pub end_ms: u64,
}

impl TimeRangeRecord {
    fn from_core(range: crate::media::TimeRange) -> Self {
        Self { start_ms: range.start_ms, end_ms: range.end_ms }
    }

    fn into_core(self) -> crate::media::TimeRange {
        crate::media::TimeRange { start_ms: self.start_ms, end_ms: self.end_ms }
    }
}

#[derive(uniffi::Record)]
pub struct VideoFrameRequestRecord {
    pub timestamp_us: u64,
    pub max_edge: u32,
}

#[derive(uniffi::Record)]
pub struct VideoRenderReportRecord {
    pub output: VideoProbeRecord,
    pub poster: DecodedImageFrameRecord,
    pub audio_removed: bool,
}

#[derive(uniffi::Record)]
pub struct VideoAudioProbeRecord {
    pub mime: String,
    pub duration_us: Option<u64>,
    pub bitrate: Option<u32>,
    pub channels: Option<u32>,
}

#[derive(uniffi::Record)]
pub struct VideoProbeRecord {
    pub container_mime: Option<String>,
    pub video_mime: String,
    pub video_tracks: u32,
    pub audio_tracks: u32,
    pub display_width: f64,
    pub display_height: f64,
    pub duration_us: u64,
    pub frame_rate: Option<f64>,
    pub video_bitrate: Option<u32>,
    pub audio: Option<VideoAudioProbeRecord>,
    pub hdr: bool,
    pub dynamic_hdr: bool,
    pub color_primaries: Option<u16>,
    pub color_transfer: Option<u16>,
    pub full_range: Option<bool>,
    pub bit_depth: Option<u8>,
    pub hdr_static_metadata: Option<Vec<u8>>,
}

#[derive(uniffi::Record)]
pub struct VideoEncodingPlanRecord {
    pub width: u32,
    pub height: u32,
    pub max_frame_rate: u32,
    pub video_bitrate: u32,
    pub audio_bitrate: u32,
    pub video_mime: String,
    pub audio_mime: String,
    pub keep_hdr: bool,
}

impl VideoProbeRecord {
    fn into_core(self) -> crate::media::video::VideoProbe {
        crate::media::video::VideoProbe {
            container_mime: self.container_mime,
            video_mime: self.video_mime,
            video_tracks: self.video_tracks,
            audio_tracks: self.audio_tracks,
            display_width: self.display_width,
            display_height: self.display_height,
            duration_us: self.duration_us,
            frame_rate: self.frame_rate,
            video_bitrate: self.video_bitrate,
            audio: self.audio.map(|audio| crate::media::video::VideoAudioProbe {
                mime: audio.mime,
                duration_us: audio.duration_us,
                bitrate: audio.bitrate,
                channels: audio.channels,
            }),
            hdr: self.hdr,
            dynamic_hdr: self.dynamic_hdr,
            color_primaries: self.color_primaries,
            color_transfer: self.color_transfer,
            full_range: self.full_range,
            bit_depth: self.bit_depth,
            hdr_static_metadata: self.hdr_static_metadata,
        }
    }
}

impl VideoEncodingPlanRecord {
    fn from_core(plan: crate::media::video::VideoEncodingPlan) -> Self {
        Self {
            width: plan.width,
            height: plan.height,
            max_frame_rate: plan.max_frame_rate,
            video_bitrate: plan.video_bitrate,
            audio_bitrate: plan.audio_bitrate,
            video_mime: plan.video_mime,
            audio_mime: plan.audio_mime,
            keep_hdr: plan.keep_hdr,
        }
    }
}

/// An owned chat-image job. Its source lease moves here and cannot be used
/// again, including when Kotlin abandons the object.
#[derive(uniffi::Object)]
pub struct MediaImageJob {
    job: parking_lot::Mutex<Option<crate::media::MediaJob>>,
    cancellation: crate::media::MediaCancellation,
}

#[derive(uniffi::Object)]
pub struct MediaVideoJob {
    job: parking_lot::Mutex<Option<crate::media::MediaJob>>,
    cancellation: crate::media::MediaCancellation,
}

#[derive(uniffi::Object)]
pub struct MediaPreparedImageJob {
    job: parking_lot::Mutex<Option<crate::media::MediaJob>>,
    cancellation: crate::media::MediaCancellation,
}

#[derive(uniffi::Object)]
pub struct MediaStickerJob {
    job: parking_lot::Mutex<Option<crate::media::MediaJob>>,
    cancellation: crate::media::MediaCancellation,
}

#[derive(uniffi::Object)]
pub struct StickerArtifact {
    image: parking_lot::Mutex<Option<crate::media::image::PreparedImage>>,
}

#[derive(uniffi::Record)]
pub struct ImageCropRecord {
    pub center_x: f32,
    pub center_y: f32,
    pub zoom: f32,
}

#[derive(uniffi::Record)]
pub struct StagedImageRecord {
    pub id: u64,
    pub avif: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub animated: bool,
}

#[derive(uniffi::Record)]
pub struct StagedVideoRecord {
    pub id: u64,
    pub width: u32,
    pub height: u32,
    pub poster: Vec<u8>,
}

#[derive(uniffi::Record)]
pub struct PreparedStickerRecord {
    pub artifact: Arc<StickerArtifact>,
    pub width: u32,
    pub height: u32,
    pub animated: bool,
}

#[uniffi::export]
impl MediaImport {
    #[uniffi::constructor]
    pub fn from_source(source: Arc<dyn MediaSourceAdapter>) -> Result<Arc<Self>, CoreError> {
        let cancellation = crate::media::MediaCancellation::with_callback({
            let source = source.clone();
            Arc::new(move || source.cancel())
        });
        let source = crate::media::ports::SourceLease::open(Box::new(SourceAdapter(source,None)))?;
        Ok(Arc::new(Self {
            source: parking_lot::Mutex::new(Some(source)), cancellation,
        }))
    }

    #[uniffi::constructor]
    pub fn from_private_source(source:Arc<dyn MediaSourceAdapter>,conversation_id:Vec<u8>)->Result<Arc<Self>,CoreError> {
        let conv=fixed::<16>(&conversation_id,"conversation id")?;
        let _access=match crate::privacy::require_access(&conv) {Ok(gate)=>gate,Err(error)=>{source.release();return Err(error.into())}};
        if !crate::privacy::is_private(&conv) {source.release();return Err(anyhow::anyhow!("Chat is not hidden").into())}
        let generation=core().private_generation.load(std::sync::atomic::Ordering::SeqCst);
        let cancellation=crate::media::MediaCancellation::with_callback({let source=source.clone();Arc::new(move||source.cancel())}).with_private(conv,generation);
        let source=crate::media::ports::SourceLease::open(Box::new(SourceAdapter(source.clone(),Some((conv,generation))))).map_err(|error| {source.release();error})?;
        Ok(Arc::new(Self{source:parking_lot::Mutex::new(Some(source)),cancellation}))
    }

    /// Documents stream directly into encrypted staging, without an intermediate plaintext file.
    pub fn stage_attachment(&self,name:String,mime:String,original:Option<String>)->Result<u64,CoreError> {
        let release=||if let Some(uri)=&original {crate::private_files::remove_temporary(uri)};
        if let Err(error)=self.cancellation.check() {release();return Err(error.into())}
        let Some(source)=self.source.lock().take() else {release();return Err(anyhow::anyhow!("This media import was discarded").into())};
        let id=crate::staging::stage_source_attachment(source,name,mime,self.cancellation.privacy(),original.clone()).inspect_err(|_|release())?;
        Ok(id)
    }

    pub fn size(&self) -> Result<u64, CoreError> {
        let source = self.source.lock();
        source
            .as_ref()
            .and_then(crate::media::ports::SourceLease::known_length)
            .ok_or_else(|| CoreError::Refused { msg: "This media import was discarded.".into() })
    }

    pub fn discard(&self) {
        self.source.lock().take();
    }

    /// `0` is a non-media file, `1` an image, `2` a video, and `3` recognized
    /// media unsupported by this device. The decision comes from bounded
    /// content inspection, never the picker MIME type.
    pub fn media_kind(&self) -> u8 {
        let mut source = self.source.lock();
        let Some(source) = source.as_mut() else { return 0 };
        let Ok(header) = source.read_chunk(0, 64) else { return 0 };
        match crate::media::image::inspect(&header) {
            Ok(crate::media::image::ImageKind::Platform) => {
                if source.inspect_image().is_ok() {
                    1
                } else if source.inspect_video().is_ok() {
                    2
                } else if crate::media::image::platform_image_candidate(&header) {
                    3
                } else {
                    0
                }
            },
            Ok(_) => 1,
            Err(_) if source.inspect_video().is_ok() => 2,
            Err(_) => 0,
        }
    }

    pub fn begin_chat_image(&self, hd_enabled: bool) -> Result<Arc<MediaImageJob>, CoreError> {
        let job = take_import_job(self, crate::media::MediaRequest::ChatImage { hd_enabled })?;
        Ok(Arc::new(MediaImageJob {
            cancellation: job.cancellation(), job: parking_lot::Mutex::new(Some(job)),
        }))
    }

    pub fn begin_chat_video(
        &self, trim: Option<TimeRangeRecord>, hd: bool,
    ) -> Result<Arc<MediaVideoJob>, CoreError> {
        let job = take_import_job(
            self,
            crate::media::MediaRequest::ChatVideo { trim: trim.map(TimeRangeRecord::into_core), hd },
        )?;
        Ok(Arc::new(MediaVideoJob {
            cancellation: job.cancellation(), job: parking_lot::Mutex::new(Some(job)),
        }))
    }

    /// A chat video whose recipients may pull it while it is encoded.
    pub fn begin_chat_video_for(
        &self, trim: Option<TimeRangeRecord>, hd: bool, conversation_id: Vec<u8>, dispatch_id: Vec<u8>,
    ) -> Result<Arc<MediaVideoJob>, CoreError> {
        let conversation = fixed::<16>(&conversation_id, "conversation id")?;
        let target = fixed::<16>(&dispatch_id, "dispatch_id")?;
        let mut job = take_import_job(
            self,
            crate::media::MediaRequest::ChatVideo { trim: trim.map(TimeRangeRecord::into_core), hd },
        )?;
        job.stream_to(conversation, target);
        Ok(Arc::new(MediaVideoJob {
            cancellation: job.cancellation(), job: parking_lot::Mutex::new(Some(job)),
        }))
    }

    pub fn begin_avatar(
        &self, crop: ImageCropRecord,
    ) -> Result<Arc<MediaPreparedImageJob>, CoreError> {
        let crop = crate::media::NormalizedCrop {
            center_x: crop.center_x,
            center_y: crop.center_y,
            zoom: crop.zoom,
        }
        .validate()
        .map_err(anyhow::Error::msg)?;
        let job = take_import_job(self, crate::media::MediaRequest::Avatar { crop })?;
        Ok(Arc::new(MediaPreparedImageJob {
            cancellation: job.cancellation(), job: parking_lot::Mutex::new(Some(job)),
        }))
    }

    pub fn begin_sticker(
        &self, trim: Option<TimeRangeRecord>,
    ) -> Result<Arc<MediaStickerJob>, CoreError> {
        let job = take_import_job(
            self,
            crate::media::MediaRequest::Sticker { trim: trim.map(TimeRangeRecord::into_core) },
        )?;
        Ok(Arc::new(MediaStickerJob {
            cancellation: job.cancellation(), job: parking_lot::Mutex::new(Some(job)),
        }))
    }
}

fn take_import_job(
    import: &MediaImport, request: crate::media::MediaRequest,
) -> Result<crate::media::MediaJob, CoreError> {
    import.cancellation.check()?;
    let source = import.source.lock().take().ok_or_else(|| CoreError::Refused {
        msg: "This media import was already used or discarded.".into(),
    })?;
    Ok(crate::media::MediaJob::from_source_with_cancellation(
        source,
        request,
        core().db.files_dir("media-imports").into(),
        import.cancellation.clone(),
    )?)
}

#[uniffi::export]
impl MediaImageJob {
    pub fn stage(&self) -> Result<StagedImageRecord, CoreError> {
        let mut job = self.job.lock();
        let image = job
            .as_mut()
            .ok_or_else(|| CoreError::Refused {
                msg: "This media job is finished or cancelled.".into(),
            })?
            .stage()?;
        job.take();
        Ok(StagedImageRecord {
            id: image.id,
            avif: image.avif,
            width: image.width,
            height: image.height,
            animated: image.animated,
        })
    }

    pub fn cancel(&self) {
        self.cancellation.cancel();
        if let Some(mut job) = self.job.try_lock().and_then(|mut job| job.take()) {
            job.cancel();
        }
    }
}

#[uniffi::export]
impl MediaVideoJob {
    pub fn stage(&self) -> Result<StagedVideoRecord, CoreError> {
        let mut job = self.job.lock();
        let video = job
            .as_mut()
            .ok_or_else(|| CoreError::Refused {
                msg: "This media job is finished or cancelled.".into(),
            })?
            .stage_video()?;
        job.take();
        Ok(StagedVideoRecord {
            id: video.id,
            width: video.width,
            height: video.height,
            poster: video.poster,
        })
    }

    pub fn cancel(&self) {
        self.cancellation.cancel();
        if let Some(mut job) = self.job.try_lock().and_then(|mut job| job.take()) {
            job.cancel();
        }
    }
}

#[uniffi::export]
impl MediaPreparedImageJob {
    pub fn prepare(&self) -> Result<PreparedImageRecord, CoreError> {
        let mut job = self.job.lock();
        let image = job
            .as_mut()
            .ok_or_else(|| CoreError::Refused {
                msg: "This media job is finished or cancelled.".into(),
            })?
            .run();
        job.take();
        let crate::media::PreparedMedia::Image(image) = image? else {
            unreachable!("avatar job cannot prepare video")
        };
        Ok(PreparedImageRecord {
            bytes: image.bytes,
            mime: "image/avif".into(),
            width: image.width,
            height: image.height,
            animated: image.animated,
        })
    }

    pub fn cancel(&self) {
        self.cancellation.cancel();
        if let Some(mut job) = self.job.try_lock().and_then(|mut job| job.take()) {
            job.cancel();
        }
    }
}

#[uniffi::export]
impl MediaStickerJob {
    pub fn prepare(&self) -> Result<PreparedStickerRecord, CoreError> {
        let mut job = self.job.lock();
        let image = job
            .as_mut()
            .ok_or_else(|| CoreError::Refused {
                msg: "This media job is finished or cancelled.".into(),
            })?
            .run();
        job.take();
        let crate::media::PreparedMedia::Image(image) = image? else {
            unreachable!("sticker job cannot prepare video")
        };
        Ok(PreparedStickerRecord {
            width: image.width,
            height: image.height,
            animated: image.animated,
            artifact: Arc::new(StickerArtifact { image: parking_lot::Mutex::new(Some(image)) }),
        })
    }

    pub fn cancel(&self) {
        self.cancellation.cancel();
        if let Some(mut job) = self.job.try_lock().and_then(|mut job| job.take()) {
            job.cancel();
        }
    }
}

impl StickerArtifact {
    pub(crate) fn take(&self) -> Result<crate::media::image::PreparedImage, CoreError> {
        self.image.lock().take().ok_or_else(|| CoreError::Refused {
            msg: "This prepared sticker was already used.".into(),
        })
    }
}

/// A complete encoded image. Animation and color information stay in the container.
#[derive(uniffi::Record)]
pub struct PreparedImageRecord {
    pub bytes: Vec<u8>,
    pub mime: String,
    pub width: u32,
    pub height: u32,
    pub animated: bool,
}

#[derive(uniffi::Record)]
pub struct AvifInfoRecord {
    pub width: u32,
    pub height: u32,
    pub animated: bool,
    pub frame_count: u32,
    pub duration_ms: Option<u64>,
    pub has_alpha: Option<bool>,
    pub chroma_subsampling: Option<String>,
    pub bit_depth: u8,
    pub color_primaries: Option<u16>,
    pub transfer_characteristics: Option<u16>,
    pub matrix_coefficients: Option<u16>,
    pub full_range: Option<bool>,
    pub has_gain_map: bool,
    pub has_icc: bool,
    pub rotation_quarter_turns: u8,
    pub mirror_axis: Option<u8>,
    pub decoded_pixel_count: u64,
    pub max_coded_edge: u32,
    pub content_light_level: Option<AvifContentLightLevelRecord>,
    pub mastering_display: Option<AvifMasteringDisplayRecord>,
}

/// Stateful libavif decoder for renderers that need sequential AVIF frames.
/// The returned pixels are native-endian RGBA16 samples; the platform owns only
/// bitmap allocation and presentation.
#[derive(uniffi::Object)]
pub struct AvifDecoder {
    decoder: parking_lot::Mutex<promtuz_avif::Decoder>,
}

#[derive(uniffi::Record)]
pub struct AvifAnimationFrameRecord {
    pub pixels: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub duration_ms: u32,
}

/// Source content light bounds in nits. A declared zero means unspecified;
/// absence of the metadata is represented by None on AvifInfoRecord.
#[derive(uniffi::Record)]
pub struct AvifContentLightLevelRecord {
    pub max_content_light_level: u16,
    pub max_frame_average_light_level: u16,
}

/// Source mastering display, with CIE xy coordinates scaled by 50000 and
/// luminance in units of 1/10000 nit. These are not the viewing device's limits.
#[derive(uniffi::Record)]
pub struct AvifMasteringDisplayRecord {
    pub red_x: u16,
    pub red_y: u16,
    pub green_x: u16,
    pub green_y: u16,
    pub blue_x: u16,
    pub blue_y: u16,
    pub white_x: u16,
    pub white_y: u16,
    pub max_luminance: u32,
    pub min_luminance: u32,
}

#[uniffi::export]
pub fn inspect_avif(bytes: Vec<u8>) -> Result<Option<AvifInfoRecord>, CoreError> {
    Ok(crate::media::inspect_avif(&bytes)?.map(|info| AvifInfoRecord {
        width: info.width,
        height: info.height,
        animated: info.animated,
        bit_depth: info.bit_depth,
        frame_count: info.frame_count,
        duration_ms: info.duration_ms,
        has_alpha: info.has_alpha,
        chroma_subsampling: info.chroma_subsampling,
        color_primaries: info.color_primaries,
        transfer_characteristics: info.transfer_characteristics,
        matrix_coefficients: info.matrix_coefficients,
        full_range: info.full_range,
        has_gain_map: info.has_gain_map,
        has_icc: info.has_icc,
        rotation_quarter_turns: info.rotation_quarter_turns,
        mirror_axis: info.mirror_axis,
        decoded_pixel_count: info.decoded_pixel_count,
        max_coded_edge: info.max_coded_edge,
        content_light_level: info.content_light_level.map(|light| AvifContentLightLevelRecord {
            max_content_light_level: light.max_content_light_level,
            max_frame_average_light_level: light.max_frame_average_light_level,
        }),
        mastering_display: info.mastering_display.map(|display| AvifMasteringDisplayRecord {
            red_x: display.red_x,
            red_y: display.red_y,
            green_x: display.green_x,
            green_y: display.green_y,
            blue_x: display.blue_x,
            blue_y: display.blue_y,
            white_x: display.white_x,
            white_y: display.white_y,
            max_luminance: display.max_luminance,
            min_luminance: display.min_luminance,
        }),
    }))
}

#[uniffi::export]
pub fn decode_avif_sdr(
    bytes: Vec<u8>, max_edge: u32,
) -> Result<DecodedImageFrameRecord, CoreError> {
    let frame = crate::media::image::decode_avif_sdr(&bytes, max_edge)
        .map_err(|_| CoreError::Refused { msg: "This AVIF cannot be decoded safely.".into() })?;
    Ok(DecodedImageFrameRecord {
        pixels: frame.rgba,
        width: frame.width,
        height: frame.height,
        rgba16: false,
        source_is_hdr: false,
    })
}

#[uniffi::export]
impl AvifDecoder {
    #[uniffi::constructor]
    pub fn open(bytes: Vec<u8>) -> Result<Arc<Self>, CoreError> {
        let decoder = promtuz_avif::Decoder::open(&bytes, promtuz_avif::DecodeLimits::default())
            .map_err(|_| CoreError::Refused {
                msg: "This AVIF cannot be decoded safely.".into(),
            })?;
        Ok(Arc::new(Self { decoder: parking_lot::Mutex::new(decoder) }))
    }

    pub fn next_sdr_frame(&self) -> Result<Option<AvifAnimationFrameRecord>, CoreError> {
        let mut decoder = self.decoder.lock();
        let transfer = decoder.info.color.transfer;
        let frame = decoder
            .decode_next()
            .map_err(|_| CoreError::Refused { msg: "This AVIF frame cannot be decoded.".into() })?;
        Ok(frame.map(|frame| {
            let rgba16 =
                frame.rgba16().iter().flat_map(|sample| sample.to_ne_bytes()).collect::<Vec<_>>();
            AvifAnimationFrameRecord {
                pixels: crate::media::image::rgba16_to_sdr(&rgba16, transfer),
                width: frame.width,
                height: frame.height,
                duration_ms: frame.duration_ms,
            }
        }))
    }
}

/// Eligibility for recipient uploads only. Unknown/lost/metered networks
/// must report false; this never restricts the original sender's transfers.
#[uniffi::export]
pub fn set_attachment_sharing_network(unmetered_wifi: bool) {
    let c = core();
    let was = crate::transfer::sharing::unmetered(c);
    crate::transfer::sharing::set_network(c, unmetered_wifi);
    if unmetered_wifi && !was {
        crate::transfer::resume_automatic_downloads();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sticker_artifact_is_consumed_once() {
        let artifact = StickerArtifact {
            image: parking_lot::Mutex::new(Some(crate::media::image::PreparedImage {
                bytes: vec![1],
                width: 1,
                height: 1,
                animated: false,
                animation_fallback: false,
            })),
        };
        assert_eq!(artifact.take().unwrap().bytes, [1]);
        assert!(artifact.take().is_err());
    }

    #[test]
    fn avif_decoder_exposes_each_frame_once() {
        let mut encoder = promtuz_avif::Encoder::new(
            16,
            16,
            promtuz_avif::EncodeConfig { animated: true, ..Default::default() },
        )
        .unwrap();
        encoder.add_rgba(&[255, 0, 0, 255].repeat(16 * 16), 40).unwrap();
        encoder.add_rgba(&[0, 255, 0, 255].repeat(16 * 16), 60).unwrap();
        let decoder = AvifDecoder::open(encoder.finish().unwrap()).unwrap();
        assert_eq!(decoder.next_sdr_frame().unwrap().unwrap().duration_ms, 40);
        assert_eq!(decoder.next_sdr_frame().unwrap().unwrap().duration_ms, 60);
        assert!(decoder.next_sdr_frame().unwrap().is_none());
    }
}

/// Process-local debug events with fixed categories only, never peer or file identifiers.
#[derive(uniffi::Record)]
pub struct TransferDiagnosticEvent {
    pub at_ms: u64,
    pub category: String,
}

#[derive(uniffi::Record)]
pub struct TransferDiagnostics {
    pub events: Vec<TransferDiagnosticEvent>,
    /// Local egress: QUIC payload bytes handed to the UDP socket or TCP queue, with overhead,
    /// retransmissions and route-setup duplicates, without IP or relay envelopes.
    pub direct_datagram_bytes_sent: u64,
    pub relay_datagram_bytes_sent: u64,
    /// Datagrams shed when a TCP attachment route's send queue is full.
    /// QUIC retransmits them without blocking other peer connections.
    pub tcp_queue_datagrams_dropped: u64,
    /// File chunk payload accepted by the send stream, including re-sends.
    pub content_bytes_sent: u64,
    /// Chunk payload verified by this receiver, including re-verification.
    pub verified_content_bytes_received: u64,
}

#[uniffi::export]
pub fn get_transfer_diagnostics() -> TransferDiagnostics {
    let snapshot = crate::p2p::diagnostics::snapshot();
    TransferDiagnostics {
        events: snapshot
            .events
            .into_iter()
            .map(|(at_ms, event)| TransferDiagnosticEvent { at_ms, category: format!("{event:?}") })
            .collect(),
        direct_datagram_bytes_sent: snapshot.direct_sent,
        relay_datagram_bytes_sent: snapshot.relay_sent,
        tcp_queue_datagrams_dropped: snapshot.tcp_queue_drops,
        content_bytes_sent: snapshot.content_sent,
        verified_content_bytes_received: snapshot.verified_received,
    }
}

#[derive(uniffi::Record)]
pub struct MediaRecord {
    pub dispatch_id: Vec<u8>,
    pub kind: u8,
    pub group_id: Option<Vec<u8>>,
    pub mime: String,
    pub name: String,
    pub size: u64,
    pub width: u32,
    pub height: u32,
    /// Voice only.
    pub duration_ms: u32,
    pub blob: Option<Vec<u8>>,
    /// Blurred preview for an attachment; the loudness waveform for a voice note.
    pub thumb: Option<Vec<u8>>,
    pub file_id: Option<Vec<u8>>,
    pub transfer_state: u8,
    pub transfer_have: u32,
    pub transfer_total: u32,
    pub local_path: Option<String>,
    /// Sticker only: what to hand `sticker_image` for its bytes.
    pub sticker: Option<crate::api::stickers::StickerRecord>,
}

/// Inline like an image and capped the same way. The row is on screen before this returns.
#[uniffi::export]
pub fn send_voice(
    conversation_id: Vec<u8>, data: Vec<u8>, mime: String, duration_ms: u32, waveform: Vec<u8>,
    reply_to: Option<Vec<u8>>,
) -> Result<(), CoreError> {
    let to = fixed::<16>(&conversation_id, "conversation id")?;
    let reply_to = reply_to.as_deref().map(|b| fixed::<16>(b, "dispatch_id")).transpose()?;
    if data.is_empty() || data.len() > VOICE_MAX_BYTES {
        return Err(anyhow::anyhow!("voice note must be 1..={VOICE_MAX_BYTES} bytes").into());
    }
    let row = crate::data::media::MediaRow {
        kind: crate::data::media::KIND_VOICE,
        group_id: None,
        mime,
        name: String::new(),
        size: data.len() as u64,
        width: 0,
        height: 0,
        duration_ms,
        blob: Some(data),
        thumb: (!waveform.is_empty()).then_some(waveform),
        file_id: None,
        sticker: None,
        hd: None,
    };
    let msg = crate::data::media::save_outgoing_with_media(&to, "", reply_to, &row)?;
    core().spawn(async move {
        let sent = async {
            let payload = crate::messaging::body::rebuild_pending_payload(&to, &msg)?;
            crate::messaging::send_prepared(to, &msg, payload).await
        };
        if let Err(e) = sent.await {
            log::warn!("MEDIA: send_voice deferred to retry: {e}");
        }
    });
    Ok(())
}

/// Same ceiling as an inline image: the frame is what holds it.
pub const VOICE_MAX_BYTES: usize = 256 * 1024;

/// The small AVIF a recipient sees while a video is still being prepared.
#[uniffi::export]
pub fn encode_poster(rgba: Vec<u8>, width: u32, height: u32) -> Result<Vec<u8>, CoreError> {
    let still = crate::media::image::DecodedStill { rgba, width, height };
    Ok(crate::media::image::encode_sdr_still(still, crate::media::policy::POSTER)?.bytes)
}

/// Downloads a video while its sender is still preparing it, or once it is ready.
#[uniffi::export]
pub fn follow_preparing(dispatch_id: Vec<u8>) -> Result<(), CoreError> {
    let (conversation, target) = incoming(&dispatch_id)?;
    core().spawn(async move {
        if let Err(e) = crate::transfer::stream::follow(conversation, target).await {
            log::debug!("MEDIA: following a preparing video failed: {e}");
        }
    });
    Ok(())
}

#[uniffi::export]
pub fn unfollow_preparing(dispatch_id: Vec<u8>) -> Result<(), CoreError> {
    let (conversation, target) = incoming(&dispatch_id)?;
    crate::transfer::stream::unfollow(conversation, target);
    Ok(())
}

fn incoming(dispatch_id: &[u8]) -> Result<([u8; 16], [u8; 16]), CoreError> {
    let target = fixed::<16>(dispatch_id, "dispatch_id")?;
    let conversation: Vec<u8> = core().db.messages().lock().query_row(
        "SELECT conversation_id FROM messages WHERE dispatch_id = ?1 AND outgoing = 0 AND deleted = 0",
        [target.as_slice()], |r| r.get(0),
    ).map_err(anyhow::Error::from)?;
    Ok((fixed::<16>(&conversation, "conversation id")?, target))
}

#[derive(uniffi::Record)]
pub struct FollowingRecord {
    pub conversation_id: Vec<u8>,
    pub dispatch_id: Vec<u8>,
    pub bytes: u64,
    pub active: bool,
}

#[uniffi::export]
pub fn following_preparing() -> Vec<FollowingRecord> {
    crate::transfer::stream::following().into_iter().map(|f| FollowingRecord {
        conversation_id: f.conversation.to_vec(), dispatch_id: f.target.to_vec(), bytes: f.bytes, active: f.active,
    }).collect()
}

/// About how big a video still being prepared will be, from its announced size and length.
#[uniffi::export]
pub fn estimated_video_size(width: u32, height: u32, duration_ms: u32) -> u64 {
    crate::media::video::estimated_size(width, height, duration_ms)
}

/// Dials or reverse-wakes the sender; progress surfaces through `get_media`'s `transfer_state`.
#[uniffi::export]
pub fn download_attachment(file_id: Vec<u8>) -> Result<(), CoreError> {
    let fid = fixed::<32>(&file_id, "file_id")?;
    core().spawn(async move {
        if let Err(e) = crate::transfer::download(fid).await {
            log::warn!("MEDIA: download_attachment failed: {e}");
        }
    });
    Ok(())
}

#[derive(uniffi::Record)]
pub struct TransferChunkGroupRecord {
    pub completed: u32,
    pub total: u32,
}

impl From<crate::transfer::progress::ChunkGroup> for TransferChunkGroupRecord {
    fn from(group: crate::transfer::progress::ChunkGroup) -> Self {
        Self { completed: group.completed, total: group.total }
    }
}

#[derive(uniffi::Record)]
pub struct AttachmentTransferRecord {
    pub file_id: Vec<u8>,
    pub peer: Vec<u8>,
    pub peer_name: String,
    pub outgoing: bool,
    pub active: bool,
    pub total: u64,
    pub bytes: u64,
    pub bytes_per_second: u64,
    pub remaining_seconds: Option<u64>,
    pub elapsed_ms: u64,
    pub groups: Vec<TransferChunkGroupRecord>,
}

impl From<crate::transfer::progress::Snapshot> for AttachmentTransferRecord {
    fn from(s: crate::transfer::progress::Snapshot) -> Self {
        Self {
            file_id: s.file.to_vec(), peer: s.peer.to_vec(), peer_name: String::new(),
            outgoing: s.outgoing, active: s.active, total: s.total, bytes: s.bytes,
            bytes_per_second: s.bytes_per_second,
            remaining_seconds: (s.active && s.bytes_per_second > 0 && s.bytes < s.total)
                .then(|| (s.total - s.bytes).div_ceil(s.bytes_per_second)),
            elapsed_ms: s.elapsed_ms, groups: s.groups.into_iter().map(Into::into).collect(),
        }
    }
}

/// One cheap memory snapshot shared by visible attachment controls. No polling of the message DB.
#[uniffi::export]
pub fn attachment_transfers() -> Vec<AttachmentTransferRecord> {
    core().transfers.activity.snapshots().into_iter().map(Into::into).collect()
}

#[uniffi::export]
pub fn attachment_transfer_details(
    file_id: Vec<u8>, outgoing: bool,
) -> Result<Vec<AttachmentTransferRecord>, CoreError> {
    use crate::transfer::{progress, store};
    let file = fixed::<32>(&file_id, "file_id")?;
    let mut records: Vec<AttachmentTransferRecord> = core().transfers.activity.details(&core().db, file)?
        .into_iter().filter(|row| row.file == file && row.outgoing == outgoing)
        .map(Into::into).collect();
    if !outgoing {
        // Durable receiver progress is authoritative across retries, providers and restarts.
        let db = core().db.transfers().lock();
        if let Some(p) = store::partial_get_tx(&db, &file) {
            let chunks = p.total.div_ceil(u64::from(p.chunk_size.max(1))) as usize;
            if p.chunk_size == 0 || chunks > 8 * 1024 * 1024 / 32 {
                return Err(anyhow::anyhow!("invalid attachment manifest").into());
            }
            let mut bits = store::verified_bitmap_tx(&db, &file).map_err(anyhow::Error::from)?.unwrap_or_else(|| {
                let mut bits = vec![0; chunks.div_ceil(8)];
                for index in 0..(p.have as usize).min(chunks) { bits[index / 8] |= 1 << (index % 8); }
                bits
            });
            if bits.len() != chunks.div_ceil(8) || store::verified_count_tx(&db, &p) == 0 {
                bits = vec![0; chunks.div_ceil(8)];
            }
            let active = records.iter().position(|row| row.active && row.peer == p.source_ipk);
            let mut row = active.map(|index| records.swap_remove(index)).unwrap_or(AttachmentTransferRecord {
                file_id: file.to_vec(), peer: p.source_ipk.to_vec(), peer_name: String::new(),
                outgoing: false, active: false, total: p.total, bytes: 0, bytes_per_second: 0,
                remaining_seconds: None, elapsed_ms: 0, groups: Vec::new(),
            });
            row.bytes = progress::verified_bytes(&bits, chunks, p.chunk_size, p.total);
            row.groups = progress::groups(&bits, chunks).into_iter().map(Into::into).collect();
            records = vec![row];
        }
    }
    for row in &mut records {
        row.peer_name = crate::data::peer_name::resolve(&fixed::<32>(&row.peer, "peer")?);
    }
    records.sort_by(|a, b| b.active.cmp(&a.active).then(a.peer_name.cmp(&b.peer_name)));
    Ok(records)
}

/// Transfer progress counts chunks. `local_path` appears only once the download is complete; the
/// `.part` file holds unverified bytes no platform should open.
#[uniffi::export]
pub fn get_media(conversation_id: Vec<u8>, limit: u32) -> Result<Vec<MediaRecord>, CoreError> {
    let conv = fixed::<16>(&conversation_id, "conversation id")?;
    let _access = crate::privacy::require_access(&conv)?;
    let private = crate::privacy::is_private(&conv);
    let rows = crate::data::media::for_conversation(&conv, limit)?;
    Ok(rows.into_iter().map(|(did, r)| media_record(conv,did, r, private)).collect())
}

/// For a page of messages, by message id. `blob` is empty: read it for what is in view.
pub fn media_between(conversation_id: Vec<u8>, from: &str, to: &str) -> Result<Vec<MediaRecord>, CoreError> {
    let conv = fixed::<16>(&conversation_id, "conversation id")?;
    let _access = crate::privacy::require_access(&conv)?;
    let private = crate::privacy::is_private(&conv);
    let rows = crate::data::media::between(&conv, from, to)?;
    Ok(rows.into_iter().map(|(did, r)| media_record(conv, did, r, private)).collect())
}

#[uniffi::export]
pub fn get_message_media(
    conversation_id: Vec<u8>, dispatch_id: Vec<u8>,
) -> Result<Option<MediaRecord>, CoreError> {
    let conv = fixed::<16>(&conversation_id, "conversation id")?;
    let did = fixed::<16>(&dispatch_id, "dispatch_id")?;
    let _access = crate::privacy::require_access(&conv)?;
    let private = crate::privacy::is_private(&conv);
    Ok(crate::data::media::get(&conv, &did)?.map(|r| media_record(conv,did, r, private)))
}

fn media_record(conv:[u8;16], did: [u8; 16], r: crate::data::media::MediaRow, private: bool) -> MediaRecord {
    use crate::transfer::store;
    let fid = r.file_id.as_deref().and_then(|f| <&[u8; 32]>::try_from(f).ok());
    let (transfer_state, transfer_have, transfer_total, local_path) = if private {
        let ret=fid.and_then(|fid|crate::private_files::retention_tx(&core().db.messages().lock(),&conv,fid).ok().flatten());
        let partial=fid.and_then(store::partial_get);
        match ret {
            Some(ret) => {
                let done=fid.is_some_and(|file|crate::private_files::complete_tx(&core().db.messages().lock(),&conv,file).unwrap_or(false));
                let total=ret.size.div_ceil(ret.chunk_size.max(1) as u64) as u32;
                if let Some(p)=partial.filter(|p|p.path==ret.path) {
                    let present=p.is_complete();
                    (if p.state==store::DONE && !present {store::PENDING}else{p.state},store::verified_count(&p),total,None)
                } else if done && std::path::Path::new(&ret.path).exists() {(store::DONE,total,total,None)}
                else {(store::PENDING,0,total,None)}
            },
            None => (store::PENDING,0,0,None),
        }
    } else {
        match fid.and_then(store::partial_get).filter(|p|!crate::private_files::is_private_path(&p.path).unwrap_or(true)) {
            Some(p) => {
                let complete=p.is_complete();
                (if p.state==store::DONE && !complete {store::PENDING}else{p.state},store::verified_count(&p),
                    p.total.div_ceil(p.chunk_size.max(1) as u64) as u32,complete.then_some(p.path))
            },
            None => match fid.and_then(store::retention_get) {
                Some(ret) => {let chunks=ret.size.div_ceil(ret.chunk_size.max(1) as u64) as u32;
                    let present=crate::private_files::present(&ret.path);
                    (store::DONE,chunks,chunks,present.then_some(ret.path))},
                None => (store::PENDING,0,0,None),
            },
        }
    };
    let sticker = r.sticker.as_deref().and_then(|b| {
        use common::proto::pack::Unpacker;
        let s = common::proto::sticker::StickerRef::deser(b).ok()?;
        Some(crate::api::stickers::StickerRecord {
            pack: s.pack.to_vec(),
            id: s.id.to_vec(),
            token: s.token.to_vec(),
            store: s.store,
            width: r.width,
            height: r.height,
        })
    });
    MediaRecord {
        dispatch_id: did.to_vec(),
        kind: r.kind,
        group_id: r.group_id,
        mime: r.mime,
        name: r.name,
        size: r.size,
        width: r.width,
        height: r.height,
        duration_ms: r.duration_ms,
        blob: r.blob,
        thumb: r.thumb,
        file_id: r.file_id,
        transfer_state,
        transfer_have,
        transfer_total,
        local_path,
        sticker,
    }
}

/// Lightweight browsing index. Read bytes only for a visible preview or opened item.
#[derive(uniffi::Record)]
pub struct SharedMediaItem {
    pub sender_name: String,
    pub dispatch_id: Vec<u8>,
    pub kind: u8,
    pub name: String,
    pub mime: String,
    pub size: u64,
    pub timestamp: u64,
}

#[uniffi::export]
pub fn shared_media(conversation_id: Vec<u8>) -> Result<Vec<SharedMediaItem>, CoreError> {
    let conv = fixed::<16>(&conversation_id, "conversation id")?;
    let _access = crate::privacy::require_access(&conv)?;
    let result = (|| -> anyhow::Result<_> {
        let rows = {
            let db = core().db.messages().lock();
            let mut query = db.prepare(&format!("SELECT {}, m.timestamp AS message_timestamp, m.sender_ipk AS message_sender, m.outgoing AS message_outgoing
                FROM message_media mm JOIN messages m ON m.conversation_id=mm.conversation_id AND m.dispatch_id=mm.dispatch_id
                WHERE m.conversation_id=?1 AND m.deleted=0 ORDER BY m.id DESC", crate::data::media::LIGHT))?;
            query
                .query_map([conv.as_slice()], |r| {
                    let media = crate::data::media::MediaRow::from_row(r)?;
                    Ok((
                        SharedMediaItem {
                            sender_name: String::new(),
                            dispatch_id: r.get("dispatch_id")?, kind: media.kind,
                            name: media.name, mime: media.mime, size: media.size,
                            timestamp: r.get("message_timestamp")?,
                        },
                        r.get::<_, Option<[u8; 32]>>("message_sender")?,
                        r.get::<_, bool>("message_outgoing")?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        // Name resolution owns its own locks. Never call it under the messages lock.
        Ok(rows
            .into_iter()
            .map(|(mut row, sender, outgoing)| {
                row.sender_name = if outgoing {
                    "You".into()
                } else {
                    sender.map(|who| crate::data::peer_name::resolve(&who)).unwrap_or_default()
                };
                row
            })
            .collect::<Vec<_>>())
    })();
    result.map_err(Into::into)
}

/// A random-access plaintext view whose capability expires on every private-session lock.
/// No decrypted temporary path or long-lived file key crosses the host boundary.
#[derive(uniffi::Object)]
pub struct PrivateMediaReader {
    file: parking_lot::Mutex<crate::private_files::StorageFile>,
    generation: u64,
    conversation: [u8;16],
}
#[uniffi::export]
impl PrivateMediaReader {
    pub fn size(&self)->u64 { self.file.lock().len() }
    pub fn read(&self,offset:u64,max_bytes:u32)->Result<Vec<u8>,CoreError> {
        use std::io::{Read,Seek,SeekFrom};
        if max_bytes>1024*1024 {return Err(anyhow::anyhow!("Read exceeds media window").into())}
        let check=|| -> anyhow::Result<crate::sync::private_chat::GateRead> {
            anyhow::ensure!(self.generation==core().private_generation.load(std::sync::atomic::Ordering::SeqCst),"Chat is locked");
            crate::privacy::require_access(&self.conversation)
        };
        let _access=check()?;
        let mut file=self.file.lock();file.seek(SeekFrom::Start(offset)).map_err(anyhow::Error::from)?;
        let size=(file.len().saturating_sub(offset)).min(max_bytes as u64) as usize;
        let mut bytes=vec![0;size];file.read_exact(&mut bytes).map_err(anyhow::Error::from)?;
        let _again=check()?;Ok(bytes)
    }
}
#[uniffi::export]
pub fn set_document_store(store: Arc<dyn crate::platform::DocumentStore>) { crate::private_files::set_documents(store) }

#[uniffi::export]
pub fn open_private_media(conversation_id:Vec<u8>,file_id:Vec<u8>)->Result<Arc<PrivateMediaReader>,CoreError> {
    let conv=fixed::<16>(&conversation_id,"conversation id")?;let file=fixed::<32>(&file_id,"file id")?;
    let generation=core().private_generation.load(std::sync::atomic::Ordering::SeqCst);
    let _access = crate::privacy::require_access(&conv)?;
    if !crate::privacy::is_private(&conv) {return Err(anyhow::anyhow!("Chat is not hidden").into())}
    let conn=core().db.messages().lock();
    if !conn.query_row("SELECT EXISTS(SELECT 1 FROM private_file_refs WHERE conversation_id=?1 AND file_id=?2)",(conv.as_slice(),file.as_slice()),|r|r.get::<_,bool>(0)).map_err(anyhow::Error::from)? {return Err(anyhow::anyhow!("Media is unavailable").into())}
    crate::private_files::protect_tx(&conn,&conv,&file)?;
    if !crate::private_files::complete_tx(&conn,&conv,&file)? {return Err(anyhow::anyhow!("Media is not downloaded").into())}
    let ret=crate::private_files::retention_tx(&conn,&conv,&file)?.ok_or_else(||anyhow::anyhow!("Media is not downloaded"))?;
    drop(conn);
    let reader=crate::private_files::StorageFile::open(&ret.path,false)?;
    if generation!=core().private_generation.load(std::sync::atomic::Ordering::SeqCst) {return Err(anyhow::anyhow!("Chat is locked").into())}
    Ok(Arc::new(PrivateMediaReader{file:parking_lot::Mutex::new(reader),generation,conversation:conv}))
}
