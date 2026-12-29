use std::io::Write;
use std::fs::File;

use anyhow::{Result, bail, ensure};

use super::{
    policy::{MAX_SOURCE_BYTES, TimeRangeRecord},
    job::MediaCancellation,
    video::{VideoEncodingPlanRecord, VideoProbeRecord},
};

pub const READ_CHUNK_BYTES: u32 = 1024 * 1024;

/// The platform receives a core-selected decode target, never a quality or
/// output-format decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Record)]
pub struct ImageFrameRequestRecord {
    pub max_edge: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Record)]
pub struct ImageProbeRecord {
    pub width: u32,
    pub height: u32,
    pub animated: bool,
    pub source_is_hdr: bool,
}

/// A single oriented platform-decoded frame. Animated platform formats fall
/// back to their first displayed frame until their frame source is available.
#[derive(uniffi::Record)]
pub struct DecodedImageFrameRecord {
    pub pixels: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub rgba16: bool,
    pub source_is_hdr: bool,
}

/// Core owns the requested rendition and output lease. The adapter receives no
/// source path: it renders from the source lease it already owns.
#[derive(Clone, Debug, uniffi::Record)]
pub struct VideoRenderRequestRecord {
    pub output_path: String,
    pub plan: VideoEncodingPlanRecord,
    pub trim: Option<TimeRangeRecord>,
}

/// One bounded, displayed video frame. Core chooses the sampling timeline and
/// output edge; the platform only decodes pixels from its opaque source lease.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Record)]
pub struct VideoFrameRequestRecord {
    pub timestamp_us: u64,
    pub max_edge: u32,
}

/// The adapter must inspect the MP4 it just wrote and decode its displayed
/// poster frame. Core validates both before either artifact can be staged.
#[derive(uniffi::Record)]
pub struct VideoRenderReportRecord {
    pub output: VideoProbeRecord,
    pub poster: DecodedImageFrameRecord,
    pub audio_removed: bool,
}

pub trait MediaSource: Send {
    /// The encoded length when known. Image imports are capped; video stays
    /// in the adapter and need not be copied or scanned by core.
    fn length(&self) -> Result<Option<u64>>;
    fn read(&mut self, offset: u64, max_bytes: u32) -> Result<Vec<u8>>;
    fn release(&mut self);

    fn check(&mut self) -> Result<()> {
        Ok(())
    }

    fn file(&mut self) -> Option<File> {
        None
    }

    fn inspect_image(&mut self) -> Result<ImageProbeRecord> {
        bail!("This image format needs a platform decoder.")
    }

    fn decode_image(&mut self, _request: ImageFrameRequestRecord) -> Result<DecodedImageFrameRecord> {
        bail!("This image format needs a platform decoder.")
    }

    fn inspect_video(&mut self) -> Result<VideoProbeRecord> {
        bail!("This video format needs a platform decoder.")
    }

    fn open_video_frame(&mut self, _request: VideoFrameRequestRecord) -> Result<DecodedImageFrameRecord> {
        bail!("This device cannot decode video frames.")
    }

    fn render_video(&mut self, _request: VideoRenderRequestRecord) -> Result<VideoRenderReportRecord> {
        bail!("This device cannot prepare video.")
    }
}

pub struct SourceLease {
    source: Option<Box<dyn MediaSource>>,
    length: Option<u64>,
    cancellation: Option<MediaCancellation>,
}

impl SourceLease {
    pub fn open(source: Box<dyn MediaSource>) -> Result<Self> {
        let length = source.length()?;
        if let Some(length) = length {
            ensure!(length > 0, "The selected file is empty.");
        }
        Ok(Self { source: Some(source), length, cancellation: None })
    }

    pub(crate) fn set_cancellation(&mut self, cancellation: MediaCancellation) {
        self.cancellation = Some(cancellation);
    }

    fn check_cancelled(&self) -> Result<()> {
        if let Some(cancellation) = &self.cancellation { cancellation.check()? }
        Ok(())
    }

    pub(crate) fn ensure_live(&mut self) -> Result<()> {
        self.check_cancelled()?;
        self.source.as_deref_mut().expect("released source").check()
    }

    pub(crate) fn file(&mut self) -> Option<File> {
        self.source.as_deref_mut().expect("released source").file()
    }

    pub fn read_chunk(&mut self, offset: u64, max_bytes: u32) -> Result<Vec<u8>> {
        self.check_cancelled()?;
        if let Some(length) = self.length {
            ensure!(offset <= length, "source offset is out of range");
        }
        ensure!(max_bytes <= READ_CHUNK_BYTES, "source read exceeds the 1 MiB adapter limit");
        let requested = self
            .length
            .map_or(u64::from(max_bytes), |length| length - offset)
            .min(u64::from(max_bytes));
        let bytes =
            self.source.as_deref_mut().expect("released source").read(offset, requested as u32)?;
        ensure!(
            u64::try_from(bytes.len())? <= requested,
            "source returned more bytes than requested"
        );
        Ok(bytes)
    }

