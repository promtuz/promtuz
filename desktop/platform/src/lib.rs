//! What each system does its own way. Shared code calls these names and never asks which system it is on.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::*;

#[cfg(not(target_os = "macos"))]
mod fallback;
#[cfg(not(target_os = "macos"))]
pub use fallback::*;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

use std::sync::atomic::AtomicU8;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::SystemTime;

use gpui::App;
use gpui::AsyncWindowContext;
use gpui::FutureExt;
use gpui::Task;

/// Discard a late answer even if the system dialog outlives the request or
/// the machine slept while the prompt was open.
pub fn confirm_owner(reason: &str, cx: &App) -> Task<Owner> {
    const TIMEOUT: Duration = Duration::from_secs(90);
    let started = SystemTime::now();
    let answer = ask_user(reason, cx).with_timeout(TIMEOUT, cx.background_executor());
    cx.background_executor().spawn(async move {
        match answer.await {
            Ok(owner) if started.elapsed().is_ok_and(|age| age < TIMEOUT) => owner,
            _ => Owner::Unavailable,
        }
    })
}

/// The system's question may still be handing the focus back to our window.
pub async fn returned(cx: &mut AsyncWindowContext) {
    for _ in 0..40 {
        if cx.update(|window, _| window.is_window_active()).unwrap_or(false) {
            return;
        }
        cx.background_executor().timer(Duration::from_millis(50)).await;
    }
}

pub enum DateStyle {
    /// 14:02
    Clock,
    /// Tue
    Weekday,
    /// 3 Mar
    Day,
    /// 3 Mar 2025
    Full,
    /// March 2025
    Month,
}

/// What the system says about who is at the computer.
pub enum Owner {
    Confirmed,
    Cancelled,
    NoPassword,
    Unavailable,
}

/// `video` and `audio` are the codecs' four letters, 0 for none.
#[repr(C)]
#[derive(Default, Debug)]
pub struct VideoLook {
    pub width:         f64,
    pub height:        f64,
    pub seconds:       f64,
    pub rate:          f64,
    pub bitrate:       f64,
    pub audio_seconds: f64,
    pub video:         u32,
    pub audio:         u32,
    pub channels:      u32,
    pub hdr:           u32,
}

pub struct VideoPlan {
    pub width:         u32,
    pub height:        u32,
    pub rate:          f64,
    pub bitrate:       f64,
    pub audio_bitrate: u32,
    /// Only from the one to the other, in seconds.
    pub cut:           Option<(f64, f64)>,
}

/// Why nothing can be recorded: we may not, or there is no microphone.
pub struct Denied(pub bool);

static HOURS: AtomicU8 = AtomicU8::new(0);

/// 12 or 24 for every clock from here on, and 0 for what the system does.
pub fn set_hours(hours: u8) {
    HOURS.store(hours, Ordering::Relaxed);
}

/// `None` is the system's.
fn twelve_hours() -> Option<bool> {
    Some(HOURS.load(Ordering::Relaxed)).filter(|hours| *hours > 0).map(|hours| hours == 12)
}

/// Something the person lets this app do, or not.
#[derive(Clone)]
pub struct Permission {
    pub name:    &'static str,
    /// `None` while nobody has asked.
    pub allowed: Option<bool>,
    /// Where the system lets them change it.
    pub page:    &'static str,
}

static HOLDERS: AtomicUsize = AtomicUsize::new(0);

/// Asks the system to leave this app's windows out of screenshots and shared screens, until
/// everything that hid them shows them again. Only from the main thread.
pub fn hide_from_capture(hidden: bool) {
    let others = if hidden { HOLDERS.fetch_add(1, Ordering::Relaxed) } else { HOLDERS.fetch_sub(1, Ordering::Relaxed) - 1 };
    if others == 0 {
        hide_windows(hidden);
    }
}

/// For a window that opened since.
pub fn hide_new_window() {
    if HOLDERS.load(Ordering::Relaxed) > 0 {
        hide_windows(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clock_follows_what_was_picked() {
        let afternoon = 15 * 3600 + 5 * 60 - offset_at(0) as i64;
        set_hours(24);
        assert_eq!(format_time(afternoon, DateStyle::Clock), "15:05");
        set_hours(12);
        let twelve = format_time(afternoon, DateStyle::Clock);
        assert!(twelve.starts_with("3:05") && twelve.len() > 4, "{twelve}");
        set_hours(0);
    }
}
