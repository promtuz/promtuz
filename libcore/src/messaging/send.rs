use anyhow::Result;
use anyhow::anyhow;
use common::PROTOCOL_VERSION;
use common::proto::client_rel::Wake;
use common::proto::mls_wire::AppPayload;
use common::proto::mls_wire::Body;
use common::proto::mls_wire::MAX_FRAMED_MLS_BYTES;
use common::proto::mls_wire::MLS_ENVELOPE_VERSION;
use common::proto::mls_wire::MlsApplicationEnvelopeP;
use common::proto::mls_wire::MlsEnvelopeP;
use common::proto::mls_wire::envelope_signing_input;
use common::proto::pack::Packer;
use common::proto::pack::Unpacker;
use common::types::bytes::ByteVec;
use common::utils::now_secs;
use log::info;
use log::warn;
use openmls::prelude::tls_codec::Serialize as _;
use parking_lot::Mutex as PlMutex;

use super::body::rebuild_pending_payload;
use super::session::MlsContext;
use super::session::group_for_conversation;
use super::session::leaf_signer_for_group;
use crate::chats::conversation::Conversation;
use crate::account::identity::Identity;
use crate::chats::message::Message;
use store::outbox::OpType;
use crate::messaging::delivery;
use crate::messaging::delivery::dispatch_queued;
use crate::groups::recovery::Outbound;
use crate::events::Emittable;
use crate::events::messaging::MessageEv;
use mls::MlsGroupHandle;
use mls::PromtuzMlsProvider;
use mls::types::MlsGroupError;
use crate::net::dht_client::DhtClient;
use crate::net::dht_client::DhtClientError;
use crate::state::core;

/// One MLS ciphertext per logical message, re-signed per recipient because the envelope binds one
/// `to_ipk`. Encrypting per recipient would advance the ratchet N times and strand N-1 generations.
pub struct SealedMessage {
    pub(crate) group_id:  [u8; 32],
    pub(crate) epoch:     u64,
    pub(crate) mls_bytes: Vec<u8>,
    pub(crate) branch:    Option<[u8; 32]>,
    pub(crate) proof:     Option<Vec<u8>>,
}

/// Encrypt `plaintext` to the group once, advancing the ratchet one step.
pub fn seal_application_message(
    provider: &PromtuzMlsProvider, group: &mut MlsGroupHandle,
    leaf_signer: &openmls_basic_credential::SignatureKeyPair, plaintext: &[u8],
) -> Result<SealedMessage, MlsGroupError> {
    let mls_msg = group.create_application_message(provider, leaf_signer, plaintext)?;
    let mls_bytes = mls_msg.tls_serialize_detached().map_err(MlsGroupError::from_codec)?;

    if mls_bytes.len() > MAX_FRAMED_MLS_BYTES {
        return Err(MlsGroupError::Internal(format!(
            "mls_bytes {} exceeds MAX_FRAMED_MLS_BYTES = {}",
            mls_bytes.len(),
            MAX_FRAMED_MLS_BYTES
        )));
    }

    Ok(SealedMessage {
        group_id: group.group_id(),
        epoch: group.epoch(),
        mls_bytes,
        branch: None,
        proof: None,
    })
}

/// Seals once under the group's operation lock, then queues one shared group publication or
/// an addressed direct dispatch. Concurrent sends cannot share a ratchet step.
pub(crate) fn queue_application(
    outbox: &PlMutex<rusqlite::Connection>, provider: &PromtuzMlsProvider, gid: [u8; 32],
    outbound: Outbound<'_>,
) -> Result<Vec<crate::groups::recovery::Copy>> {
    use crate::groups::recovery;
    let _operation = mls::recovery::operation_lock(&gid).lock();
    let mut group =
        MlsGroupHandle::load(provider, &gid)
            .map_err(|e| anyhow!("load group: {e}"))?
            .ok_or_else(|| anyhow!("no local group state for {}", hex::encode(&gid[..4])))?;
    if group.group_meta().is_some_and(|m| m.state.is_some())
        || mls::recovery::registered(provider, &gid)?
    {
        return recovery::queue_locked(outbox, provider, gid, outbound);
    }
    let Outbound { id, payload, recipients, signer, kind: op, wake, ttl_ms, .. } = outbound;
    let leaf = leaf_signer_for_group(provider, &group, &signer.ipk())?;
    let sealed = seal_application_message(provider, &mut group, &leaf, &payload)?;
    let mut copies =
        recovery::copies(&recovery::addressed(&sealed, id, recipients, signer, op, wake, ttl_ms)?);
    delivery::enqueue_batch_in(&mut outbox.lock(), &mut copies)?;
    Ok(copies)
}

