//! What each system does its own way. Shared code calls these names and never asks which system it is on.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::*;

#[cfg(not(target_os = "macos"))]
mod fallback;
#[cfg(not(target_os = "macos"))]
pub use fallback::*;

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