    /// Copies an image in bounded reads. `file` must be a new private file.
    pub fn copy_to(&mut self, file: &mut File) -> Result<u64> {
        if let Some(length) = self.length {
            ensure!(length <= MAX_SOURCE_BYTES, "The image exceeds the 100 MiB import limit.");
        }
        let mut copied = 0_u64;
        loop {
            if self.length == Some(copied) {
                break;
            }
            if self.length.is_none() && copied == MAX_SOURCE_BYTES {
                ensure!(
                    self.read_chunk(copied, 1)?.is_empty(),
                    "The selected file exceeds the 100 MiB import limit."
                );
                break;
            }
            let remaining = MAX_SOURCE_BYTES - copied;
            let requested = remaining.min(u64::from(READ_CHUNK_BYTES)) as u32;
            let chunk = self.read_chunk(copied, requested)?;
            if chunk.is_empty() {
                break;
            }
            let chunk_len = u64::try_from(chunk.len())?;
            ensure!(chunk_len <= remaining, "The selected file exceeds the 100 MiB import limit.");
            file.write_all(&chunk)?;
            copied += chunk_len;
        }
        ensure!(copied > 0, "The selected file is empty.");
        if let Some(length) = self.length {
            ensure!(copied == length, "source ended before its reported length");
        }
        Ok(copied)
    }

    /// Enforces the image input limit, including platform-decoded images that
    /// do not need a private copy. Never scan a video just to learn its size.
    pub fn image_size(&mut self) -> Result<u64> {
        if let Some(length) = self.length {
            ensure!(length <= MAX_SOURCE_BYTES, "The image exceeds the 100 MiB import limit.");
            return Ok(length);
        }
        let mut length = 0_u64;
        loop {
            if length == MAX_SOURCE_BYTES {
                ensure!(
                    self.read_chunk(length, 1)?.is_empty(),
                    "The selected file exceeds the 100 MiB import limit."
                );
                break;
            }
            let requested = (MAX_SOURCE_BYTES - length).min(u64::from(READ_CHUNK_BYTES)) as u32;
            let bytes = self.read_chunk(length, requested)?;
            if bytes.is_empty() {
                break;
            }
            length = length
                .checked_add(u64::try_from(bytes.len())?)
                .ok_or_else(|| anyhow::anyhow!("source length overflow"))?;
        }
        ensure!(length > 0, "The selected file is empty.");
        self.length = Some(length);
        Ok(length)
    }

    /// Transfer manifests support up to 64 GiB; document staging preserves that contract.
    pub(crate) fn attachment_size(&mut self)->Result<u64> {
        const LIMIT:u64=64*1024*1024*1024;
        if let Some(size)=self.length {ensure!(size<=LIMIT,"The file exceeds the transfer limit");return Ok(size)}
        let mut size=0;
        loop {
            let bytes=self.read_chunk(size,(LIMIT-size).min(READ_CHUNK_BYTES as u64).max(1) as u32)?;
            if bytes.is_empty(){break}
            size+=bytes.len() as u64;ensure!(size<=LIMIT,"The file exceeds the transfer limit");
        }
        ensure!(size>0,"The selected file is empty");self.length=Some(size);Ok(size)
    }

    pub fn decode_image(&mut self, request: ImageFrameRequestRecord) -> Result<DecodedImageFrameRecord> {
        self.check_cancelled()?;
        self.source.as_deref_mut().expect("released source").decode_image(request)
    }

    pub fn inspect_image(&mut self) -> Result<ImageProbeRecord> {
        self.check_cancelled()?;
        self.source.as_deref_mut().expect("released source").inspect_image()
    }

    pub fn inspect_video(&mut self) -> Result<VideoProbeRecord> {
        self.check_cancelled()?;
        self.source.as_deref_mut().expect("released source").inspect_video()
    }

    pub fn open_video_frame(&mut self, request: VideoFrameRequestRecord) -> Result<DecodedImageFrameRecord> {
        self.check_cancelled()?;
        self.source.as_deref_mut().expect("released source").open_video_frame(request)
    }

    pub fn render_video(&mut self, request: VideoRenderRequestRecord) -> Result<VideoRenderReportRecord> {
        self.check_cancelled()?;
        self.source.as_deref_mut().expect("released source").render_video(request)
    }

    pub fn known_length(&self) -> Option<u64> {
        self.length
    }

    pub fn release(mut self) {
        self.release_inner();
    }

