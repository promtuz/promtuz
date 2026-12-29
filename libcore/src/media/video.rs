//! Outgoing video policy. Platform adapters report media facts and execute the returned plan;
//! codec choice, size/quality limits and acceptance rules have one owner here.


use anyhow::{Result, bail, ensure};

use super::{
    frames::{Frame, FrameStore, PixelFormat},
    image::{self, DecodedFrames, DecodedStill, PreparedImage},
    job::MediaCancellation,
    policy::{POSTER, STICKER, TimeRangeRecord, VIDEO, VIDEO_HD, VideoProfile},
    ports::{SourceLease, VideoFrameRequestRecord, VideoRenderRequestRecord},
};

/// Facts read from the media itself, with rotation/crop/pixel aspect already applied to display
/// dimensions. Missing optional metadata stays unknown rather than becoming a failed encode.
#[derive(Clone, Debug, uniffi::Record)]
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
    /// ISO/IEC 23091-2 (CICP) values, not platform color-space identifiers.
    pub color_primaries: Option<u16>,
    pub color_transfer: Option<u16>,
    pub full_range: Option<bool>,
    pub bit_depth: Option<u8>,
    /// CTA-861.3 static HDR descriptor bytes when declared by the source.
    pub hdr_static_metadata: Option<Vec<u8>>,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct VideoAudioProbeRecord {
    pub mime: String,
    pub duration_us: Option<u64>,
    pub bitrate: Option<u32>,
    pub channels: Option<u32>,
}

#[derive(Clone, Debug, uniffi::Record)]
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

/// A validated MP4 in an anonymous file, and its poster.
pub struct PreparedVideo {
    file: super::import::AnonymousFile,
    pub width: u32,
    pub height: u32,
    pub duration_ms: u32,
    pub poster: PreparedImage,
}

/// Decodes a bounded, evenly sampled video timeline for sticker encoding. The
/// same image normalizer and AVIF sequence writer then own the output.
pub fn prepare_video_sticker(
    source: &mut SourceLease, trim: Option<TimeRangeRecord>, cancellation: &MediaCancellation,
) -> Result<PreparedImage> {
    let mut probe = source.inspect_video()?;
    validate_probe(&probe)?;
    let (start_us, end_us) = trim_range(probe.duration_us, trim)?;
    probe.duration_us = end_us - start_us;
    ensure!(
        probe.duration_us <= 5 * 60 * 1_000_000,
        "This video is too long to turn into a sticker."
    );
    if probe.hdr {
        super::alert(crate::platform::MediaAlert::HdrConvertedToSdr);
    }

    let frame_count =
        ((probe.duration_us.saturating_mul(u64::from(STICKER.max_fps)).saturating_add(999_999)
            / 1_000_000)
            .clamp(2, 600)) as u32;
    let frame_duration_ms = (probe.duration_us / u64::from(frame_count) / 1_000).max(10) as u32;
    let limits = crate::media::MediaRequest::resource_limits();
    // A 512px RGBA frame is 1 MiB. Long sticker timelines still need to fit
    // the same bounded FrameStore, so choose the largest edge that can hold
    // every requested frame before the adapter allocates pixels.
    let frame_bytes = limits.job_bytes / u64::from(frame_count);
    let bounded_edge = ((frame_bytes / 4) as f64).sqrt() as u32;
    let max_edge = STICKER.image.max_edge.min(bounded_edge.max(STICKER.image.emergency_edge));
    let mut frames = FrameStore::new(limits.frame_store_memory, limits.job_bytes);
    let mut dimensions = None;
    for index in 0..frame_count {
        cancellation.check()?;
        let timestamp_us =
            start_us + probe.duration_us.saturating_mul(u64::from(index)) / u64::from(frame_count);
        let frame = source.open_video_frame(VideoFrameRequestRecord { timestamp_us, max_edge })?;
        ensure!(
            !frame.rgba16,
            "This device cannot convert video frames to SDR pixels."
        );
        crate::media::validate_dimensions(frame.width, frame.height)?;
        if let Some((width, height)) = dimensions {
            ensure!(
                (frame.width, frame.height) == (width, height),
                "The video decoder changed frame dimensions."
            );
        } else {
            dimensions = Some((frame.width, frame.height));
        }
        frames.push(Frame::new(
            frame.pixels,
            frame.width,
            frame.height,
            PixelFormat::Rgba8,
            frame_duration_ms,
        )?)?;
    }
    let (width, height) =
        dimensions.ok_or_else(|| anyhow::anyhow!("The video has no readable frames."))?;
    image::prepare_animation_frames(DecodedFrames { width, height, frames }, STICKER)
}

