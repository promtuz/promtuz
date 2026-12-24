//! Theme and components for the desktop app. Knows nothing about libcore: components take plain
//! values and callbacks.

mod assets;
mod motion;
mod qr;
mod squircle;
mod text_field;
mod theme;

use gpui::App;

pub use assets::Assets;
pub use assets::LOGO;
pub use assets::icon;
pub use motion::Motion;
pub use motion::mix;
pub use qr::Face;
pub use qr::Qr;
pub use qr::noise;
pub use squircle::Squircle;
pub use squircle::surface;
pub use text_field::FieldEvent;
pub use text_field::TextField;
pub use theme::Theme;

/// The face for titles; everything else uses the system's.
pub const DISPLAY: &str = "TT Commons Pro";

pub fn init(cx: &mut App) {
    let display = include_bytes!("../../../android/app/src/main/res/font/ttcommonspro_demibold.ttf");
    if let Err(error) = cx.text_system().add_fonts(vec![display.as_slice().into()]) {
        eprintln!("the title font didn't load: {error:#}");
    }
    text_field::bind_keys(cx);
}
