//! Writes words with an edge around them.

use std::sync::Arc;
use std::sync::LazyLock;

use image::Rgba;
use image::RgbaImage;
use resvg::tiny_skia::Pixmap;
use resvg::usvg::Options;
use resvg::usvg::Transform;
use resvg::usvg::Tree;
use resvg::usvg::fontdb::Database;

/// How tall the letters are drawn. They are scaled from there.
pub const SIZE: f32 = 128.;
const FACE: &[u8] = include_bytes!("../../../android/app/src/main/res/font/ttcommonspro_demibold.ttf");

static FONTS: LazyLock<Arc<Database>> = LazyLock::new(|| {
    let mut fonts = Database::new();
    fonts.load_system_fonts();
    fonts.load_font_data(FACE.to_vec());
    Arc::new(fonts)
});

/// Blocks, the first time for as long as it takes to look at every font.
pub fn words(text: &str, [r, g, b]: [u8; 3]) -> Option<RgbaImage> {
    let text: String = text.chars().filter(|it| !it.is_control()).collect();
    let text = text.trim().replace('&', "&amp;").replace('<', "&lt;");
    let edge = if r as u32 + g as u32 + b as u32 > 120 { "#101113" } else { "#ffffff" };
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"><text font-family="TT Commons Pro" font-weight="600" font-size="{SIZE}" fill="#{r:02x}{g:02x}{b:02x}" stroke="{edge}" stroke-width="26" stroke-linejoin="round" paint-order="stroke">{text}</text></svg>"##
    );
    let tree = Tree::from_str(&svg, &Options { fontdb: FONTS.clone(), ..Options::default() }).ok()?;
    let bounds = tree.root().abs_stroke_bounding_box();
    let mut map = Pixmap::new(bounds.width().ceil() as u32 + 2, bounds.height().ceil() as u32 + 2)?;
    resvg::render(&tree, Transform::from_translate(1. - bounds.left(), 1. - bounds.top()), &mut map.as_mut());
    let (wide, tall) = (map.width(), map.height());
    let pixels = map.pixels().iter().map(|it| it.demultiply());
    let mut image = RgbaImage::new(wide, tall);
    image.pixels_mut().zip(pixels).for_each(|(to, it)| *to = Rgba([it.red(), it.green(), it.blue(), it.alpha()]));
    Some(image)
}
