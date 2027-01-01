//! Message requests: a stranger's first message opens a direct chat we have not agreed to. Until
//! it is accepted nothing of ours reaches them: no receipts, typing, profile, reactions or replies.
use anyhow::{Result, anyhow, ensure};
use common::types::bytes::fixed;

use crate::sync::app_prefs;
use crate::people::contact::Contact;
use crate::people::contact::PAIR_STATUS_REQUEST;
use crate::chats::conversation::Conversation;
use crate::chats::conversation::KIND_DIRECT;
use crate::platform::CoreError;

const MAX_PENDING: u32 = 100;
const SETTING: &str = "message_requests";

fn blocked_key(ipk: &[u8; 32]) -> String {
    format!("blocked:{}", hex::encode(ipk))
}

pub fn is_blocked(ipk: &[u8; 32]) -> bool {
    app_prefs::get(&blocked_key(ipk)).is_some()
}

pub(crate) fn is_request(ipk: &[u8; 32]) -> bool {
    Contact::status(ipk) == Some(PAIR_STATUS_REQUEST)
}

pub(crate) fn is_request_chat(conversation: &[u8; 16]) -> bool {
    Conversation::get(conversation).is_some_and(|c| c.kind == KIND_DIRECT)
        && Conversation::peer_of(conversation).is_some_and(|p| is_request(&p))
}

/// They turned down our request; a failed group build is retried, a decline is not.
pub(crate) fn declined_us(ipk: &[u8; 32]) -> bool {
    Contact::get(ipk).is_some_and(|c| {
        c.inner.status == crate::people::contact::PAIR_STATUS_REJECTED
            && c.inner.reject_reason == Some(common::proto::mls_wire::DECLINE_USER_REJECTED)
    })
}

pub(crate) fn admits_stranger() -> bool {
    message_requests_enabled() && Contact::count_requests() < MAX_PENDING
}

/// Off means only contacts can message us; strangers' Welcomes are dropped.
#[uniffi::export]
pub fn message_requests_enabled() -> bool {
    app_prefs::get(SETTING).as_deref() != Some("off")
}

#[uniffi::export]
pub fn set_message_requests_enabled(enabled: bool) -> Result<(), CoreError> {
    Ok(app_prefs::set(SETTING, if enabled { "on" } else { "off" })?)
}

/// The pair ack confirms it on their side, then our profile and the held-back receipts follow.
#[uniffi::export]
pub fn accept_message_request(ipk: Vec<u8>) -> Result<(), CoreError> {
    let peer = fixed::<32>(&ipk, "ipk")?;
    if !Contact::accept_request(&peer)? {
        // Accepted twice, or on another device already.
        if Contact::get(&peer).is_some_and(|it| it.inner.status == crate::people::contact::PAIR_STATUS_PAIRED) {
            return Ok(());
        }
        return Err(anyhow!("This request is no longer available").into());
    }
    crate::messaging::welcome::confirm_pair(peer);
    crate::chats::receipts::schedule();
    if let Err(e) = crate::sync::contacts::changed(&peer) {
        log::warn!("SYNC: accepted request not recorded: {e}");
    }
    Ok(())
}

/// Remove the request and its chat. The requester sees it declined.
#[uniffi::export(async_runtime = "tokio")]
pub async fn delete_message_request(ipk: Vec<u8>) -> Result<(), CoreError> {
    let peer = fixed::<32>(&ipk, "ipk")?;
    ensure_request(&peer)?;
    let group = pair_group(&peer);
    crate::api::messaging::forget_contact(ipk).await?;
    decline(peer, group);
    Ok(())
}

/// Forget them and drop anything they send us directly from now on. A requester sees it declined,
/// not blocked.
#[uniffi::export(async_runtime = "tokio")]
pub async fn block_message_request(ipk: Vec<u8>) -> Result<(), CoreError> {
    let peer = fixed::<32>(&ipk, "ipk")?;
    app_prefs::set(&blocked_key(&peer), &crate::people::name::resolve(&peer))?;
    let group = if is_request(&peer) { pair_group(&peer) } else { None };
    crate::api::messaging::forget_contact(ipk).await?;
    decline(peer, group);
    Ok(())
}

/// Read before forgetting them, which drops the group and anything queued to them.
fn pair_group(peer: &[u8; 32]) -> Option<[u8; 32]> {
    Contact::get(peer).and_then(|c| c.inner.mls_group_id).or_else(|| {
        let conversation = Conversation::for_peer(peer).ok()?;
        Conversation::get(&conversation)?.mls_group_id?.as_slice().try_into().ok()
    })
}

fn decline(peer: [u8; 32], group: Option<[u8; 32]>) {
    let Some(group) = group else {
        return;
    };
    crate::state::core().spawn(async move {
        let reason = common::proto::mls_wire::DECLINE_USER_REJECTED;
        if let Err(e) = crate::messaging::delivery::send_pair_decline(peer, group, reason).await {
            log::warn!("REQUESTS: decline not sent: {e}");
        }
    });
}

#[uniffi::export]
pub fn unblock(ipk: Vec<u8>) -> Result<(), CoreError> {
    Ok(app_prefs::remove(&blocked_key(&fixed::<32>(&ipk, "ipk")?))?)
}

#[derive(uniffi::Record)]
pub struct BlockedPerson {
    pub ipk: Vec<u8>,
    /// What they were called when blocked.
    pub name: String,
}

#[uniffi::export]
pub fn blocked_people() -> Vec<BlockedPerson> {
    app_prefs::with_prefix("blocked:")
        .into_iter()
        .filter_map(|(key, name)| {
            let ipk = hex::decode(key.strip_prefix("blocked:")?).ok().filter(|k| k.len() == 32)?;
            Some(BlockedPerson { ipk, name })
        })
        .collect()
}

pub fn has_hidden_chat(ipk: &[u8]) -> bool {
    ipk.try_into().is_ok_and(|peer| crate::locked::hidden::chat_with(peer).is_some())
}

fn ensure_request(peer: &[u8; 32]) -> Result<()> {
    ensure!(is_request(peer), "This request is no longer available");
    Ok(())
}
