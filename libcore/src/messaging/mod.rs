//! End-to-end encrypted application messaging via MLS.

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::Result;
use anyhow::anyhow;
use anyhow::bail;
use anyhow::ensure;
use common::proto::client_rel::Wake;
use common::proto::mls_wire::AppPayload;
use common::proto::mls_wire::Body;
use common::proto::pack::Packer;
use common::utils::now_secs;
use log::debug;

use self::body::stored_body;
use self::send::queue_application;
use self::send::send_payload;
use self::session::MlsContext;
use crate::chats::conversation::Conversation;
use crate::account::identity::Identity;
use crate::chats::message::Message;
use crate::chats::reaction::Reaction;
use store::outbox::OpType;
use crate::events::Emittable;
use crate::events::messaging::MessageEv;
use crate::events::messaging::ReactionEv;
use mls::EpochCatchupBuffer;
use mls::KeyPackageStash;
use mls::PromtuzMlsProvider;
use crate::state::core;

pub mod delivery;
pub(crate) mod body;
pub(crate) mod early;
pub(crate) mod online;
mod preparation;
pub mod receive;
pub mod send;
pub mod session;
pub mod welcome;

type ScopeLock = Arc<tokio::sync::Mutex<()>>;
type DispatchKey = ([u8; 32], [u8; 16]);

#[derive(Default)]
pub(crate) struct Messaging {
    /// One `lazy_create_group` at a time per scope: concurrent first sends would each burn a
    /// KeyPackage and create a duplicate group. Entries are never removed.
    group_create:      parking_lot::Mutex<HashMap<Vec<u8>, ScopeLock>>,
    failed_dispatches: parking_lot::Mutex<HashMap<DispatchKey, u8>>,
    /// Per-`welcome_id` failure counts, in memory only: a restart resets them, and the home's TTL
    /// still bounds the queue.
    welcome_retries:   parking_lot::Mutex<HashMap<[u8; 8], u8>>,
}

/// `msg` is already saved, so a failure leaves it pending rather than lost; without a relay it
/// waits for `retry_pending_sends`.
pub(crate) async fn send_prepared(
    conversation: [u8; 16], msg: &Message, payload_bytes: Vec<u8>,
) -> Result<()> {
    {
        let _access = crate::locked::require_access(&conversation)?;
        if send::kept_here(&conversation, msg)? {
            return Ok(());
        }
    }
    let dht_client = core().session().map(|s| s.dht.clone());
    let provider = PromtuzMlsProvider::shared();
    let stash = KeyPackageStash::new(core().db.mls());
    let buffer = EpochCatchupBuffer::new(core().db.mls());
    match dht_client {
        Some(client) => {
            let ctx = MlsContext {
                provider: &provider,
                stash:    &stash,
                buffer:   &buffer,
                dht:      client.as_ref(),
            };
            send_payload(&ctx, conversation, msg, payload_bytes).await
        },
        None => {
            debug!("MESSAGE: no relay connection; message stays pending");
            Ok(())
        },
    }
}

/// Editing the text field changes a caption without changing its media body.
pub(crate) fn text_edit_body(
    conversation: &[u8; 16], target: &[u8; 16], text: String,
) -> Result<Body> {
    let msg = Message::get_by_dispatch(conversation, target)
        .ok_or_else(|| anyhow!("message not found"))?;
    let mut body = stored_body(conversation, &msg)?;
    match &mut body {
        Body::Text(content) => *content = text,
        Body::Image { caption, .. } | Body::Attachment { caption, .. } => *caption = text,
        _ => bail!("this message has no editable text"),
    }
    Ok(body)
}

