pub mod account;
pub mod api;
pub mod chats;
pub mod devices;
pub mod events;
pub mod groups;
pub(crate) mod locked;
pub mod messaging;
pub mod people;
pub mod platform;
pub mod state;
pub mod stickers;
pub mod sync;
pub mod transfer;
pub mod utils;
pub use store::messages as rows;
pub(crate) use ::call;
pub(crate) use ::net;

#[cfg(test)]
mod test_support;

uniffi::setup_scaffolding!();
media::uniffi_reexport_scaffolding!();
call::uniffi_reexport_scaffolding!();
