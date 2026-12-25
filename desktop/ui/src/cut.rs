//! Pictures made ready to draw.

use gpui::Bounds;
use gpui::RenderImage;
use gpui::point;
use gpui::px;
use gpui::size;
use image::DynamicImage;
use image::Frame;
use image::RgbaImage;
use image::imageops::FilterType;

use crate::Squircle;

/// What every graphics card takes.
const WIDEST: f32 = 8192.;

/// Fills the wanted size, and cuts the corners off. Without corners all of it is kept.
pub fn cut(all: RgbaImage, (w, h): (u32, u32), radii: [f32; 4]) -> Option<RenderImage> {
    let (wide, tall) = all.dimensions();
    if wide == 0 || tall == 0 {
        return None;
    }
    let (w, h) = (w.max(1), h.max(1));
    let whole = radii == [0.; 4];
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
    let edge = Squircle::uneven(Bounds::new(point(px(0.), px(0.)), size(px(w as f32), px(h as f32))), radii);
    let near = radii.iter().fold(0., |a: f32, b| a.max(*b)) * 1.7;
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        pixel.0.swap(0, 2);
        let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
        if near > 0. && fx.min(w as f32 - fx) <= near && fy.min(h as f32 - fy) <= near {
            let inside = (edge.depth(point(px(fx), px(fy))) + 0.5).clamp(0., 1.);
            pixel.0[3] = (pixel.0[3] as f32 * inside) as u8;
        }
    }
    Some(RenderImage::new([Frame::new(image)]))
}
