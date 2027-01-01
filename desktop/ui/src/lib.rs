//! Theme and components for the desktop app. Knows nothing about libcore: components take plain
//! values and callbacks.

mod ask;
mod assets;
mod avatar;
mod button;
mod control;
mod cut;
mod emoji;
mod faces;
mod keys;
mod meter;
mod motion;
mod palette;
mod paragraph;
mod play;
mod popup;
mod qr;
mod scrollbar;
mod squircle;
mod text_field;
mod theme;

use std::time::Duration;

pub use ask::Answer;
pub use ask::Ask;
pub use assets::Assets;
pub use assets::LOGO;
pub use assets::icon;
pub use avatar::Portrait;
pub use avatar::avatar;
pub use avatar::avatar_color;
pub use avatar::avatar_radius;
pub use avatar::initials;
pub use avatar::saved_avatar;
pub use button::button;
pub use control::focus;
pub use control::follow;
pub use control::glide;
pub use control::next_within;
pub use control::segments;
pub use control::slider;
pub use control::toggle;
pub use cut::cut;
pub use emoji::EmojiPicker;
pub use emoji::Picked;
pub use emoji::RECENT;
pub use emoji::emoji_called;
pub use emoji::emoji_named;
pub use faces::Faces;
use gpui::App;
use gpui::actions;
pub use keys::caps;
pub use keys::keys_of;
pub use keys::shortcut;
pub use meter::METER;
pub use meter::meter;
pub use motion::Motion;
pub use motion::SLOW;
pub use motion::frame_time;
pub use motion::half;
pub use motion::mix;
pub use palette::hue;
pub use palette::hue_of;
pub use paragraph::Paragraph;
pub use play::Cue;
pub use play::clip;
pub use play::play;
pub use popup::Choice;
pub use popup::FULL;
pub use popup::Popup;
pub use popup::Tooltip;
pub use qr::Face;
pub use qr::Qr;
pub use qr::noise;
pub use qr::sign;
pub use scrollbar::scrollbar;
pub use squircle::Squircle;
pub use squircle::clear;
pub use squircle::focused;
pub use squircle::surface;
pub use text_field::Cancel;
pub use text_field::Copy;
pub use text_field::Cut;
pub use text_field::Down;
pub use text_field::FieldEvent;
pub use text_field::NewLine;
pub use text_field::Overflow;
pub use text_field::Paste;
pub use text_field::Redo;
pub use text_field::SelectAll;
pub use text_field::Submit;
pub use text_field::TextField;
pub use text_field::Undo;
pub use text_field::Up;
pub use text_field::field;
pub use theme::Look;
pub use theme::Theme;
pub use theme::text_scale;

actions!(ui, [FocusNext, FocusPrevious]);

/// The face for titles; everything else uses the system's.
pub const DISPLAY: &str = "TT Commons Pro";

pub fn init(cx: &mut App) {
    let display = include_bytes!("../../../android/app/src/main/res/font/ttcommonspro_demibold.ttf");
    if let Err(error) = cx.text_system().add_fonts(vec![display.as_slice().into()]) {
        eprintln!("the title font didn't load: {error:#}");
    }
    text_field::bind_keys(cx);
    once_per_press(cx);
}

/// An Enter that moved the keyboard says nothing to where it went, however long it is held.
fn once_per_press(cx: &mut App) {
    let mut last = None;
    cx.intercept_keystrokes(move |event, window, cx| {
        if event.keystroke.key != "enter" {
            last = None;
            return;
        }
        let (now, at) = (cx.background_executor().now(), window.focused(cx));
        match &mut last {
            // ponytail: gpui doesn't say here whether a key is held, so this goes by the time between two.
            Some((then, from)) if *from != at && now.saturating_duration_since(*then) < Duration::from_millis(600) => {
                *then = now;
                cx.stop_propagation();
            },
            last => *last = Some((now, at)),
        }
    })
    .detach();
}

/// 3.2 MB
pub fn amount(bytes: u64) -> String {
    let mut left = bytes as f64;
    for unit in ["B", "KB", "MB", "GB"] {
        if left < 999.5 || unit == "GB" {
            let digits = (unit != "B" && left < 9.95) as usize;
            return format!("{left:.digits$} {unit}");
        }
        left /= 1000.;
    }
    unreachable!()
}