impl SealedMessage {
    /// Commits ride the application envelope. `epoch` must be the epoch the Commit was created in,
    /// before the sender merges it, since recipients still hold that epoch.
    pub fn from_mls_out(
        msg: &openmls::prelude::MlsMessageOut, group_id: [u8; 32], epoch: u64,
    ) -> Result<Self, MlsGroupError> {
        let mls_bytes = msg.tls_serialize_detached().map_err(MlsGroupError::from_codec)?;
        if mls_bytes.len() > MAX_FRAMED_MLS_BYTES {
            return Err(MlsGroupError::Internal(format!(
                "commit {} exceeds MAX_FRAMED_MLS_BYTES = {}",
                mls_bytes.len(),
                MAX_FRAMED_MLS_BYTES
            )));
        }
        Ok(SealedMessage { group_id, epoch, mls_bytes, branch: None, proof: None })
    }

    /// Cheap: a signature over a transcript, with no MLS state touched.
    pub fn address_to(
        &self, to: &[u8; 32], ipk_signer: &mls::ThisDevice,
    ) -> Result<Vec<u8>, MlsGroupError> {
        use ed25519_dalek::Signer;
        let transcript = if let Some(branch) = &self.branch {
            common::proto::mls_wire::group_envelope_signing_input(
                PROTOCOL_VERSION,
                to,
                &self.group_id,
                self.epoch,
                branch,
                &self.mls_bytes,
            )
        } else {
            envelope_signing_input(
                PROTOCOL_VERSION,
                to,
                &self.group_id,
                self.epoch,
                &self.mls_bytes,
            )
        };
        let outer_sig = ipk_signer.sign(&transcript);

        let env = MlsApplicationEnvelopeP {
            version:     MLS_ENVELOPE_VERSION,
            group_id:    self.group_id.into(),
            epoch:       self.epoch,
            mls_message: ByteVec(self.mls_bytes.clone()),
            sender_sig:  outer_sig.to_bytes().into(),
        };
        self.branch
            .map_or_else(
                || MlsEnvelopeP::Application(env.clone()),
                |branch| MlsEnvelopeP::GroupApplication {
                    branch:  branch.into(),
                    message: env.clone(),
                    proof:   self.proof.clone().map(Into::into),
                },
            )
            .ser()
            .map_err(|e| MlsGroupError::Internal(format!("postcard ser envelope: {e}")))
    }
}

/// Rebuilds the payload from the stored row, so a retry reuses its dispatch id and the recipient
/// dedups it.
pub async fn attempt_send<C: DhtClient>(
    ctx: &MlsContext<'_, C>, conversation: [u8; 16], msg: Message,
) -> Result<()> {
    let payload_bytes = {
        let _access = crate::locked::require_access(&conversation)?;
        rebuild_pending_payload(&conversation, &msg)?
    };
    send_payload(ctx, conversation, &msg, payload_bytes).await
}

/// Saved Messages on one device: there is nowhere to send it, so it is sent once stored.
pub(crate) fn kept_here(conversation: &[u8; 16], msg: &Message) -> Result<bool> {
    let local = Conversation::get(conversation).is_some_and(|c| c.kind == crate::chats::conversation::KIND_SELF)
        && crate::devices::own_list().is_none_or(|l| l.devices.len() < 2);
    if local {
        let me = Identity::require_ipk()?;
        crate::chats::receipts::send_result(&msg.inner.dispatch_id, Some(me), crate::chats::message::STATUS_SENT, Some(now_secs()))?;
    }
    Ok(local)
}