impl PreparedVideo {
    pub(crate) fn size(&self) -> Result<u64> {
        self.file.size()
    }

    pub(crate) fn reader(&self) -> Result<std::fs::File> {
        self.file.reader()
    }
}


const MAX_LONG_EDGE: u32 = VIDEO.max_width;
const MAX_SHORT_EDGE: u32 = VIDEO.max_height;
const MAX_FRAME_RATE: u32 = VIDEO.max_fps;
const VIDEO_BITRATE: u32 = VIDEO.video_bitrate;
const AUDIO_BITRATE: u32 = 96_000;

pub(crate) fn plans(input: &VideoProbeRecord, hd: bool) -> Result<Vec<VideoEncodingPlanRecord>> {
    validate_probe(input)?;
    let mut candidates = Vec::new();
    let top: &[(u32, u32, u32, u32)] = if hd {
        &[(VIDEO_HD.max_width, VIDEO_HD.max_height, VIDEO_HD.max_fps, VIDEO_HD.video_bitrate),
          (VIDEO_HD.max_width, VIDEO_HD.max_height, VIDEO_HD.max_fps, 4_000_000)]
    } else { &[] };
    for (width, height, fps, bitrate) in top.iter().copied().chain([
        (MAX_LONG_EDGE, MAX_SHORT_EDGE, MAX_FRAME_RATE, VIDEO_BITRATE),
        (MAX_LONG_EDGE, MAX_SHORT_EDGE, MAX_FRAME_RATE, 1_500_000),
        (MAX_LONG_EDGE, MAX_SHORT_EDGE, MAX_FRAME_RATE, 1_000_000),
        (960, 540, MAX_FRAME_RATE, 1_000_000),
        (960, 540, 24, 800_000),
        (
            VIDEO.emergency_width,
            VIDEO.emergency_height,
            VIDEO.emergency_fps,
            VIDEO.emergency_video_bitrate,
        ),
    ]) {
        let (width, height) = fit(input.display_width, input.display_height, width, height);
        let candidate = VideoEncodingPlanRecord {
            width,
            height,
            max_frame_rate: fps,
            video_bitrate: bitrate,
            audio_bitrate: AUDIO_BITRATE,
            video_mime: "video/avc".into(),
            audio_mime: "audio/mp4a-latm".into(),
            keep_hdr: false,
        };
        if candidates.last().is_none_or(|previous: &VideoEncodingPlanRecord| {
            previous.width != candidate.width
                || previous.height != candidate.height
                || previous.max_frame_rate != candidate.max_frame_rate
                || previous.video_bitrate != candidate.video_bitrate
        }) {
            candidates.push(candidate);
        }
    }
    // HEVC carries HDR in 10 bits at the HD bitrate. A device that can't encode it falls through to SDR.
    if hd && input.hdr {
        let (width, height) = fit(input.display_width, input.display_height, VIDEO_HD.max_width, VIDEO_HD.max_height);
        candidates.insert(0, VideoEncodingPlanRecord {
            width, height, max_frame_rate: VIDEO_HD.max_fps, video_bitrate: VIDEO_HD.video_bitrate,
            audio_bitrate: AUDIO_BITRATE, video_mime: "video/hevc".into(), audio_mime: "audio/mp4a-latm".into(), keep_hdr: true,
        });
    }
    Ok(candidates)
}

