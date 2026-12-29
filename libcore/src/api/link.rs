//! Linking a device. On the new device: `link_offer`, then `link_await_main` to show whose account
//! it is, then `link_await_grant`. On main: `link_scan`, then `link_decide` after the user's choice.

use crate::api::messaging::on_runtime;
use crate::devices::link::LinkCandidate;
use crate::devices::link::LinkIntro;
use crate::devices::link::OwnDevice;
use crate::platform::CoreError;

/// The code to show as a QR. `kind` is 0 phone, 1 tablet, 2 desktop.
#[uniffi::export(async_runtime = "tokio")]
pub async fn link_offer(name: String, kind: u8) -> Result<String, CoreError> {
    on_runtime(crate::devices::link::offer(name, kind)).await
}

#[uniffi::export(async_runtime = "tokio")]
pub async fn link_await_main() -> Result<LinkIntro, CoreError> {
    on_runtime(crate::devices::link::await_main()).await
}

/// Returns once this device holds the account; the relay loop then signs it in.
#[uniffi::export(async_runtime = "tokio")]
pub async fn link_await_grant() -> Result<(), CoreError> {
    on_runtime(crate::devices::link::await_grant()).await
}

#[uniffi::export(async_runtime = "tokio")]
pub async fn link_scan(code: String) -> Result<LinkCandidate, CoreError> {
    on_runtime(async move { crate::devices::link::scan(&code).await }).await
}

#[uniffi::export(async_runtime = "tokio")]
pub async fn link_decide(approve: bool) -> Result<(), CoreError> {
    on_runtime(crate::devices::link::decide(approve)).await
}

/// The new device left the linking screen.
#[uniffi::export]
pub fn link_cancel() {
    crate::devices::link::cancel();
}

#[uniffi::export]
pub fn own_devices() -> Vec<OwnDevice> {
    crate::devices::link::own_devices()
}

/// The app's name and version and the system it runs on, as Settings › Devices shows them.
#[uniffi::export]
pub fn set_app_info(app: String, system: String) {
    crate::devices::link::set_app_info(app, system)
}

/// A linked device still receiving its history from main.
#[uniffi::export]
pub fn history_sync() -> Option<crate::sync::snapshot::HistoryProgress> {
    crate::sync::snapshot::incoming()
}

/// Whether every chat arrived with its newest message. Older ones may still be on their way.
pub fn chats_landed() -> bool {
    history_sync().is_none_or(|copy| copy.done > 1)
}

/// Set once this device is off the account; the app shows why and offers to wipe.
#[uniffi::export]
pub fn device_removal() -> Option<crate::devices::Removal> {
    crate::devices::removal()
}

#[uniffi::export]
pub fn is_main_device() -> bool {
    crate::devices::is_main()
}

#[uniffi::export(async_runtime = "tokio")]
pub async fn remove_device(id: u32) -> Result<(), CoreError> {
    on_runtime(crate::devices::link::remove(id)).await
}

#[uniffi::export(async_runtime = "tokio")]
pub async fn remove_other_devices() -> Result<(), CoreError> {
    on_runtime(crate::devices::link::remove_others()).await
}

/// Before a linked device wipes itself, so main stops listing it. Errors when offline.
#[uniffi::export(async_runtime = "tokio")]
pub async fn leave_account() -> Result<(), CoreError> {
    on_runtime(crate::devices::link::leave()).await
}

#[uniffi::export(async_runtime = "tokio")]
pub async fn rename_device(id: u32, name: String) -> Result<(), CoreError> {
    on_runtime(crate::devices::link::rename(id, name)).await
}
