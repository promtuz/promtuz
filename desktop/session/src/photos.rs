use image::RgbaImage;
use pz::api::profile;
use pz::media::image::decode_avatar;

/// The photo of a person, by key, or of a group, by id. Blocks.
pub fn photo_of(key: &[u8]) -> Option<RgbaImage> {
    let avif = if key.len() == 32 { profile::avatar_of(key.to_vec()) } else { profile::group_picture(key.to_vec()) };
    photo(&avif.ok()??)
}

pub fn photo(avif: &[u8]) -> Option<RgbaImage> {
    let still = decode_avatar(avif).ok()?;
    RgbaImage::from_raw(still.width, still.height, still.rgba)
}