/// `for_everyone` tombstones it on both sides; otherwise it is removed locally with no wire signal.
pub async fn delete(conversation: [u8; 16], target: [u8; 16], for_everyone: bool) -> Result<()> {
    let queued = {
        let _access = crate::locked::require_access(&conversation)?;
        {
            let provider = PromtuzMlsProvider::shared();
            if let Some(gid) = Conversation::group_of(&conversation) {
                let _operation = mls::recovery::operation_lock(&gid).lock();
                mls::recovery::discard_message_replay(&provider, &gid, &target)?;
            }
        }
        // Never sent: nothing to tombstone, and a pending tombstone would spin forever since resends
        // skip deleted rows. The Delete still ships in case the send raced us.
        let never_sent = Message::get_by_dispatch(&conversation, &target)
            .is_some_and(|m| matches!(m.inner.status, 0 | 2));
        let row = if for_everyone && !never_sent {
            // own=true: delete-for-everyone only tombstones our own sent messages.
            Message::apply_delete(&conversation, &target, true, None)
        } else {
            // Delete-for-me hides it here and on our other devices; any message in our view is fair game.
            let row = Message::hard_delete(&conversation, &target);
            if let Some(row) = &row
                && let Some(sender) = row.sender_ipk.as_deref().and_then(|s| <[u8; 32]>::try_from(s).ok()).or(Identity::local_ipk())
                && let Err(e) = crate::sync::deleted::changed(&conversation, &target, sender)
            {
                log::warn!("SYNC: delete-for-me not recorded: {e}");
            }
            row
        };
        if let Some(row) = row {
            MessageEv::Deleted { id: row.id, conversation }.emit();
        }
        if for_everyone {
            Some(queue_control(conversation, AppPayload::Delete { target }, Wake::No, None)?)
        } else {
            None
        }
    };
    if let Some(queued) = queued {
        queued.dispatch().await?;
    }
    Ok(())
}

/// Applied locally first so the UI reflects it at once; best-effort on the wire.
pub async fn react(
    conversation: [u8; 16], target: [u8; 16], emoji: String, add: bool,
) -> Result<()> {
    let queued = {
        let _access = crate::locked::require_access(&conversation)?;
        ensure!(!crate::people::requests::is_request_chat(&conversation), "Accept the request first");
        let our_ipk = Identity::require_ipk()?;
        let ts = now_secs();
        if Reaction::apply(&conversation, &target, &our_ipk, &emoji, add, ts) {
            ReactionEv {
                conversation,
                dispatch_id: target,
                reactor: our_ipk,
                emoji: emoji.clone(),
                add,
            }
            .emit();
        }
        queue_control(conversation, AppPayload::React { target, emoji, add }, Wake::No, None)?
    };
    queued.dispatch().await
}

/// An MLS application message into the conversation's existing group. Durable controls are
/// outboxed and replayed on reconnect.
pub(crate) async fn send_control(conversation: [u8; 16], payload: AppPayload) -> Result<()> {
    send_control_inner(conversation, payload, Wake::No, None).await
}

/// [`send_control`] with an explicit wake class, for call signaling: an
/// offer rings a sleeping phone, the rest of a call must not.
pub(crate) async fn send_control_class(
    conversation: [u8; 16], payload: AppPayload, wake: Wake,
) -> Result<()> {
    send_control_inner(conversation, payload, wake, None).await
}

/// [`send_control`] to one member, for state only they are missing, like the group's name after
/// they join. MLS tolerates the generation gap this leaves in the others' view of our ratchet.
pub(crate) async fn send_control_to(
    conversation: [u8; 16], payload: AppPayload, to: [u8; 32],
) -> Result<()> {
    send_control_inner(conversation, payload, Wake::No, Some(to)).await
}

/// Peer signaling goes only to this member, via a shared group when there is no paired direct chat;
/// never a broadcast. Our own devices are reached through Saved Messages' group.
pub(crate) async fn send_signal(ipk: [u8; 32], payload: AppPayload) -> Result<()> {
    let conversation = if ipk == crate::devices::this()?.ipk() {
        crate::sync::own_group()
    } else {
        let paired = crate::people::contact::Contact::is_paired(&ipk);
        crate::chats::conversation::Conversation::for_peer_transport(&ipk, paired)
    }
    .ok_or_else(|| anyhow::anyhow!("no shared chat for peer signaling"))?;
    send_control_to(conversation, payload, ipk).await
}

