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

use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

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
    /// This system has no way to ask.
    Unasked,
}

/// Why nothing can be recorded: we may not, or there is no microphone.
pub struct Denied(pub bool);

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