pub(crate) fn prepare_video(
    source: &mut SourceLease, import_directory: &std::path::Path, trim: Option<TimeRangeRecord>,
    hd: bool, cancellation: &MediaCancellation,
) -> Result<PreparedVideo> {
    let profile: VideoProfile = if hd { VIDEO_HD } else { VIDEO };
    let mut input = source.inspect_video()?;
    keep_only(&mut input, trim)?;
    let mut last_error = None;

    for plan in plans(&input, hd)? {
        cancellation.check()?;
        // An HD clip can run to gigabytes, too much for a memfd held in RAM. A streamed one is
        // reopened for serving, which Android refuses for a memfd.
        let anonymous=if hd || cancellation.stream().is_some() {super::import::AnonymousFile::on_disk(import_directory)?} else {super::import::AnonymousFile::new()?};
        let output=anonymous.path().to_owned();
        let _served = cancellation.stream().map(|(conversation, target)| {
            crate::transfer::stream::publish(conversation, target, output.to_string_lossy().into_owned())
        });
        let result = (|| {
            let report = source.render_video(VideoRenderRequestRecord {
                plan: plan.clone(),
                output_path: output.to_string_lossy().into_owned(),
                trim,
            })?;
            cancellation.check()?;
            validate_output_with_audio_fallback(
                &input,
                &report.output,
                &plan,
                report.audio_removed,
            )?;
            let size = anonymous.size()?;
            ensure!(
                size > 0 && size <= profile.max_bytes,
                "The compressed video exceeds the send limit."
            );
            let poster = image::encode_sdr_still(
                DecodedStill {
                    rgba: report.poster.pixels,
                    width: report.poster.width,
                    height: report.poster.height,
                },
                POSTER,
            )?;
            if report.audio_removed {
                super::alert(crate::platform::MediaAlert::VideoAudioRemoved);
            }
            Ok(PreparedVideo {
                file:anonymous,
                width: report.output.display_width.round() as u32,
                height: report.output.display_height.round() as u32,
                duration_ms: (report.output.duration_us / 1_000).min(u64::from(u32::MAX)) as u32,
                poster: PreparedImage {
                    bytes: poster.bytes,
                    width: poster.width,
                    height: poster.height,
                    animated: false,
                    animation_fallback: false,
                },
            })
        })();
        match result {
            Ok(video) => {
                cancellation.check()?;
                return Ok(video);
            },
            Err(error) => {
                let _ = &output;
                last_error = Some(error);
            },
        }
    }
    Err(last_error.unwrap_or_else(|| anyhow::anyhow!("This video could not be compressed.")))
}

/// What is known of a video becomes what is known of the part that is kept.
fn keep_only(input: &mut VideoProbeRecord, trim: Option<TimeRangeRecord>) -> Result<()> {
    let (start_us, end_us) = trim_range(input.duration_us, trim)?;
    input.duration_us = end_us - start_us;
    if trim.is_none() { return Ok(()) }
    if let Some(long) = input.audio.as_mut().and_then(|it| it.duration_us.as_mut()) {
        *long = (*long).min(end_us).saturating_sub(start_us);
    }
    // The sound ended before this part.
    if input.audio.as_ref().is_some_and(|it| it.duration_us == Some(0)) {
        (input.audio, input.audio_tracks) = (None, 0);
    }
    Ok(())
}

fn trim_range(duration_us: u64, trim: Option<TimeRangeRecord>) -> Result<(u64, u64)> {
    let Some(trim) = trim else { return Ok((0, duration_us)) };
    let start_us = trim
        .start_ms
        .checked_mul(1_000)
        .ok_or_else(|| anyhow::anyhow!("The selected trim is invalid."))?;
    let end_us = trim
        .end_ms
        .checked_mul(1_000)
        .ok_or_else(|| anyhow::anyhow!("The selected trim is invalid."))?;
    ensure!(start_us < end_us && end_us <= duration_us, "The selected trim is outside this video.");
    Ok((start_us, end_us))
}

/// What an encode of a `width`×`height` source comes out as.
pub(crate) fn output_size(width: u32, height: u32, hd: bool) -> (u32, u32) {
    let profile = if hd { VIDEO_HD } else { VIDEO };
    fit(f64::from(width), f64::from(height), profile.max_width, profile.max_height)
}

/// Encoders land close to their target bitrate, so this is near the final size. An HD encode of a
/// small source reads as Standard and comes out larger.
pub(crate) fn estimated_size(width: u32, height: u32, duration_ms: u32) -> u64 {
    let hd = width.max(height) > VIDEO.max_width || width.min(height) > VIDEO.max_height;
    let bitrate = if hd { VIDEO_HD.video_bitrate } else { VIDEO_BITRATE } + AUDIO_BITRATE;
    u64::from(bitrate) * u64::from(duration_ms) / 8_000
}

