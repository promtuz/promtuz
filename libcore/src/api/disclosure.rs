use crate::platform::CoreError;
use crate::state::core;

#[uniffi::export]
pub fn presence_visible() -> bool {
    crate::disclosure::presence_visible()
}

#[uniffi::export]
pub fn set_presence_visible(visible: bool) -> Result<(), CoreError> {
    crate::disclosure::set_presence_visible(visible)?;
    core().spawn(async {
        if let Err(error) = crate::presence::refresh_consents().await {
            log::warn!("PRESENCE: consent refresh deferred: {error}");
        }
    });
    Ok(())
}

#[uniffi::export]
pub fn typing_visible() -> bool {
    crate::disclosure::typing_visible()
}

#[uniffi::export]
pub fn set_typing_visible(visible: bool) -> Result<(), CoreError> {
    crate::disclosure::set_typing_visible(visible)
}

#[uniffi::export]
pub fn read_receipts() -> bool {
    crate::disclosure::read_receipts()
}

#[uniffi::export]
pub fn set_read_receipts(on: bool) -> Result<(), CoreError> {
    crate::disclosure::set_read_receipts(on)
}
