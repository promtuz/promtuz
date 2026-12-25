use image::RgbaImage;
use pz::api::media::inspect_avif;
use pz::api::profile;
use pz::media::image::decode_avif_sdr;

/// The photo of a person, by key, or of a group, by id. Blocks.
pub fn photo_of(key: &[u8]) -> Option<RgbaImage> {
    let avif = if key.len() == 32 { profile::avatar_of(key.to_vec()) } else { profile::group_picture(key.to_vec()) };
    photo(&avif.ok()??)
}

/// Ours are 256. Others may send anything.
const LARGEST: u32 = 1024;

pub fn photo(avif: &[u8]) -> Option<RgbaImage> {
    let info = inspect_avif(avif.to_vec()).ok()??;
    if info.width.max(info.height).max(info.max_coded_edge) > LARGEST {
        return None;
    }
    let still = decode_avif_sdr(avif, u32::MAX).ok()?;
    RgbaImage::from_raw(still.width, still.height, still.rgba)
}
