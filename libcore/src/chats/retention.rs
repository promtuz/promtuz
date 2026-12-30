//! How long a sent file stays available to recipients.

use crate::sync::app_prefs;
use crate::platform::CoreError;

const KEY: &str = "keep_sent_days";
const CHOICES: [u32; 2] = [7, 30];

#[uniffi::export]
pub fn sent_file_retention_days() -> u32 {
    app_prefs::get(KEY)
        .and_then(|value| value.parse().ok())
        .filter(|days| CHOICES.contains(days))
        .unwrap_or(7)
}

pub fn secs() -> u64 {
    u64::from(sent_file_retention_days()) * 24 * 3600
}

#[uniffi::export]
pub fn set_sent_file_retention_days(days: u32) -> Result<(), CoreError> {
    if !CHOICES.contains(&days) {
        return Err(CoreError::Refused { msg: "Choose 7 or 30 days.".into() });
    }
    app_prefs::set(KEY, &days.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sent_file_retention_offers_only_the_two_supported_windows() {
        let _scope = crate::test_support::ScopedCore::new();
        assert_eq!(sent_file_retention_days(), 7);
        assert_eq!(secs(), 7 * 24 * 3600);
        set_sent_file_retention_days(30).unwrap();
        assert_eq!(sent_file_retention_days(), 30);
        assert_eq!(secs(), 30 * 24 * 3600);
        assert!(set_sent_file_retention_days(14).is_err());
        app_prefs::set(KEY, "14").unwrap();
        assert_eq!(sent_file_retention_days(), 7, "an unknown stored window reads as the default");
    }
}
