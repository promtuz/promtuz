use crate::platform::CoreError;

#[derive(Clone, Copy, uniffi::Record)]
pub struct DownloadPolicy {
    pub auto:   bool,
    pub max_mb: u32,
    pub saved:  bool,
}

#[uniffi::export]
pub fn download_policy() -> DownloadPolicy {
    DownloadPolicy {
        auto: crate::downloads::auto_enabled(),
        max_mb: crate::downloads::max_mb(),
        saved: crate::downloads::saved_enabled(),
    }
}

#[uniffi::export]
pub fn set_download_policy(policy: DownloadPolicy) -> Result<(), CoreError> {
    crate::downloads::set(policy.auto, policy.max_mb, policy.saved)?;
    crate::transfer::resume_automatic_downloads();
    Ok(())
}