/// Encrypts once and unicasts to every member. One durable acceptance marks the message sent;
/// delivered and read need every original recipient.
pub(super) async fn send_payload<C: DhtClient>(
    ctx: &MlsContext<'_, C>, conversation: [u8; 16], msg: &Message, payload_bytes: Vec<u8>,
) -> Result<()> {
    let (msg_id, our_ipk, saved, current_recipients, recipients, id) = {
        let _access = crate::locked::require_access(&conversation)?;
        let msg_id = msg.inner.id;
        let our_ipk = Identity::require_ipk()?;
        // Saved Messages: our own identity is its one recipient, reached through our other devices.
        let saved = Conversation::get(&conversation).is_some_and(|c| c.kind == crate::chats::conversation::KIND_SELF);
        let current_recipients = if saved { vec![our_ipk] } else { Conversation::recipients(&conversation) };
        let recipients = crate::chats::receipts::audience(&msg_id.to_string(), &current_recipients)?;
        // Alone in a group, a message still goes to our other devices.
        let siblings = crate::devices::own_list().is_some_and(|l| l.devices.len() > 1);
        if recipients.is_empty() && !siblings {
            Message::mark_failed(&msg_id);
            MessageEv::Failed {
                id: msg_id,
                conversation,
                reason: "conversation has no members".into(),
            }
            .emit();
            return Err(anyhow!("conversation has no members"));
        }
        if kept_here(&conversation, msg)? {
            return Ok(());
        }
        let id: [u8; 16] = msg.inner.dispatch_id.as_slice().try_into().expect("dispatch_id is 16 bytes");
        (msg_id, our_ipk, saved, current_recipients, recipients, id)
    };
    if saved {
        // Our other devices, on the device channel; unsealed, it stays pending for the next retry.
        let payload_bytes = {
            let _access = crate::locked::require_access(&conversation)?;
            match AppPayload::deser(&payload_bytes) {
                Ok(post) => match super::preparation::completion_for_post(&conversation, &id, &post)? {
                    Some(completed) => AppPayload::Media(common::proto::media::MediaUpdate::Complete(completed)).ser()?,
                    None => payload_bytes,
                },
                Err(_) => payload_bytes,
            }
        };
        if let Err(e) = crate::devices::channel::send_message(payload_bytes, id).await {
            info!("MESSAGE: Saved Messages post left pending: {e}");
        } else if let Some(preview) = crate::chats::preview::to_send(&conversation, &id, &our_ipk)
            && let Err(e) = crate::devices::channel::send(preview, Wake::No, 0).await
        {
            warn!("MESSAGE: link preview not sent: {e}");
        }
        return Ok(());
    }
    let ipk_signer = {
        let _access = crate::locked::require_access(&conversation)?;
        if !crate::groups::may_post(&conversation, &our_ipk) {
            Message::mark_failed(&msg_id);
            MessageEv::Failed {
                id: msg_id,
                conversation,
                reason: "Only admins can send messages".into(),
            }
            .emit();
            return Err(anyhow!("only admins can send messages in this group"));
        }
        crate::devices::this_for(&our_ipk)?
    };

    let group = match group_for_conversation(ctx, &conversation, &our_ipk, &ipk_signer).await {
        Ok(g) => g,
        Err(e) => {
            if awaits_keypackage(&e) {
                info!("MESSAGE: recipient has no published KP yet — left pending, will retry");
                return Ok(());
            }
            // Main may be away for good, so after a while the message shows as failed.
            if e.chain().any(|c| c.is::<AwaitsSeat>()) && now_secs() < msg.inner.timestamp + 600 {
                info!("MESSAGE: left pending until this device is seated in the chat");
                return Ok(());
            }
            let _access = crate::locked::require_access(&conversation)?;
            Message::mark_failed(&msg_id);
            MessageEv::Failed { id: msg_id, conversation, reason: e.to_string() }.emit();
            return Err(e);
        },
    };

    let copies = {
        let _access = crate::locked::require_access(&conversation)?;
        if let Err(e) = leaf_signer_for_group(ctx.provider, &group, &our_ipk) {
            Message::mark_failed(&msg_id);
            MessageEv::Failed { id: msg_id, conversation, reason: e.to_string() }.emit();
            return Err(e);
        }

        let sharing = match AppPayload::deser(&payload_bytes) {
            _ if saved => None,
            Ok(AppPayload::Post { body: Body::Attachment { file_id, size, .. }, .. }
                | AppPayload::Forward { body: Body::Attachment { file_id, size, .. }, .. }) => {
                crate::transfer::sharing::for_outgoing(
                    &conversation,
                    &group,
                    &our_ipk,
                    id,
                    file_id,
                    size,
                    &recipients,
                )?
            },
            _ => None,
        };

        // Only current members the roster holds are reached; the rest fail at once.
        let roster = group.roster();
        let mut recipients = recipients;
        for to in
            recipients.extract_if(.., |to| !current_recipients.contains(to) || !roster.contains(to))
        {
            crate::chats::receipts::send_result(
                &id,
                Some(to),
                crate::chats::message::STATUS_FAILED,
                None,
            )?;
            log::warn!("MESSAGE: not sent to {}, who isn't in the chat", hex::encode(&to[..4]));
        }
        let gid = group.group_id();
        drop(group); // Do not retain plaintext ratchet state across network awaits.
        // Our other devices get the post too (3.5); they are never part of its receipt audience.
        let with_ours =
            if saved { recipients.clone() } else { crate::groups::devices::with_siblings(recipients.clone(), our_ipk) };

        // Queue the whole fan-out before the first network await: once one copy is sent the message is
        // no longer pending, so a restart must find every other copy queued.
        let mut copies = Vec::new();
        if let Some((control_id, offer)) = &sharing {
            let ttl = offer.expires_at.saturating_sub(now_secs()).saturating_mul(1000);
            if ttl > 0 {
                let grantees: Vec<_> =
                    offer.recipients.iter().copied().filter(|r| recipients.contains(r)).collect();
                copies.extend(queue_application(
                    core().db.outbox(),
                    ctx.provider,
                    gid,
                    Outbound {
                        id: *control_id,
                        payload: AppPayload::AttachmentSharing(offer.clone()).ser()?,
                        recipients: &grantees,
                        signer: &ipk_signer,
                        kind: OpType::Control,
                        wake: Wake::No,
                        ttl_ms: ttl,
                        durable: true,
                    },
                )?);
            }
        }
        // A finished video goes as its completion, which carries the presentation the Post lacks.
        let payload_bytes = match AppPayload::deser(&payload_bytes) {
            Ok(post) => match super::preparation::completion_for_post(&conversation, &id, &post)? {
                Some(completed) => AppPayload::Media(common::proto::media::MediaUpdate::Complete(completed)).ser()?,
                None => payload_bytes,
            },
            Err(_) => payload_bytes,
        };
        let queued = queue_application(
            core().db.outbox(),
            ctx.provider,
            gid,
            Outbound {
                id,
                payload: payload_bytes,
                recipients: &with_ours,
                signer: &ipk_signer,
                kind: OpType::Message,
                wake: Wake::Message,
                ttl_ms: 0,
                durable: true,
            },
        );
        // A message its group refuses to seal or send is failed rather than retried.
        if let Err(e) = &queued
            && (e.downcast_ref::<MlsGroupError>().is_some()
                || e.downcast_ref::<crate::groups::recovery::Refused>().is_some())
        {
            Message::mark_failed(&msg_id);
        }
        copies.extend(queued?);
        if let Some(payload) = crate::chats::preview::to_send(&conversation, &id, &our_ipk) {
            let preview = Outbound {
                id: crate::chats::message::next_dispatch_id(),
                payload,
                recipients: &with_ours,
                signer: &ipk_signer,
                kind: OpType::Control,
                wake: Wake::No,
                ttl_ms: 0,
                durable: true,
            };
            match queue_application(core().db.outbox(), ctx.provider, gid, preview) {
                Ok(queued) => copies.extend(queued),
                Err(e) => warn!("MESSAGE: link preview not sent: {e}"),
            }
        }
        copies
    };
    for (to, dispatch, op, bytes) in copies {
        if op == OpType::Control {
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                dispatch_queued(core().session().as_deref(), &to, &dispatch, op, &bytes),
            )
            .await;
        } else {
            dispatch_queued(core().session().as_deref(), &to, &dispatch, op, &bytes).await;
        }
    }
    Ok(())
}

