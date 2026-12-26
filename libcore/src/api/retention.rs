use crate::platform::CoreError;

#[uniffi::export]
pub fn sent_file_retention_days() -> u32 {
    crate::retention::days()
}

#[uniffi::export]
pub fn set_sent_file_retention_days(days: u32) -> Result<(), CoreError> {
    crate::retention::set(days)
}
