use std::path::Path;
use std::path::PathBuf;

use anyhow::Result;
use gpui::App;
use gpui::Task;
use jiff::Timestamp;
use jiff::ZonedDateTime;
use jiff::tz::TimeZone;

use crate::DateStyle;
use crate::Owner;

// ponytail: the key store alone guards the key here. Windows gets its TPM through CNG and Linux its
// TPM2 before either is released.
pub fn hardware_seal(_: &[u8]) -> Result<Option<Vec<u8>>> {
    Ok(None)
}

pub fn hardware_open(_: &[u8]) -> Result<Option<Vec<u8>>> {
    Ok(None)
}

/// Windows checks what comes from others before it opens it. Not every disk can keep this.
pub fn mark_from_outside(path: &Path) {
    if cfg!(windows) {
        let mut mark = path.as_os_str().to_owned();
        mark.push(":Zone.Identifier");
        std::fs::write(mark, "[ZoneTransfer]\r\nZoneId=3\r\n").ok();
    }
}

/// The folder here that Microsoft keeps on its servers too.
pub fn cloud_folder() -> Option<(&'static str, PathBuf)> {
    let drive = PathBuf::from(std::env::var_os("OneDrive")?);
    drive.is_dir().then_some(("OneDrive", drive))
}

/// What this computer is called.
pub fn device_name() -> Option<String> {
    std::env::var("COMPUTERNAME").ok().or_else(|| std::fs::read_to_string("/etc/hostname").ok())
}

/// The system this runs on.
pub fn system() -> String {
    if cfg!(windows) { "Windows" } else { "Linux" }.into()
}

// ponytail: Windows and GNOME both have this setting; read it when their builds are first run.
pub fn reduce_motion() -> bool {
    false
}

// ponytail: an iPhone's photos go as files; Windows can read them with its imaging component.
pub fn photo_size(_: &[u8]) -> Option<(u32, u32)> {
    None
}

pub fn photo_pixels(_: &[u8], _: u32) -> Option<(Vec<u8>, u32, u32)> {
    None
}

// ponytail: English and 24 hours. Windows and the Linux desktops each know the person's own formats.
pub fn format_time(seconds: i64, style: DateStyle) -> String {
    let format = match style {
        DateStyle::Clock => "%H:%M",
        DateStyle::Weekday => "%a",
        DateStyle::Day => "%-d %b",
        DateStyle::Full => "%-d %b %Y",
        DateStyle::Month => "%B %Y",
    };
    local(seconds).strftime(format).to_string()
}

/// Seconds east of UTC at that time.
pub fn offset_at(seconds: i64) -> i32 {
    local(seconds).offset().seconds()
}

// ponytail: Monday for everyone, until their builds read the setting.
pub fn first_weekday() -> i8 {
    1
}

fn local(seconds: i64) -> ZonedDateTime {
    Timestamp::from_second(seconds).unwrap_or_default().to_zoned_datetime(TimeZone::system())
}

// ponytail: replaces a key saved since the caller looked. Two first runs on different data folders
// at once would need that; their own adapters should refuse, as macOS does.
pub fn save_key(name: &str, key: &[u8], cx: &App) -> Task<Result<bool>> {
    let saved = cx.write_credentials(name, "master key", key);
    cx.background_executor().spawn(async move { saved.await.map(|()| true) })
}

// ponytail: nobody is confirmed here, so nothing guarded shows. Windows Hello and polkit ask before
// either is released.
pub fn confirm_owner(_: &str, _: &App) -> Task<Owner> {
    Task::ready(Owner::Unavailable)
}

pub fn hide_from_capture(_: bool) {}
