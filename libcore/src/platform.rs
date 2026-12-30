//! Contracts the host client implements for core: key custody and event delivery. They live
//! outside `api` because the engine must not depend on the FFI layer.

use call::CallEvent;
use media::MediaAlert;
use crate::events::connection::ConnectionState;
use crate::events::messaging::MessageEv;

/// Platform key store (Android Keystore, iOS Keychain) that seals and opens key material. Only
/// custody of the wrapping key crosses the boundary; crypto stays in core.
#[uniffi::export(with_foreign)]
pub trait SecureStore: Send + Sync {
    fn seal(&self, plaintext: Vec<u8>) -> Result<Vec<u8>, CoreError>;
    fn open(&self, ciphertext: Vec<u8>) -> Result<Vec<u8>, CoreError>;
}

/// Reopens a document the user picked, by the URI staging kept, so a sent file is served from
/// the original instead of a copy.
#[uniffi::export(with_foreign)]
pub trait DocumentStore: Send + Sync {
    /// A readable, seekable descriptor the caller owns; none once the original is gone.
    fn open(&self, uri: String) -> Option<i32>;
    fn release(&self, uri: String);
}

/// `Idle` and `Offline` carry unix-ms timestamps; `last_seen = 0` means unknown.
#[derive(uniffi::Enum, Debug, Clone)]
pub enum Presence {
    Online,
    Idle { since: u64 },
    Offline { last_seen: u64 },
}

#[uniffi::export(with_foreign)]
pub trait CoreEvents: Send + Sync {
    fn on_connection(&self, state: ConnectionState);
    fn on_message(&self, event: MessageEvent);
    /// `activity` is an `ACTIVITY_*` bitset, `0` meaning idle. Ephemeral and never stored.
    fn on_activity(&self, conversation: Vec<u8>, peer: Vec<u8>, activity: u16);
    fn on_presence(&self, peer: Vec<u8>, presence: Presence);
    /// `reactor` is the author's IPK, `dispatch_id` the reacted message; `add` is false on removal.
    fn on_reaction(&self, conversation: Vec<u8>, dispatch_id: Vec<u8>, reactor: Vec<u8>, emoji: String, add: bool);
    /// A UI-facing DB committed a write to `tables`; the client re-runs overlapping queries. Fired
    /// on the writer thread, so the impl must not block or re-enter core.
    fn on_db_changed(&self, tables: Vec<String>);
    /// The platform owns the ringing screen, the service and the audio device; core owns the rest.
    fn on_call(&self, event: CallEvent);
    /// One H.264 access unit from the peer, Annex-B framed. The impl must not block.
    fn on_call_video(&self, frame: Vec<u8>, keyframe: bool);
    /// The peer asked for a keyframe or a receiver just came up. No-op outside a video call.
    fn on_call_video_keyframe(&self);
    /// Target encoder bitrate from the bandwidth estimate.
    fn on_call_video_bitrate(&self, kbps: u32);
    /// A completed media job used a valid lower rung. The host may show this once.
    fn on_media_alert(&self, alert: MediaAlert);
}

/// The single error type crossing the FFI boundary.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum CoreError {
    #[error("{msg}")]
    Internal { msg: String },
    /// A failure with a message suitable for display to the user.
    #[error("{msg}")]
    Refused { msg: String },
}

/// Preserve a user-facing message through anyhow as [`CoreError::Refused`].
#[derive(Debug)]
pub struct Refused(pub String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

impl From<anyhow::Error> for CoreError {
    fn from(e: anyhow::Error) -> Self {
        if let Some(r) = e.downcast_ref::<Refused>() {
            return CoreError::Refused { msg: r.0.clone() };
        }
        // `{:#}` keeps the whole context chain, not just the outermost layer.
        CoreError::Internal { msg: format!("{e:#}") }
    }
}

/// FFI projection of [`MessageEv`].
#[derive(uniffi::Enum)]
pub enum MessageEvent {
    Received { id: String, conversation: Vec<u8>, sender: Vec<u8>, content: String, timestamp: u64 },
    Sent { id: String, conversation: Vec<u8>, content: String, timestamp: u64 },
    Failed { id: String, conversation: Vec<u8>, reason: String },
    Edited { id: String, conversation: Vec<u8>, content: String },
    Deleted { id: String, conversation: Vec<u8> },
}

impl From<MessageEv> for MessageEvent {
    fn from(e: MessageEv) -> Self {
        match e {
            MessageEv::Received { id, conversation, sender, content, timestamp } => {
                MessageEvent::Received {
                    id: id.to_string(),
                    conversation: conversation.to_vec(),
                    sender: sender.to_vec(),
                    content,
                    timestamp,
                }
            },
            MessageEv::Sent { id, conversation, content, timestamp } => {
                MessageEvent::Sent {
                    id: id.to_string(),
                    conversation: conversation.to_vec(),
                    content,
                    timestamp,
                }
            },
            MessageEv::Failed { id, conversation, reason } => {
                MessageEvent::Failed { id: id.to_string(), conversation: conversation.to_vec(), reason }
            },
            MessageEv::Edited { id, conversation, content } => {
                MessageEvent::Edited { id: id.to_string(), conversation: conversation.to_vec(), content }
            },
            MessageEv::Deleted { id, conversation } => {
                MessageEvent::Deleted { id: id.to_string(), conversation: conversation.to_vec() }
            },
        }
    }
}
