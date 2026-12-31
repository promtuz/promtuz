//! When incoming media may be fetched without a tap.

use crate::sync::app_prefs;
use crate::platform::CoreError;

const AUTO: &str = "downloads_auto";
const MAX_MB: &str = "downloads_max_mb";
const SAVED: &str = "downloads_saved";
const LIMITS: [u32; 2] = [5, 50];

pub(crate) const ORIGIN_MANUAL: u8 = 0;
pub(crate) const ORIGIN_FILES: u8 = 1;
pub(crate) const ORIGIN_SAVED: u8 = 2;
/// Paused by hand, until it is asked for again.
pub(crate) const ORIGIN_PAUSED: u8 = 3;

#[derive(Clone, Copy, uniffi::Record)]
pub struct DownloadPolicy {
    pub auto:   bool,
    pub max_mb: u32,
    pub saved:  bool,
}

#[uniffi::export]
pub fn download_policy() -> DownloadPolicy {
    DownloadPolicy { auto: auto_enabled(), max_mb: max_mb(), saved: saved_enabled() }
}

pub fn auto_enabled() -> bool {
    app_prefs::get(AUTO).as_deref() == Some("true")
}

pub fn max_mb() -> u32 {
    app_prefs::get(MAX_MB)
        .and_then(|value| value.parse().ok())
        .filter(|value| *value == 0 || LIMITS.contains(value))
        .unwrap_or(5)
}

pub fn saved_enabled() -> bool {
    app_prefs::get(SAVED).is_none_or(|value| value != "false")
}

pub fn within_limit(size: u64) -> bool {
    let limit = max_mb();
    limit == 0 || size <= u64::from(limit) * 1024 * 1024
}

/// Manual downloads run until they are paused; automatic ones follow the current limits and network.
pub(crate) fn allowed(origin: u8, size: u64, unmetered: bool) -> bool {
    match origin {
        ORIGIN_FILES => auto_enabled() && unmetered && within_limit(size),
        ORIGIN_SAVED => saved_enabled() && unmetered,
        ORIGIN_PAUSED => false,
        _ => true,
    }
}

#[uniffi::export]
pub fn set_download_policy(policy: DownloadPolicy) -> Result<(), CoreError> {
    set(policy.auto, policy.max_mb, policy.saved)?;
    super::resume_automatic_downloads();
    Ok(())
}

pub fn set(auto: bool, max_mb: u32, saved: bool) -> Result<(), CoreError> {
    if max_mb != 0 && !LIMITS.contains(&max_mb) {
        return Err(CoreError::Refused { msg: "Choose one of the download size limits.".into() });
    }
    app_prefs::set(AUTO, if auto { "true" } else { "false" })?;
    app_prefs::set(MAX_MB, &max_mb.to_string())?;
    app_prefs::set(SAVED, if saved { "true" } else { "false" })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn automatic_downloads_are_off_until_chosen_and_honor_the_limit_and_network() {
        let _scope = crate::test_support::ScopedCore::new();
        assert!(!auto_enabled());
        assert!(saved_enabled(), "Saved Messages keeps its existing default");
        assert_eq!(max_mb(), 5);
        assert!(within_limit(5 * 1024 * 1024));
        assert!(!within_limit(5 * 1024 * 1024 + 1));
        assert!(!allowed(ORIGIN_FILES, 1024, true), "automatic contact downloads start off");
        assert!(!allowed(ORIGIN_FILES, 1024, false));
        assert!(allowed(ORIGIN_MANUAL, usize::MAX as u64, false));
        assert!(allowed(ORIGIN_SAVED, 1024, true));
        assert!(!allowed(ORIGIN_SAVED, 1024, false));

        set(true, 50, false).unwrap();
        assert!(auto_enabled());
        assert!(allowed(ORIGIN_FILES, 50 * 1024 * 1024, true));
        assert!(!allowed(ORIGIN_FILES, 50 * 1024 * 1024 + 1, true));
        assert!(!allowed(ORIGIN_FILES, 1024, false));
        assert!(!allowed(ORIGIN_SAVED, 1024, true));
        assert!(!saved_enabled());

        set(true, 0, true).unwrap();
        assert!(within_limit(u64::MAX));
        assert!(allowed(ORIGIN_FILES, u64::MAX, true));
        assert!(saved_enabled());
        assert!(allowed(ORIGIN_SAVED, 1024, true));
        assert!(!allowed(ORIGIN_SAVED, 1024, false));
        assert!(set(true, 10, true).is_err(), "only the offered limits are accepted");
        assert!(set(true, 2048, true).is_err());
        app_prefs::set(MAX_MB, "10").unwrap();
        assert_eq!(max_mb(), 5, "an unknown stored limit reads as the default");
    }
}