/// Wakes `retry_pending_sends` once this device is seated in a group a send waited for.
pub(crate) static SEATED: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// The chat's pair lives on another of our devices and this one isn't seated in it yet.
#[derive(Debug)]
pub(crate) struct AwaitsSeat;
impl std::fmt::Display for AwaitsSeat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("This device hasn't joined this chat yet") }
}
impl std::error::Error for AwaitsSeat {}

/// A missing KeyPackage is transient, so the message stays pending for a retry. The fetch fails
/// before any group state exists, so the retry cannot duplicate the group.
fn awaits_keypackage(e: &anyhow::Error) -> bool {
    e.chain().any(|c| matches!(c.downcast_ref::<DhtClientError>(), Some(DhtClientError::NoStash)))
}

/// Re-drives pending rows the outbox holds nothing for: a first send deferred on a missing
/// KeyPackage, or one that failed before it was enqueued. Queued rows belong to `reconcile`.
pub async fn retry_pending_sends<C: DhtClient>(ctx: &MlsContext<'_, C>) {
    // Snapshot first: a first send binds its group, which `attempt_send` handles.
    let deferred: Vec<_> = Message::pending_outgoing()
        .into_iter()
        .filter(|row| !queued(ctx.provider, &row.dispatch_id))
        .collect();
    for row in deferred {
        let conversation = row.conversation_id;
        if let Err(e) = attempt_send(ctx, conversation, Message { inner: row }).await {
            warn!(
                "MESSAGE: retry_pending_sends: {} still failing: {e}",
                hex::encode(&conversation[..4])
            );
        }
    }
}

