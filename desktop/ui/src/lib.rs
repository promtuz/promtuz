//! Theme and components for the desktop app. Knows nothing about libcore: components take plain
//! values and callbacks.

mod assets;
mod avatar;
mod motion;
mod paragraph;
mod popup;
mod qr;
mod squircle;
mod text_field;
mod theme;

use gpui::App;
use gpui::actions;

pub use assets::Assets;
pub use assets::LOGO;
pub use assets::icon;
pub use avatar::Portrait;
pub use avatar::avatar;
pub use avatar::avatar_color;
pub use avatar::avatar_letters;
pub use avatar::avatar_radius;
pub use avatar::fill_avatar;
pub use avatar::saved_avatar;
pub use motion::Motion;
pub use motion::frame_time;
pub use motion::half;
pub use motion::mix;
pub use paragraph::Paragraph;
pub use popup::Choice;
pub use popup::Popup;
pub use popup::Tooltip;
pub use qr::Face;
pub use qr::Qr;
pub use qr::noise;
pub use squircle::Squircle;
pub use squircle::clear;
pub use squircle::focused;
pub use squircle::surface;
pub use text_field::Copy;
pub use text_field::Down;
pub use text_field::FieldEvent;
pub use text_field::NewLine;
pub use text_field::TextField;
pub use text_field::Up;
pub use theme::Theme;

actions!(ui, [FocusNext, FocusPrevious]);

/// The face for titles; everything else uses the system's.
pub const DISPLAY: &str = "TT Commons Pro";

pub fn init(cx: &mut App) {
    let display = include_bytes!("../../../android/app/src/main/res/font/ttcommonspro_demibold.ttf");
    if let Err(error) = cx.text_system().add_fonts(vec![display.as_slice().into()]) {
        eprintln!("the title font didn't load: {error:#}");
    }
    text_field::bind_keys(cx);
}
