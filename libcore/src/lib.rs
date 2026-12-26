pub mod api;
pub mod call;
pub mod data;
pub mod device_channel;
pub mod db;
pub mod delivery;
pub mod disclosure;
pub mod downloads;
pub mod retention;
pub mod events;
pub mod media;
pub mod groups;
pub mod link;
pub mod messaging;
pub mod mls;
pub mod p2p;
pub mod platform;
pub mod presence;
pub(crate) mod hidden;
pub(crate) mod privacy;
pub(crate) mod private_files;
mod contact_card;
pub mod requests;
mod profile_sync;
pub mod push;
pub mod quic;
pub mod staging;
pub mod preparing;
pub mod state;
pub mod stickers;
pub(crate) mod sync;
pub mod transfer;
pub mod utils;

#[cfg(test)]
mod test_support;

uniffi::setup_scaffolding!();
