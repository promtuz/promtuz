//! Authenticated media preparation updates. The enclosing MLS leaf owns the message.

use serde::{Deserialize, Serialize};

use super::mls_wire::Body;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaAttempt {
    pub generation: u32,
    pub id: [u8; 16],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaPresentation {
    pub width: u32,
    pub height: u32,
    pub duration_ms: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreparingMedia {
    pub target: [u8; 16],
    pub attempt: MediaAttempt,
    pub reply_to: Option<[u8; 16]>,
    pub caption: String,
    pub group_id: Option<[u8; 16]>,
    pub mime: String,
    pub name: String,
    pub presentation: MediaPresentation,
    pub thumb: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompletedMedia {
    pub target: [u8; 16],
    pub attempt: MediaAttempt,
    pub reply_to: Option<[u8; 16]>,
    pub presentation: MediaPresentation,
    pub body: Body,
    pub forwarded: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum MediaUpdate {
    Preparing(PreparingMedia),
    Complete(CompletedMedia),
}
