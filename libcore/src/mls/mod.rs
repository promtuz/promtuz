//! MLS (RFC 9420) layer.

pub(crate) mod branch_proof;
pub mod credential;
pub mod epoch_catchup;
pub mod group;
pub mod keypackage;
pub mod policy;
pub(crate) mod privacy;
pub mod provider;
pub(crate) mod recovery;
pub mod scheduler;
pub mod storage;
pub mod types;
pub mod welcome;

#[cfg(test)]
mod recovery_tests;

pub use epoch_catchup::EpochCatchupBuffer;
pub use epoch_catchup::PushOutcome;
pub use group::Changed;
pub use group::CommitOutcome;
pub use group::GROUP_META_EXTENSION;
pub use group::GroupMeta;
pub use group::MlsGroupHandle;
pub use group::PROMTUZ_CIPHERSUITE;
pub use keypackage::KeyPackageStash;
pub use keypackage::KeyPackageStashError;
pub use policy::GroupState;
pub use provider::PromtuzMlsProvider;
pub use storage::PromtuzStorageProvider;
pub use types::MlsGroupError;
pub use types::PromtuzMlsStorageError;
pub use welcome::encode_welcome;
pub use welcome::make_welcome_envelope;
pub use welcome::process_welcome;
pub use welcome::seal_welcome_blob;

/// Per-group ceiling on stored MLS state. The last line of defence against a runaway Add chain;
/// [`MAX_GROUP_LEAVES`] should refuse it first. A full group stores about 2.2 MB and needs as
/// much again while a commit is pending.
pub const MLS_GROUP_STATE_BUDGET_BYTES: u64 = 6 * 1024 * 1024;

/// Enforced when joining from a Welcome and when merging a commit.
pub const MAX_GROUP_MEMBERS: usize = 256;

/// Enforced alongside [`MAX_GROUP_MEMBERS`]: every device is its own leaf.
pub const MAX_GROUP_LEAVES: usize = MAX_GROUP_MEMBERS * 10;

/// Plaintext is padded to a multiple of this, so ciphertext length reveals only a bucket, not the
/// message length. openmls strips the padding on decrypt.
pub const MLS_PADDING_SIZE: usize = 256;

/// Live frames are processed concurrently and relays keep no order, so a sender's later messages
/// often decrypt first; openmls's default tolerance of 5 dropped the rest of a burst. Each skipped
/// generation keeps ~128 B of key material, and receipts addressed to one member skip generations
/// at all the others, so the window shrinks with the group. At least 32 while 2 MiB of skipped
/// keys allows it, so large groups stay inside [`MLS_GROUP_STATE_BUDGET_BYTES`].
pub(crate) fn sender_ratchet(leaves: usize) -> openmls::prelude::SenderRatchetConfiguration {
    let leaves = leaves.max(1);
    let tolerance = (8000 / leaves).max((16384 / leaves).min(32)).clamp(5, 1000) as u32;
    openmls::prelude::SenderRatchetConfiguration::new(tolerance, 1000)
}

/// Past epochs whose application secrets are kept, so a message sealed just before a commit still
/// opens when the commit overtakes it on the way.
pub const PAST_EPOCHS: usize = 3;

/// Per-group cap on messages held for future epochs.
pub const MAX_EPOCH_AHEAD_BUFFER: usize = 512;

/// Per-group cap on bytes held for future epochs.
pub const MAX_EPOCH_AHEAD_BYTES: u64 = 8 * 1024 * 1024;
