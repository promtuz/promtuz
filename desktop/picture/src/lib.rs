//! Changes a picture: crops and turns it, cuts out what is on it and writes on it.

mod cut;
mod edit;
mod words;

use anyhow::Result;
use image::RgbaImage;
use png::BitDepth;
use png::ColorType;
use png::Compression;
use png::Encoder;

pub use crate::cut::Guess;
pub use crate::cut::Kind;
pub use crate::cut::Stroke;
pub use crate::cut::paint;
pub use crate::cut::rough;
pub use crate::edit::Edit;
pub use crate::edit::Text;
pub use crate::edit::View;
pub use crate::words::SIZE;
pub use crate::words::words;

/// A PNG of these, each with how many milliseconds it is shown.
pub fn png(count: usize, frames: impl Iterator<Item = Result<(RgbaImage, u32)>>) -> Result<Vec<u8>> {
    let (mut out, mut frames) = (vec![], frames.peekable());
    let Some(Ok((first, _))) = frames.peek() else { anyhow::bail!("no picture") };
    let mut encoder = Encoder::new(&mut out, first.width(), first.height());
    encoder.set_color(ColorType::Rgba);
    encoder.set_depth(BitDepth::Eight);
    // ponytail: core refuses over 100 MB, which a moving one of a minute or more could reach. Hand core the frames then.
    encoder.set_compression(Compression::Fast);
    if count > 1 {
        encoder.set_animated(count as u32, 0)?;
    }
    let mut writer = encoder.write_header()?;
    for frame in frames {
        let (frame, ms) = frame?;
        if count > 1 {
            writer.set_frame_delay(ms.min(u16::MAX.into()) as u16, 1000)?;
        }
        writer.write_image_data(&frame)?;
    }
    writer.finish()?;
    Ok(out)
}
