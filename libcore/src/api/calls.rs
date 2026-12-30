//! The platform's call surface. Call events arrive on `CoreEvents::on_call`.

use call::CallState;
use common::types::bytes::fixed;

use crate::platform::CoreError;

/// Returns the 16-byte call id.
#[uniffi::export]
pub fn call_start(peer: Vec<u8>, video: bool) -> Result<Vec<u8>, CoreError> {
    let peer = fixed::<32>(&peer, "ipk")?;
    Ok(call::start(peer, video).map_err(anyhow_to_core)?.to_vec())
}

/// Refused unless `call` is the one ringing, so a stale Answer cannot pick up its replacement.
#[uniffi::export]
pub fn call_accept(call: Vec<u8>) -> Result<(), CoreError> {
    let call = fixed::<16>(&call, "call id")?;
    call::accept(call).map_err(anyhow_to_core)
}

/// Declines `call` if it is the one ringing; a stale id declines nothing.
#[uniffi::export]
pub fn call_reject(call: Vec<u8>) {
    if let Ok(call) = fixed::<16>(&call, "call id") {
        call::reject(call);
    }
}

/// Hangs up, cancels or refuses `call`, whatever it is doing; a stale id ends nothing.
#[uniffi::export]
pub fn call_hangup(call: Vec<u8>) {
    if let Ok(call) = fixed::<16>(&call, "call id") {
        call::hangup(call);
    }
}

#[uniffi::export]
pub fn call_set_muted(muted: bool) {
    call::set_muted(muted);
}

/// Only tells the peer to show our video or our avatar; the platform owns the camera.
#[uniffi::export]
pub fn call_set_camera(on: bool) {
    call::set_camera(on);
}

/// One encoded H.264 access unit in Annex-B format.
#[uniffi::export]
pub fn call_push_video(frame: Vec<u8>, keyframe: bool) {
    call::video_capture(frame, keyframe);
}

/// Restarts ICE at once when the default network moves.
#[uniffi::export]
pub fn call_network_changed() {
    call::network_changed();
}

#[uniffi::export]
pub fn contact_name(ipk: Vec<u8>) -> String {
    fixed::<32>(&ipk, "ipk").map(|ipk| crate::people::name::resolve(&ipk)).unwrap_or_default()
}

#[uniffi::export]
pub fn call_current() -> Option<CallState> {
    call::current()
}

/// One captured frame: 20 ms of 48 kHz mono PCM as 960 little-endian i16 samples.
#[uniffi::export]
pub fn call_push_audio(pcm: Vec<u8>) {
    call::audio_capture(&pcm);
}

/// The next `frames` 20 ms frames of little-endian playback PCM, silence outside a call.
#[uniffi::export]
pub fn call_pull_audio(frames: u32) -> Vec<u8> {
    call::audio_playback(frames as usize)
}

fn anyhow_to_core(e: anyhow::Error) -> CoreError {
    CoreError::Refused { msg: format!("{e}") }
}