    fn release_inner(&mut self) {
        if let Some(mut source) = self.source.take() {
            source.release();
        }
    }
}

impl Drop for SourceLease {
    fn drop(&mut self) {
        self.release_inner();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    struct Source {
        bytes: Vec<u8>,
        reads: Arc<Mutex<Vec<u32>>>,
        releases: Arc<Mutex<u32>>,
    }

    impl MediaSource for Source {
        fn length(&self) -> Result<Option<u64>> {
            Ok(Some(self.bytes.len() as u64))
        }

        fn read(&mut self, offset: u64, max_bytes: u32) -> Result<Vec<u8>> {
            self.reads.lock().unwrap().push(max_bytes);
            let offset = usize::try_from(offset)?;
            Ok(self.bytes[offset..offset + usize::try_from(max_bytes)?].to_vec())
        }

        fn release(&mut self) {
            *self.releases.lock().unwrap() += 1;
        }
    }

    #[test]
    fn source_copy_is_chunked_and_released_once() {
        let reads = Arc::new(Mutex::new(Vec::new()));
        let releases = Arc::new(Mutex::new(0));
        let bytes = vec![7; READ_CHUNK_BYTES as usize + 9];
        let source =
            Source { bytes: bytes.clone(), reads: reads.clone(), releases: releases.clone() };
        let mut lease = SourceLease::open(Box::new(source)).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("source");
        let mut output = File::create(&path).unwrap();
        assert_eq!(lease.copy_to(&mut output).unwrap(), bytes.len() as u64);
        drop(output);
        assert_eq!(std::fs::read(path).unwrap(), bytes);
        assert_eq!(*reads.lock().unwrap(), vec![READ_CHUNK_BYTES, 9]);
        lease.release();
        assert_eq!(*releases.lock().unwrap(), 1);
    }

    #[test]
    fn source_cannot_bypass_the_import_cap() {
        let reads = Arc::new(Mutex::new(Vec::new()));
        let releases = Arc::new(Mutex::new(0));
        let source = Source { bytes: vec![0; 1], reads, releases: releases.clone() };
        let mut lease = SourceLease::open(Box::new(source)).unwrap();
        assert!(lease.read_chunk(0, READ_CHUNK_BYTES + 1).is_err());
        drop(lease);
        assert_eq!(*releases.lock().unwrap(), 1);
    }

    #[test]
    fn unknown_length_stops_at_the_import_cap() {
        struct Endless;

        impl MediaSource for Endless {
        fn length(&self) -> Result<Option<u64>> { Ok(None) }

            fn read(&mut self, _offset: u64, max_bytes: u32) -> Result<Vec<u8>> {
                Ok(vec![0; (max_bytes as usize / 2).max(1)])
            }

            fn release(&mut self) {}
        }

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("source");
        let mut lease = SourceLease::open(Box::new(Endless)).unwrap();
        assert!(lease.image_size().is_err());
        assert!(lease.copy_to(&mut File::create(path).unwrap()).is_err());
    }

    #[test]
    fn oversized_image_import_is_refused_before_copying() {
        struct Large;

        impl MediaSource for Large {
            fn length(&self) -> Result<Option<u64>> { Ok(Some(MAX_SOURCE_BYTES + 1)) }
            fn read(&mut self, _offset: u64, _max_bytes: u32) -> Result<Vec<u8>> {
                panic!("An oversized image must be refused before reading it.")
            }
            fn release(&mut self) {}
        }

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("image");
        let mut lease = SourceLease::open(Box::new(Large)).unwrap();
        assert!(lease.image_size().is_err());
        assert!(lease.copy_to(&mut File::create(&path).unwrap()).is_err());
        assert_eq!(std::fs::metadata(path).unwrap().len(), 0);
    }

    #[test]
    fn unknown_length_can_be_measured_without_an_unbounded_read() {
        struct Unknown(Vec<u8>);

        impl MediaSource for Unknown {
            fn length(&self) -> Result<Option<u64>> {
                Ok(None)
            }
            fn read(&mut self, offset: u64, max_bytes: u32) -> Result<Vec<u8>> {
                let start = usize::try_from(offset)?;
                let end = (start + max_bytes as usize).min(self.0.len());
                Ok(self.0[start..end].to_vec())
            }
            fn release(&mut self) {}
        }

        let mut lease = SourceLease::open(Box::new(Unknown(vec![1; READ_CHUNK_BYTES as usize + 1]))).unwrap();
        assert_eq!(lease.image_size().unwrap(), u64::from(READ_CHUNK_BYTES) + 1);
        assert_eq!(lease.known_length(), Some(u64::from(READ_CHUNK_BYTES) + 1));
    }
}