/// [`send_control`] to one member with a push wake, so an offline peer is revived.
pub(crate) async fn send_control_wake_to(
    conversation: [u8; 16], payload: AppPayload, to: [u8; 32],
) -> Result<()> {
    send_control_inner(conversation, payload, Wake::Message, Some(to)).await
}

/// A control send owns its temporary outbox copies even while an ACK is
/// pending. Cancellation must not turn an expired offer into a durable retry.
struct ControlDispatchGuard {
    id: [u8; 16],
    ephemeral: bool,
}

impl Drop for ControlDispatchGuard {
    fn drop(&mut self) {
        if self.ephemeral {
            delivery::retire_all(&self.id);
        }
    }
}

pub(crate) struct QueuedControl {
    kind: Option<QueuedKind>,
}

enum QueuedKind {
    Device { payload: Vec<u8>, wake: Wake, ttl_ms: u64 },
    Outbox { copies: Vec<crate::groups::recovery::Copy>, durable: bool, _guard: ControlDispatchGuard },
}

impl QueuedControl {
    pub(crate) async fn dispatch(self) -> Result<()> {
        match self.kind {
            None => Ok(()),
            Some(QueuedKind::Device { payload, wake, ttl_ms }) => {
                crate::devices::channel::send(payload, wake, ttl_ms).await
            },
            Some(QueuedKind::Outbox { copies, durable, _guard }) => {
                // Queued for every member: fine when durable, a failure when not.
                if crate::groups::recovery::dispatch(copies).await == 0 && !durable {
                    bail!("control deferred until a recipient relay accepts it");
                }
                Ok(())
            },
        }
    }
}

async fn send_control_inner(
    conversation: [u8; 16], payload: AppPayload, wake: Wake, only: Option<[u8; 32]>,
) -> Result<()> {
    queue_control(conversation, payload, wake, only)?.dispatch().await
}