fn fit(width: f64, height: f64, max_long_edge: u32, max_short_edge: u32) -> (u32, u32) {
    let (max_width, max_height) = if width >= height {
        (max_long_edge, max_short_edge)
    } else {
        (max_short_edge, max_long_edge)
    };
    let scale = 1.0_f64.min(f64::from(max_width) / width).min(f64::from(max_height) / height);
    let even = |edge: f64| ((edge * scale) as u32 / 2 * 2).max(2);
    (even(width), even(height))
}

fn validate_output_with_audio_fallback(
    input: &VideoProbeRecord, output: &VideoProbeRecord, plan: &VideoEncodingPlanRecord, audio_removed: bool,
) -> Result<()> {
    validate_probe(output)?;
    ensure!(
        is_mp4(output) && output.video_mime == plan.video_mime,
        "The compressed video has an unsupported format."
    );

    // Encoders may align a requested size upward. Accept one alignment block while
    // still enforcing our output ceiling and preserving orientation.
    const ALIGNMENT_ROUNDING: f64 = 15.0;
    ensure!(
        output.display_width <= f64::from(plan.width) + ALIGNMENT_ROUNDING
            && output.display_height <= f64::from(plan.height) + ALIGNMENT_ROUNDING
            && output.display_width.max(output.display_height) <= f64::from(VIDEO_HD.max_width)
            && output.display_width.min(output.display_height) <= f64::from(VIDEO_HD.max_height),
        "The encoder produced a larger video than requested."
    );
    let aspect_error = (output.display_width * input.display_height
        - output.display_height * input.display_width)
        .abs();
    ensure!(
        aspect_error <= input.display_width.max(input.display_height) * ALIGNMENT_ROUNDING,
        "The encoder changed the video's proportions."
    );

    // Compare the presentation timeline, not a raw track-header duration which can include
    // portions hidden by MP4 edit lists. The adapter uses the same parser as the encoder.
    ensure!(
        output.duration_us.abs_diff(input.duration_us) <= 250_000,
        "The compressed video's duration does not match the original."
    );
    if let Some(fps) = output.frame_rate {
        // Container readers can infer FPS from sample count divided by duration. A short
        // clip's last frame and integer rounding can exceed the nominal rate slightly.
        let rounding = (1_000_000.0 / output.duration_us as f64).max(0.5);
        ensure!(
            fps <= f64::from(plan.max_frame_rate) + rounding,
            "The encoder did not reduce the video's frame rate."
        );
    }
    match (&input.audio, &output.audio) {
        (Some(before), Some(after)) => {
            ensure!(
                after.mime == plan.audio_mime,
                "The compressed video's audio format is unsupported."
            );
            if let Some(encoded) = after.channels {
                ensure!(
                    (1..=2).contains(&encoded),
                    "The encoder produced unsupported audio channels."
                );
            }
            // These durations are optional presentation durations, never unadjusted mdhd values.
            if let (Some(original), Some(encoded)) = (before.duration_us, after.duration_us) {
                ensure!(
                    original.abs_diff(encoded) <= 250_000,
                    "The compressed video's audio duration does not match the original."
                );
            }
        },
        (None, None) => {},
        (Some(_), None) if audio_removed => {},
        (Some(_), None) => bail!("The compressed video is missing its audio."),
        (None, Some(_)) => bail!("The encoder added an unexpected audio track."),
    }
    if plan.keep_hdr {
        ensure!(output.hdr, "The encoder dropped the video's HDR.");
        return Ok(());
    }
    ensure!(!output.hdr, "The encoder did not tone-map the video to SDR.");
    ensure!(
        output.bit_depth.is_none_or(|depth| depth == 8),
        "The encoder did not produce eight-bit video."
    );
    Ok(())
}

fn is_mp4(probe: &VideoProbeRecord) -> bool {
    matches!(probe.container_mime.as_deref(), Some("video/mp4" | "application/mp4"))
}

