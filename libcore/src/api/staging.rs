//! Composer staging: FFI for the media buffer that sits in front of a send.

use common::types::bytes::fixed;

use crate::platform::CoreError;
use crate::state::core;

/// Carries no encoded bytes: the client previews from its picked URI. `thumb` is the exception,
/// since an attachment has no client-side preview.
#[derive(uniffi::Record)]
pub struct StagedRecord {
    pub id:     u64,
    /// 1 = image, 2 = attachment (the media side-row kinds).
    pub kind:   u8,
    /// 0 = preparing, 1 = ready, 2 = failed.
    pub state:  u8,
    pub mime:   String,
    pub name:   String,
    pub size:   u64,
    pub width:  u32,
    pub height: u32,
    pub thumb:  Option<Vec<u8>>,
    /// Why the prepare failed, when `state` is 2.
    pub error:  Option<String>,
    pub progress: u64,
}

impl From<crate::transfer::staging::Staged> for StagedRecord {
    fn from(s: crate::transfer::staging::Staged) -> Self {
        StagedRecord {
            id:     s.id,
            kind:   s.kind,
            state:  s.state,
            mime:   s.mime,
            name:   s.name,
            size:   s.size,
            width:  s.width,
            height: s.height,
            thumb:  s.thumb,
            error:  s.error,
            progress: s.progress,
        }
    }
}

/// Sends a document unchanged, including images/videos. Hashing runs off-thread.
#[uniffi::export]
pub fn stage_raw_attachment(
    source_path: String, name: String, mime: String,
) -> Result<u64, CoreError> {
    Ok(crate::transfer::staging::stage_raw_attachment(source_path, name, mime)?)
}

/// Safe mid-prepare: the running pass finds the id gone and drops its result.
#[uniffi::export]
pub fn discard_staged(id: u64) {
    crate::transfer::staging::discard(id);
}

/// The buffer's contents, in the order they'll send.
#[uniffi::export]
pub fn staged_items() -> Vec<StagedRecord> {
    crate::transfer::staging::list().into_iter().map(Into::into).collect()
}

/// One album, or a lone message, with `caption` on the first item. Every id must be ready or the
/// send fails; outcomes arrive via `on_message`.
#[uniffi::export]
pub fn send_staged(
    conversation_id: Vec<u8>, ids: Vec<u64>, caption: String, reply_to: Option<Vec<u8>>,
) -> Result<(), CoreError> {
    let to = fixed::<16>(&conversation_id, "conversation id")?;
    let reply = reply_to.as_deref().map(|b| fixed::<16>(b, "dispatch_id")).transpose()?;
    core().spawn(async move {
        if let Err(e) = crate::transfer::staging::commit(to, ids, caption, reply).await {
            log::error!("STAGING: commit failed: {e}");
        }
    });
    Ok(())
}

/// Waits for durable message creation before the caller releases its staged ids.
/// Network delivery continues independently after each message is committed.
#[uniffi::export(async_runtime = "tokio")]
pub async fn commit_staged(
    conversation_id: Vec<u8>, ids: Vec<u64>, caption: String, reply_to: Option<Vec<u8>>,
) -> Result<(), CoreError> {
    let to = fixed::<16>(&conversation_id, "conversation id")?;
    let reply = reply_to.as_deref().map(|b| fixed::<16>(b, "dispatch_id")).transpose()?;
    crate::api::messaging::on_runtime(async move {
        crate::transfer::staging::commit(to, ids, caption, reply).await
    })
    .await
}

/// Replaces a prior message's body with a staged item. An illegal swap is refused, and the item
/// stays in the buffer either way.
#[uniffi::export]
pub fn revise_with_staged(
    conversation_id: Vec<u8>, dispatch_id: Vec<u8>, staged_id: u64, caption: String,
) -> Result<(), CoreError> {
    let to = fixed::<16>(&conversation_id, "conversation id")?;
    let target = fixed::<16>(&dispatch_id, "dispatch_id")?;
    let body = crate::transfer::staging::body_of(staged_id, caption)?;
    // Applied before returning: the caller clears the buffer next, which unlinks an attachment no
    // message names yet.
    if let Some((row, content)) =
        crate::messaging::body::apply_revise_body(&to, &target, body.clone(), true, None)?
    {
        use crate::events::Emittable;
        crate::events::messaging::MessageEv::Edited { id: row.id, conversation: to, content }.emit();
    }
    core().spawn(async move {
        if let Err(e) = crate::messaging::send_control(
            to,
            common::proto::mls_wire::AppPayload::Revise { target, body },
        )
        .await
        {
            log::error!("STAGING: revise failed: {e}");
        }
    });
    Ok(())
}