pub(crate) fn queue_control(
    conversation: [u8; 16], payload: AppPayload, wake: Wake, only: Option<[u8; 32]>,
) -> Result<QueuedControl> {
    // Offers and call signaling expire instead of entering durable retries.
    let ttl_ms = match &payload {
        AppPayload::P2pOffer { .. } => crate::net::p2p::OFFER_TTL_MS,
        AppPayload::Call(_) => crate::call::SIGNAL_TTL_MS,
        // Kept as long as the relay keeps anything, but sent once: a device wiping itself has no
        // retry queue, so it must hear whether a relay took the note.
        AppPayload::Sync(common::proto::sync::SyncMsg::Leaving { .. }) => 365 * 24 * 60 * 60 * 1000,
        // Mutations and late history are durable; the exchange is redone on every announce.
        AppPayload::Sync(m)
            if !matches!(m, common::proto::sync::SyncMsg::Mutations(_) | common::proto::sync::SyncMsg::LateHistory { .. }) =>
        {
            crate::sync::EXCHANGE_TTL_MS
        },
        _ => 0,
    };
    let durable = ttl_ms == 0
        && !matches!(&payload, AppPayload::Receipt { .. } | AppPayload::ReceiptDetails(_));
    ensure!(!crate::people::requests::is_request_chat(&conversation), "request not accepted");
    let our_ipk = Identity::require_ipk()?;
    let ipk_signer = crate::devices::this_for(&our_ipk)?;

    if Conversation::get(&conversation).is_some_and(|c| c.kind == crate::chats::conversation::KIND_SELF) {
        return Ok(QueuedControl {
            kind: Some(QueuedKind::Device { payload: payload.ser()?, wake, ttl_ms }),
        });
    }
    let gate = crate::locked::is_private(&conversation)
        .then(crate::locked::sync::gate_read);
    let mut recipients = Conversation::recipients(&conversation);
    // Our other devices see what this one changes in a chat (3.5); the own group reaches only them.
    let ours = matches!(
        payload,
        AppPayload::Revise { .. } | AppPayload::Delete { .. } | AppPayload::React { .. }
            | AppPayload::System(_) | AppPayload::GroupPicture { .. } | AppPayload::LinkPreview { .. }
    );
    let own_group =
        Conversation::get(&conversation).is_some_and(|c| c.kind == crate::chats::conversation::KIND_SELF);
    // Saved Messages on one device: nobody else to tell.
    if own_group && Conversation::group_of(&conversation).is_none() {
        return Ok(QueuedControl { kind: None });
    }
    if own_group || (ours && only.is_none()) {
        recipients = crate::groups::devices::with_siblings(recipients, our_ipk);
    }
    if let Some(one) = only {
        recipients.retain(|r| *r == one);
        if recipients.is_empty() {
            bail!("{} is not in this conversation", hex::encode(&one[..4]));
        }
    }
    if recipients.is_empty() {
        bail!("conversation {} has no members", hex::encode(&conversation[..4]));
    }
    let gid = Conversation::group_of(&conversation)
        .ok_or_else(|| anyhow!("no group for conversation {}", hex::encode(&conversation[..4])))?;
    let id = crate::chats::message::next_dispatch_id();
    // Storage failures return to the caller: a receipt ledger must not clear pending work that
    // never reached the outbox.
    let copies = queue_application(
        core().db.outbox(),
        &PromtuzMlsProvider::shared(),
        gid,
        crate::groups::recovery::Outbound {
            id,
            payload: payload.ser()?,
            recipients: &recipients,
            signer: &ipk_signer,
            kind: OpType::Control,
            wake,
            ttl_ms,
            durable,
        },
    )?;
    // A signed group's copies carry a branch-derived wire id.
    let guard = ControlDispatchGuard { id: copies.first().map_or(id, |c| c.1), ephemeral: !durable };
    log::debug!(
        "CONTROL: dispatch {}, {} recipient(s), ttl_ms={ttl_ms}",
        hex::encode(&guard.id[..8]),
        copies.len(),
    );
    drop(gate);
    Ok(QueuedControl { kind: Some(QueuedKind::Outbox { copies, durable, _guard: guard }) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chats::message::next_dispatch_id;
    use crate::test_support::ScopedCore;

    /// An abandoned call or P2P offer must not ring later: cancelling its send retires every queued
    /// copy, while a durable control keeps its copies for the reconciler.
    #[tokio::test]
    async fn cancelled_control_retires_only_ephemeral_fanout_and_ack_bookkeeping() {
        let scope = ScopedCore::new();
        for ephemeral in [true, false] {
            let id = next_dispatch_id();
            let (ready, queued) = tokio::sync::oneshot::channel();
            let send = tokio::spawn(async move {
                let _dispatch = ControlDispatchGuard { id, ephemeral };
                for peer in [[0xf1; 32], [0xf2; 32], [0xf3; 32]] {
                    delivery::enqueue(&id, OpType::Control, Some(peer), b"pending control");
                }
                // One member acknowledged; two copies still await theirs.
                delivery::retire(&id, Some([0xf1; 32]));
                ready.send(()).unwrap();
                std::future::pending::<()>().await;
            });
            queued.await.unwrap();
            let copies = || {
                let due = delivery::due_tx(&scope.core.db.outbox().lock(), u64::MAX).unwrap();
                due.iter().filter(|row| row.id == id).count()
            };
            assert_eq!(copies(), 2);
            send.abort();
            assert!(send.await.unwrap_err().is_cancelled());
            assert_eq!(copies(), if ephemeral { 0 } else { 2 }, "ephemeral: {ephemeral}");
        }
    }
}