fn validate_probe(probe: &VideoProbeRecord) -> Result<()> {
    ensure!(
        probe.video_tracks == 1 && probe.audio_tracks <= 1,
        "This video's tracks are not supported for compression."
    );
    ensure!(
        (probe.audio_tracks == 1) == probe.audio.is_some(),
        "The video's audio details could not be read."
    );
    ensure!(
        probe.display_width.is_finite()
            && probe.display_height.is_finite()
            && (2.0..=1_638_400.0).contains(&probe.display_width)
            && (2.0..=1_638_400.0).contains(&probe.display_height),
        "The video's dimensions could not be read."
    );
    ensure!(probe.duration_us > 0, "The video's duration could not be read.");
    ensure!(
        probe.frame_rate.is_none_or(|fps| fps.is_finite() && fps > 0.0),
        "The video's frame rate could not be read."
    );
    ensure!(
        probe.video_bitrate != Some(0) && probe.audio.as_ref().is_none_or(|a| a.bitrate != Some(0)),
        "The video's bitrate could not be read."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use crate::media::{
        ports::{DecodedImageFrameRecord, MediaSource, SourceLease, VideoRenderReportRecord},
    };

    use super::*;

    fn source() -> VideoProbeRecord {
        VideoProbeRecord {
            container_mime: Some("video/mp4".into()),
            video_mime: "video/avc".into(),
            video_tracks: 1,
            audio_tracks: 0,
            display_width: 1080.0,
            display_height: 2340.0,
            duration_us: 10_000_000,
            frame_rate: Some(30.0),
            video_bitrate: Some(8_000_000),
            audio: None,
            hdr: false,
            dynamic_hdr: false,
            color_primaries: Some(1),
            color_transfer: Some(1),
            full_range: Some(false),
            bit_depth: Some(8),
            hdr_static_metadata: None,
        }
    }

    #[test]
    fn trim_is_bounded_by_the_source_presentation_timeline() {
        assert_eq!(trim_range(10_000_000, Some(TimeRangeRecord { start_ms: 2_000, end_ms: 7_500 })).unwrap(), (2_000_000, 7_500_000));
        assert!(trim_range(10_000_000, Some(TimeRangeRecord { start_ms: 7_500, end_ms: 10_001 })).is_err());
        assert!(trim_range(10_000_000, Some(TimeRangeRecord { start_ms: 1_000, end_ms: 1_000 })).is_err());
    }

    #[test]
    fn portrait_codec_alignment_is_accepted_but_rotation_and_oversizing_are_not() {
        let source = source();
        let plan = plans(&source, false).unwrap().remove(0);
        assert_eq!((plan.width, plan.height), (590, 1280));
        let mut encoded = source.clone();
        encoded.display_width = 592.0;
        encoded.display_height = 1280.0;
        validate_output_with_audio_fallback(&source, &encoded, &plan, false).unwrap();
        encoded.display_width = 1280.0;
        encoded.display_height = 592.0;
        assert!(validate_output_with_audio_fallback(&source, &encoded, &plan, false).is_err());
        encoded.display_width = 1080.0;
        encoded.display_height = 2340.0;
        assert!(validate_output_with_audio_fallback(&source, &encoded, &plan, false).is_err());
    }

    #[test]
    fn short_clip_frame_rate_rounding_does_not_accept_a_60_fps_output() {
        let mut source = source();
        source.duration_us = 1_000_000;
        let plan = plans(&source, false).unwrap().remove(0);
        let mut encoded = source.clone();
        encoded.display_width = 592.0;
        encoded.display_height = 1280.0;
        encoded.frame_rate = Some(31.0);
        validate_output_with_audio_fallback(&source, &encoded, &plan, false).unwrap();
        encoded.frame_rate = Some(60.0);
        assert!(validate_output_with_audio_fallback(&source, &encoded, &plan, false).is_err());
        encoded.frame_rate = Some(30.0);
        encoded.duration_us = 400_000;
        assert!(validate_output_with_audio_fallback(&source, &encoded, &plan, false).is_err());
    }

    #[test]
    fn the_sound_is_trimmed_with_the_pictures() {
        let kept = |sound_us, start_ms, end_ms| {
            let mut input = source();
            input.duration_us = 6_000_000;
            input.audio = Some(VideoAudioProbeRecord { mime: "audio/mp4a-latm".into(), duration_us: sound_us, bitrate: None, channels: Some(2) });
            input.audio_tracks = 1;
            keep_only(&mut input, Some(TimeRangeRecord { start_ms, end_ms })).unwrap();
            (input.duration_us, input.audio.map(|it| it.duration_us), input.audio_tracks)
        };
        assert_eq!(kept(Some(6_000_000), 1_200, 5_000), (3_800_000, Some(Some(3_800_000)), 1));
        assert_eq!(kept(Some(2_000_000), 1_200, 5_000), (3_800_000, Some(Some(800_000)), 1));
        assert_eq!(kept(Some(1_000_000), 1_200, 5_000), (3_800_000, None, 0));
        assert_eq!(kept(None, 1_200, 5_000), (3_800_000, Some(None), 1));
    }

    #[test]
    fn unknown_optional_audio_metadata_is_not_a_failed_encode_but_missing_audio_is() {
        let mut source = source();
        source.audio = Some(VideoAudioProbeRecord {
            mime: "audio/mp4a-latm".into(),
            duration_us: None,
            bitrate: Some(192_000),
            channels: Some(2),
        });
        source.audio_tracks = 1;
        let plan = plans(&source, false).unwrap().remove(0);
        let mut encoded = source.clone();
        encoded.display_width = 592.0;
        encoded.display_height = 1280.0;
        encoded.audio.as_mut().unwrap().channels = None;
        validate_output_with_audio_fallback(&source, &encoded, &plan, false).unwrap();
        encoded.audio = None;
        encoded.audio_tracks = 0;
        assert_eq!(
            validate_output_with_audio_fallback(&source, &encoded, &plan, false)
                .unwrap_err()
                .to_string(),
            "The compressed video is missing its audio."
        );
        validate_output_with_audio_fallback(&source, &encoded, &plan, true).unwrap();
    }

    #[test]
    fn hdr_input_is_tone_mapped_to_eight_bit_sdr() {
        let mut source = source();
        source.hdr = true;
        source.video_mime = "video/hevc".into();
        source.color_transfer = Some(16);
        source.color_primaries = Some(9);
        source.bit_depth = Some(10);
        source.hdr_static_metadata = Some(vec![0, 1, 2, 3]);
        let plan = plans(&source, false).unwrap().remove(0);
        let mut encoded = source.clone();
        encoded.video_mime = "video/avc".into();
        encoded.display_width = 592.0;
        encoded.display_height = 1280.0;
        encoded.hdr = false;
        encoded.bit_depth = Some(8);
        encoded.color_transfer = Some(1);
        encoded.color_primaries = Some(1);
        encoded.hdr_static_metadata = None;
        validate_output_with_audio_fallback(&source, &encoded, &plan, false).unwrap();
        encoded.hdr = true;
        assert!(validate_output_with_audio_fallback(&source, &encoded, &plan, false).is_err());
        encoded.hdr = false;
        encoded.bit_depth = Some(10);
        assert!(validate_output_with_audio_fallback(&source, &encoded, &plan, false).is_err());
    }

    #[test]
    fn plans_are_ordered_from_target_to_emergency() {
        let plans = plans(&source(), false).unwrap();
        assert_eq!(plans.first().unwrap().video_bitrate, VIDEO_BITRATE);
        assert_eq!(plans.last().unwrap().video_bitrate, VIDEO.emergency_video_bitrate);
        assert!(plans.iter().all(|plan| !plan.keep_hdr && plan.video_mime == "video/avc"));
    }

    #[test]
    fn hd_of_an_hdr_source_tries_hdr_first_then_sdr() {
        let mut hdr = source();
        hdr.hdr = true;
        let plans = plans(&hdr, true).unwrap();
        assert!(plans[0].keep_hdr && plans[0].video_mime == "video/hevc");
        assert!(plans[1..].iter().all(|plan| !plan.keep_hdr && plan.video_mime == "video/avc"));
        assert!(super::plans(&hdr, false).unwrap().iter().all(|plan| !plan.keep_hdr));
    }

    #[test]
    fn portrait_video_keeps_the_profile_long_edge() {
        let mut portrait = source();
        portrait.display_width = 1_080.0;
        portrait.display_height = 1_920.0;
        let plan = plans(&portrait, false).unwrap().remove(0);
        assert_eq!((plan.width, plan.height), (720, 1280));
    }

    struct RenderingSource {
        renders: Arc<Mutex<u32>>,
        length: Option<u64>,
    }

    impl MediaSource for RenderingSource {
        fn length(&self) -> Result<Option<u64>> {
            Ok(self.length)
        }

        fn read(&mut self, _offset: u64, _max_bytes: u32) -> Result<Vec<u8>> {
            bail!("Video preparation must not scan or copy the encoded source.")
        }

        fn release(&mut self) {}

        fn inspect_video(&mut self) -> Result<VideoProbeRecord> {
            Ok(source())
        }

        fn render_video(&mut self, request: VideoRenderRequestRecord) -> Result<VideoRenderReportRecord> {
            std::fs::write(&request.output_path, [7_u8; 64])?;
            let mut output = source();
            output.container_mime = Some("video/mp4".into());
            output.display_width = request.plan.width.into();
            output.display_height = request.plan.height.into();
            output.video_bitrate = Some(request.plan.video_bitrate);
            let attempt = {
                let mut renders = self.renders.lock().unwrap();
                *renders += 1;
                *renders
            };
            if attempt == 1 {
                output.duration_us /= 2;
            }
            Ok(VideoRenderReportRecord {
                output,
                poster: DecodedImageFrameRecord {
                    pixels: vec![3, 4, 5, 255],
                    width: 1,
                    height: 1,
                    rgba16: false,
                    source_is_hdr: false,
                },
                audio_removed: false,
            })
        }
    }

    #[test]
    fn preparation_retries_rejected_rungs_and_owns_only_the_accepted_candidate() {
        for length in [Some(4 * 1024 * 1024 * 1024), None] {
            let directory = tempfile::tempdir().unwrap();
            let renders = Arc::new(Mutex::new(0));
            let mut source = SourceLease::open(Box::new(RenderingSource {
                renders: renders.clone(), length,
            })).unwrap();
            let video = prepare_video(&mut source, directory.path(), None, false, &MediaCancellation::default()).unwrap();
            assert_eq!(*renders.lock().unwrap(), 2);
            assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
            assert_eq!({ let mut bytes = Vec::new(); std::io::Read::read_to_end(&mut video.reader().unwrap(), &mut bytes).unwrap(); bytes }, vec![7;64]);
            assert_eq!(video.poster.width, 1);
            assert_eq!(video.duration_ms, 10_000);
            drop(video);
            assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
        }
    }

    struct StickerSource {
        opened: Arc<Mutex<u32>>,
    }

    impl MediaSource for StickerSource {
        fn length(&self) -> Result<Option<u64>> {
            Ok(Some(1_024))
        }

        fn read(&mut self, _offset: u64, _max_bytes: u32) -> Result<Vec<u8>> {
            Ok(Vec::new())
        }

        fn release(&mut self) {}

        fn inspect_video(&mut self) -> Result<VideoProbeRecord> {
            let mut probe = source();
            probe.duration_us = 100_000;
            Ok(probe)
        }

        fn open_video_frame(&mut self, request: VideoFrameRequestRecord) -> Result<DecodedImageFrameRecord> {
            assert_eq!(request.max_edge, STICKER.image.max_edge);
            *self.opened.lock().unwrap() += 1;
            Ok(DecodedImageFrameRecord {
                pixels: [request.timestamp_us as u8, 0, 0, 255].repeat(32 * 32),
                width: 32,
                height: 32,
                rgba16: false,
                source_is_hdr: false,
            })
        }
    }

    #[test]
    fn video_sticker_samples_frames_before_writing_an_animated_avif() {
        let opened = Arc::new(Mutex::new(0));
        let mut source =
            SourceLease::open(Box::new(StickerSource { opened: opened.clone() })).unwrap();
        let sticker = prepare_video_sticker(&mut source, None, &MediaCancellation::default()).unwrap();
        assert_eq!(*opened.lock().unwrap(), 2);
        assert!(sticker.animated);
        assert_eq!(image::inspect(&sticker.bytes).unwrap(), image::ImageKind::Avif);
    }

    #[test]
    fn long_video_sticker_reduces_the_decode_edge_before_frame_storage() {
        let frame_count = 600_u32;
        let limits = crate::media::MediaRequest::resource_limits();
        let frame_bytes = limits.job_bytes / u64::from(frame_count);
        let edge = ((frame_bytes / 4) as f64).sqrt() as u32;
        assert!(edge < STICKER.image.max_edge);
        assert!(edge >= STICKER.image.emergency_edge);
    }
}
