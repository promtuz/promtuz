pub mod account;
pub mod api;
pub mod call;
pub mod chats;
pub mod devices;
pub mod events;
pub mod groups;
pub(crate) mod locked;
pub mod messaging;
pub mod mls;
pub mod net;
pub mod people;
pub mod platform;
pub mod state;
pub mod stickers;
pub mod sync;
pub mod transfer;
pub mod utils;
pub use store::messages as rows;

#[cfg(test)]
mod test_support;

uniffi::setup_scaffolding!();
media::uniffi_reexport_scaffolding!();