/// Whether a copy of the send still waits in the outbox, so the outbox retries it, not a new seal.
fn queued(provider: &PromtuzMlsProvider, logical_id: &[u8]) -> bool {
    delivery::any_pending(logical_id)
        || mls::recovery::dispatch_ids(provider, logical_id)
            .is_ok_and(|ids| ids.iter().any(|id| delivery::any_pending(id)))
}

#[cfg(test)]
mod tests {
    use common::proto::client_rel::CRelayPacket;
    use openmls::prelude::MlsMessageIn;
    use openmls::prelude::ProcessedMessageContent;
    use openmls::prelude::tls_codec::Deserialize as _;

    use super::*;
    use crate::messaging::session::lazy_create_group;
    use crate::test_support::net::Device;
    use crate::test_support::net::FakeDhtClient;
    use crate::test_support::net::pair;

    #[tokio::test]
    async fn prepared_video_goes_as_its_completion_under_the_message_id() {
        let scope = crate::test_support::ScopedCore::new();
        let signer = crate::test_support::data::identity(&scope.core.db.identity().lock(), 61);
        let bob = Device::new(62);
        let dht = FakeDhtClient::default();
        bob.publish_keypackage(&dht).await;
        let conversation = Conversation::for_peer(&bob.ipk).unwrap();
        let mut media = crate::test_support::transfer::attachment([4; 32], 12);
        media.mime = "video/mp4".into();
        media.width = 480;
        media.height = 854;
        media.duration_ms = 2_000;
        let message = crate::chats::media::save_outgoing_with_media(&conversation, "clip", None, &media).unwrap();
        let target: [u8; 16] = message.inner.dispatch_id.as_slice().try_into().unwrap();
        let provider = PromtuzMlsProvider::shared();
        let stash = mls::KeyPackageStash::new(scope.core.db.mls());
        let buffer = mls::EpochCatchupBuffer::new(scope.core.db.mls());
        let ctx = MlsContext { provider: &provider, stash: &stash, buffer: &buffer, dht: &dht };
        attempt_send(&ctx, conversation, message.clone()).await.unwrap();

        let welcome = dht.welcomes_pending.lock().pop().unwrap();
        let mut joined = crate::test_support::net::join(&bob, &dht, &welcome);
        let frames: Vec<Vec<u8>> = {
            let db = scope.core.db.outbox().lock();
            db.prepare("SELECT payload FROM outbox ORDER BY rowid").unwrap()
                .query_map([], |row| row.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap()
        };
        assert_eq!(frames.len(), 1);
        let mut payloads = Vec::new();
        let mut ids = Vec::new();
        for frame in &frames {
            let CRelayPacket::PublishGroup(publication) = CRelayPacket::deser(&frame[4..]).unwrap() else {
                panic!("expected a pair publication");
            };
            assert_eq!(publication.recipients.iter().map(|r| r.to.0).collect::<Vec<_>>(), [bob.ipk]);
            assert_eq!(publication.from.0, signer.verifying_key().to_bytes());
            let packet = MlsMessageIn::tls_deserialize_exact(&publication.message.0).unwrap()
                .try_into_protocol_message().unwrap();
            let ProcessedMessageContent::ApplicationMessage(plain) =
                joined.process_incoming(&bob.provider, packet).unwrap().content else {
                    panic!("expected application content");
                };
            let message: common::proto::mls_wire::GroupMessage = postcard::from_bytes(&plain.into_bytes()).unwrap();
            ids.push(message.id.0);
            payloads.push(AppPayload::deser(&message.payload.0).unwrap());
        }
        let AppPayload::Media(common::proto::media::MediaUpdate::Complete(completed)) = &payloads[0] else {
            panic!("expected presentation control");
        };
        assert_eq!(completed.target, target);
        assert_eq!(completed.presentation.duration_ms, 2_000);
        assert_eq!(ids[0], target);
        attempt_send(&ctx, conversation, message).await.unwrap();
        let saved: Vec<Vec<u8>> = scope.core.db.outbox().lock()
            .prepare("SELECT id FROM outbox ORDER BY id").unwrap()
            .query_map([], |row| row.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        assert_eq!(saved.len(), 1, "retry must reuse the dispatch identity");
    }

    /// Concurrent sends on one pair never share a ratchet step: the peer decrypts every copy in
    /// the order the outbox queued them.
    #[tokio::test]
    async fn concurrent_sends_never_reuse_a_sender_generation() {
        let (alice, bob, dht) = (Device::new(1), Device::new(2), FakeDhtClient::default());
        let (group, mut joined) = pair(&alice, &bob, &dht).await;
        let (gid, to) = (group.group_id(), [bob.ipk]);
        alice.unroot(&gid);
        drop(group);
        std::thread::scope(|s| {
            for thread in 0..8u8 {
                let (alice, to) = (&alice, &to);
                s.spawn(move || {
                    for n in thread * 4..thread * 4 + 4 {
                        queue_application(
                            alice.db.outbox(),
                            &alice.provider,
                            gid,
                            Outbound {
                                id: [n; 16],
                                payload: vec![n],
                                recipients: to,
                                signer: &alice.device,
                                kind: OpType::Message,
                                wake: Wake::Message,
                                ttl_ms: 0,
                                durable: true,
                            },
                        )
                        .unwrap();
                    }
                });
            }
        });
        let frames: Vec<Vec<u8>> = {
            let conn = alice.db.outbox().lock();
            let mut rows = conn.prepare("SELECT payload FROM outbox ORDER BY rowid").unwrap();
            rows.query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
        };
        let mut received: Vec<u8> = frames
            .iter()
            .map(|frame| {
                let Ok(CRelayPacket::Dispatch(dispatch)) = CRelayPacket::deser(&frame[4..]) else {
                    panic!("not a dispatch")
                };
                let Ok(MlsEnvelopeP::Application(env)) = MlsEnvelopeP::deser(&dispatch.payload)
                else {
                    panic!("not an application envelope")
                };
                let message = MlsMessageIn::tls_deserialize_exact(&env.mls_message.0)
                    .unwrap()
                    .try_into_protocol_message()
                    .unwrap();
                match joined.process_incoming(&bob.provider, message).unwrap().content {
                    ProcessedMessageContent::ApplicationMessage(m) => m.into_bytes()[0],
                    _ => panic!("not an application message"),
                }
            })
            .collect();
        received.sort_unstable();
        assert_eq!(received, (0..32).collect::<Vec<u8>>());
    }

    /// A first send to someone with no published KeyPackage stays pending for a retry; any other
    /// failure to start the pair fails the message.
    #[tokio::test]
    async fn a_first_send_waits_for_a_keypackage_but_other_setup_errors_fail() {
        let (alice, bob, dht) = (Device::new(5), Device::new(6), FakeDhtClient::default());
        let ctx = alice.ctx(&dht);
        let start = || lazy_create_group(&ctx, &alice.ipk, &alice.device, &bob.ipk);
        assert!(awaits_keypackage(&start().await.unwrap_err()));

        *dht.fetch_error.lock() = Some(DhtClientError::Transport("unreachable".into()));
        assert!(!awaits_keypackage(&start().await.unwrap_err()));

        let mut record = bob.stash.generate_one(&bob.provider, &bob.device).unwrap();
        record.owner_sig.0[0] ^= 1;
        dht.publish_keypackages(&[record]).await.unwrap();
        assert!(!awaits_keypackage(&start().await.unwrap_err()));
    }
}
