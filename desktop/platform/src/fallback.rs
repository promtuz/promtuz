//! What Windows and Linux do the same way.

use anyhow::Result;
use gpui::App;
use gpui::Task;
use jiff::Timestamp;
use jiff::ZonedDateTime;
use jiff::tz::TimeZone;

// ponytail: an iPhone's photos go as files; Windows can read them with its imaging component.
pub fn photo_size(_: &[u8]) -> Option<(u32, u32)> {
    None
}

pub fn photo_pixels(_: &[u8], _: u32) -> Option<(Vec<u8>, u32, u32)> {
    None
}

/// Seconds east of UTC at that time.
pub fn offset_at(seconds: i64) -> i32 {
    local(seconds).offset().seconds()
}

pub(crate) fn local(seconds: i64) -> ZonedDateTime {
    Timestamp::from_second(seconds).unwrap_or_default().to_zoned_datetime(TimeZone::system())
}

// ponytail: replaces a key saved since the caller looked. Two first runs on different data folders
// at once would need that; their own adapters should refuse, as macOS does.
pub fn save_key(name: &str, key: &[u8], cx: &App) -> Task<Result<bool>> {
    let saved = cx.write_credentials(name, "master key", key);
    cx.background_executor().spawn(async move { saved.await.map(|()| true) })
}

// ponytail: Windows' Run key and Linux's autostart folder come with Settings, which has the switch.
pub fn opens_at_login() -> Option<bool> {
    None
}

pub fn open_at_login(_: bool) {}

pub fn was_opened_at_login() -> bool {
    false
}

// ponytail: Windows can draw one over its taskbar button; on Linux only some desktops can.
pub fn badge(_: u32) {}

pub const HAS_BADGE: bool = false;
/// Theirs make the system's own sound.
pub const HAS_SOUNDS: bool = false;

pub fn notify(_: &str, _: &str, _: &str, _: bool, _: bool) -> bool {
    false
}

pub fn chime() {}

// ponytail: Windows has its tray, and only some Linux desktops have one.
pub const HAS_MENU_BAR: bool = false;

pub fn show_in_menu_bar(_: Option<&[u8]>, _: extern "C" fn(bool)) {}

/// Nothing asks for any here.
pub fn permissions() -> Vec<crate::Permission> {
    vec![]
}

/// No platform watcher here yet; automatic downloads stay off.
pub fn watch_network(_: extern "C" fn(bool)) {}

pub fn watches_network() -> bool {
    false
}

// ponytail: Linux and Windows can't play yet; both need their own way out for sound.
pub struct Sound {
    pub secs: f32,
}

impl Sound {
    pub fn open(_: &[u8]) -> Option<Self> {
        None
    }

    pub fn play(&mut self, _: f32) -> bool {
        false
    }

    pub fn pause(&mut self) {}

    pub fn seek(&mut self, _: f32) {}

    pub fn at(&self) -> Option<f32> {
        None
    }
}

pub struct Film;

impl Film {
    pub fn open(_: u64, _: &str, _: impl FnMut(u64, &mut [u8]) -> Option<usize> + Send + 'static) -> Option<Self> {
        None
    }

    pub fn play(&mut self, _: bool) {}

    pub fn mute(&mut self, _: bool) {}

    pub fn seek(&mut self, _: f32) {}

    pub fn at(&self) -> Option<(f32, f32, bool)> {
        None
    }

    pub fn step(&mut self) -> Option<(f32, f32)> {
        None
    }

    pub fn paint(&self) -> Option<gpui::Div> {
        None
    }
}

pub struct Mic;

impl Mic {
    pub const HERE: bool = false;

    pub fn open(_: impl FnMut(&[f32]) + Send + 'static) -> Result<Self, crate::Denied> {
        Err(crate::Denied(false))
    }
}

pub fn look_at_video(_: &std::path::Path) -> Option<crate::VideoLook> {
    None
}

pub fn video_pixels(_: &std::path::Path, _: f64, _: u32) -> Option<(Vec<u8>, u32, u32)> {
    None
}

pub fn convert_video(_: &std::path::Path, _: &std::path::Path, _: &crate::VideoPlan, _: impl FnMut(f32) -> bool) -> bool {
    false
}
