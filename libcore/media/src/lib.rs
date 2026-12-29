//! Source-aware image processing shared by photos, stickers and avatars.

mod avif;
pub mod frames;
pub mod image;
pub mod import;
mod job;
pub mod policy;
pub mod ports;
pub mod video;
pub mod voice;

pub use avif::AvifContentLightLevelRecord;
pub use avif::AvifInfoRecord;
pub use avif::AvifMasteringDisplayRecord;
pub use avif::inspect_avif;
pub use job::{MediaCancellation, MediaJob, PreparedMedia};
pub use policy::ImageCropRecord;
pub use policy::MediaRequest;
pub use policy::TimeRangeRecord;

use anyhow::Result;
use std::sync::OnceLock;

#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaAlert {
    AnimationSimplified,
    HdrConvertedToSdr,
    VideoAudioRemoved,
}

pub static ON_ALERT: OnceLock<fn(MediaAlert)> = OnceLock::new();

fn alert(alert: MediaAlert) {
    if let Some(on_alert) = ON_ALERT.get() {
        on_alert(alert);
    }
}

const MAX_IMAGE_PIXELS: u64 = 32_000_000;
const MAX_IMAGE_EDGE: u32 = 16_384;

fn validate_dimensions(width: u32, height: u32) -> Result<()> {
    anyhow::ensure!(width > 0 && height > 0, "zero image dimension");
    anyhow::ensure!(
        width <= MAX_IMAGE_EDGE
            && height <= MAX_IMAGE_EDGE
            && u64::from(width) * u64::from(height) <= MAX_IMAGE_PIXELS,
        "Image dimensions exceed the decoding limit"
    );
    Ok(())
}

uniffi::setup_scaffolding!();