/// Share sheet waits for durable message creation before releasing its staged files. Returns the
/// chats that failed, for a retry to send only to them.
#[uniffi::export(async_runtime = "tokio")]
pub async fn commit_shared(conversation_ids: Vec<Vec<u8>>, ids: Vec<u64>, caption: String) -> Result<Vec<Vec<u8>>, CoreError> {
    let to = conversation_ids.iter().map(|c| fixed::<16>(c, "conversation id")).collect::<Result<Vec<_>, _>>()?;
    let failed = crate::api::messaging::on_runtime(async move {
        if !ids.is_empty() {
            return crate::transfer::staging::commit_all(&to, ids, caption, None);
        }
        anyhow::ensure!(!caption.trim().is_empty(), "nothing to share");
        crate::transfer::staging::each_chat(&to, |conv, _| {
            let message = crate::chats::message::Message::save_outgoing(conv, &caption, None)?;
            let payload = crate::messaging::body::rebuild_pending_payload(&conv, &message)?;
            core().spawn(async move {
                if let Err(e) = crate::messaging::send_prepared(conv, &message, payload).await {
                    log::debug!("SHARE: text remains pending: {e}");
                }
            });
            Ok(())
        })
    })
    .await?;
    Ok(failed.into_iter().map(|c| c.to_vec()).collect())
}

#[derive(uniffi::Record)]
pub struct PreparingRecord {
    pub mime: String,
    pub name: String,
    pub size: u64,
    pub width: u32,
    pub height: u32,
    pub duration_ms: u32,
    /// Where to read the media again after a restart; None for a locked chat.
    pub source: Option<String>,
    /// 0 = standard, 1 = HD, 2 = original.
    pub quality: u8,
    /// From `encode_poster`, shown to recipients while a video is prepared.
    pub thumb: Option<Vec<u8>>,
}

#[derive(uniffi::Record)]
pub struct PreparingJobRecord {
    pub conversation_id: Vec<u8>,
    pub dispatch_id: Vec<u8>,
    pub source: String,
    pub mime: String,
    pub name: String,
    pub quality: u8,
}

/// Saves each item as a message right away, before any processing. Returns their dispatch ids;
/// the host finishes each with [`finish_preparing`]. Several items share an album id.
#[uniffi::export]
pub fn begin_preparing(
    conversation_id: Vec<u8>, items: Vec<PreparingRecord>, caption: String, reply_to: Option<Vec<u8>>,
) -> Result<Vec<Vec<u8>>, CoreError> {
    let to = fixed::<16>(&conversation_id, "conversation id")?;
    let reply = reply_to.as_deref().map(|b| fixed::<16>(b, "dispatch_id")).transpose()?;
    let group_id = (items.len() > 1).then(rand::random::<[u8; 16]>);
    let mut ids = Vec::with_capacity(items.len());
    for (i, item) in items.into_iter().enumerate() {
        let placeholder = crate::transfer::preparing::Placeholder {
            mime: item.mime, name: item.name, size: item.size, width: item.width, height: item.height,
            duration_ms: item.duration_ms, thumb: item.thumb, source: item.source, quality: item.quality,
        };
        match crate::transfer::preparing::begin(to, if i == 0 { &caption } else { "" }, reply, group_id, placeholder) {
            Ok(msg) => ids.push(msg.inner.dispatch_id),
            // All or none, or the host would send the first ones again.
            Err(error) => {
                for id in ids { let _ = cancel_preparing(conversation_id.clone(), id); }
                return Err(error.into());
            },
        }
    }
    Ok(ids)
}

/// Swaps the placeholder for a ready staged item and sends. False when the message was cancelled.
#[uniffi::export]
pub fn finish_preparing(conversation_id: Vec<u8>, dispatch_id: Vec<u8>, staged_id: u64) -> Result<bool, CoreError> {
    let to = fixed::<16>(&conversation_id, "conversation id")?;
    let did = fixed::<16>(&dispatch_id, "dispatch_id")?;
    Ok(crate::transfer::preparing::finish(to, did, staged_id)?)
}

#[uniffi::export]
pub fn cancel_preparing(conversation_id: Vec<u8>, dispatch_id: Vec<u8>) -> Result<(), CoreError> {
    let to = fixed::<16>(&conversation_id, "conversation id")?;
    let did = fixed::<16>(&dispatch_id, "dispatch_id")?;
    Ok(crate::transfer::preparing::cancel(to, did)?)
}

#[uniffi::export]
pub fn fail_preparing(conversation_id: Vec<u8>, dispatch_id: Vec<u8>, reason: String) -> Result<(), CoreError> {
    let to = fixed::<16>(&conversation_id, "conversation id")?;
    let did = fixed::<16>(&dispatch_id, "dispatch_id")?;
    crate::transfer::preparing::fail(to, did, &reason);
    Ok(())
}

/// Call once per process, before starting new jobs: preparing messages with no saved job fail here.
#[uniffi::export]
pub fn resumable_preparing() -> Vec<PreparingJobRecord> {
    crate::transfer::preparing::resumable().into_iter().map(|j| PreparingJobRecord {
        conversation_id: j.conversation.to_vec(), dispatch_id: j.dispatch_id.to_vec(),
        source: j.source, mime: j.mime, name: j.name, quality: j.quality,
    }).collect()
}
