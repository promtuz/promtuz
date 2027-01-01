use anyhow::Result;
use anyhow::anyhow;
use anyhow::bail;
use anyhow::ensure;
use common::proto::client_rel::DeliverP;
use common::proto::device::DeviceAuth;
use common::proto::client_rel::dispatch_sig_message;
use common::proto::mls_wire::AppPayload;
use common::proto::mls_wire::Body;
use common::proto::mls_wire::MAX_FRAMED_MLS_BYTES;
use common::proto::mls_wire::MAX_WELCOME_BYTES;
use common::proto::mls_wire::MlsApplicationEnvelopeP;
use common::proto::mls_wire::MlsEnvelopeP;
use common::proto::mls_wire::PairDeclineP;
use common::proto::mls_wire::envelope_signing_input;
use common::proto::mls_wire::pair_decline_signing_input;
use common::proto::pack::Unpacker;
use common::utils::now_secs;
use ed25519_dalek::VerifyingKey;
use log::debug;
use log::info;
use log::warn;
use openmls::prelude::ProcessedMessageContent;
use openmls::prelude::ProtocolMessage;

use super::body::apply_revise_body;
use super::session::MlsContext;
use super::session::heal_dead_group;
use super::welcome::home_for_group;
use super::welcome::process_welcome_inbound;
use crate::people::contact::Contact;
use crate::chats::conversation::Conversation;
use crate::account::identity::Identity;
use crate::chats::message::Message;
use crate::events::Emittable;
use crate::events::messaging::MessageEv;
use mls::MlsGroupHandle;
use mls::epoch_catchup::Drained;
use mls::recovery::Received;
use mls::types::MlsGroupError;
use crate::net::dht_client::DhtClient;
use crate::state::core;

fn is_welcome_envelope(payload: &[u8]) -> bool {
    matches!(
        common::proto::mls_wire::MlsEnvelopeP::deser(payload),
        Ok(common::proto::mls_wire::MlsEnvelopeP::Welcome(_)
            | common::proto::mls_wire::MlsEnvelopeP::GroupWelcome { .. })
    )
}

/// The group of an application message, which can arrive before its Welcome.
fn early_group(payload: &[u8]) -> Option<[u8; 32]> {
    match common::proto::mls_wire::MlsEnvelopeP::deser(payload).ok()? {
        MlsEnvelopeP::Application(e) | MlsEnvelopeP::GroupApplication { message: e, .. } => Some(e.group_id.0),
        _ => None,
    }
}

/// `accepted_at_ms` is stamped by the origin relay outside every signature, so it is clamped to
/// our clock: a home cannot date a message into the future.
pub(crate) fn accepted_at_secs(accepted_at_ms: u64) -> u64 {
    (accepted_at_ms / 1_000).min(now_secs())
}

/// The signature covers `to`, `from`, `id` and the payload, so a relay can neither re-address a
/// captured dispatch at us nor mint one under a contact's IPK.
fn verify_dispatch_sig(our_ipk: &VerifyingKey, msg: &DeliverP) -> Result<()> {
    let input = dispatch_sig_message(
        common::PROTOCOL_VERSION, our_ipk.as_bytes(), &msg.from, &msg.id.0, &msg.payload,
    );
    msg.from_device.verify_for(&msg.from, &input, &msg.sig.0).map_err(|e| anyhow!("dispatch signature: {e}"))
}

/// `Ok` means a terminal state: stored, buffered or correctly dropped. `Err` leaves the dispatch
/// unacknowledged.
pub(crate) async fn process_deliver<C: DhtClient>(our_ipk: VerifyingKey, msg: DeliverP, dht: &C) -> Result<()> {
    // Dropped envelopes are acked, not failed: no ack reads as a dead connection and gets us
    // evicted, and a queued envelope would be redelivered forever.
    if let Err(e) = verify_dispatch_sig(&our_ipk, &msg) {
        warn!("MESSAGE: rejected unsigned/forged dispatch from {}: {e}", hex::encode(&msg.from[..4]));
        return Ok(());
    }
    // A device we do not know may be new, so fetch its list once before dropping.
    // ponytail: a removed device costs a fetch per dispatch; the relay rate-limits it.
    if crate::devices::listed(&msg.from_device) == Some(false)
        && msg.from_device.cert_valid()
        && let Err(e) = crate::devices::refresh_peer_list(msg.from_device.ipk.0).await
    {
        debug!("DEVICES: list refresh failed: {e}");
    }
    if crate::devices::listed(&msg.from_device) == Some(false) {
        warn!("MESSAGE: dropped dispatch from a removed device of {}", hex::encode(&msg.from[..4]));
        return Ok(());
    }

    // Already decrypted via another home: ack but never re-decrypt, since the ratchet key is
    // spent. Keyed on the outer envelope, so it covers every payload kind.
    if crate::chats::seen::Seen::contains(&msg.from, &msg.id.0) {
        return Ok(());
    }

    // Drop non-Welcome envelopes from senders we share no chat with, other than our own devices. A stranger's Welcome may be
    // a first pair, so the invite gate downstream decides.
    if !is_welcome_envelope(&msg.payload)
        && msg.from.0 != our_ipk.to_bytes()
        && !Contact::exists(&msg.from)
        && !Conversation::shares_a_chat_with(&msg.from)
        && crate::locked::hidden::concealed_sender(&msg.from).is_none()
    {
        // A first message can beat the pairing Welcome that makes its sender known.
        if let Some(gid) = early_group(&msg.payload)
            && super::early::hold(&mls::PromtuzMlsProvider::shared(), &gid, &msg.from_device, &msg.payload, msg.accepted_at_ms, &msg.id.0, true)?
        {
            return Ok(());
        }
        info!("MESSAGE: dropped envelope from unknown sender {}", hex::encode(&msg.from[..4]));
        return Ok(());
    }

    let provider = mls::PromtuzMlsProvider::shared();
    let stash_db = core().db.mls();
    let stash = mls::KeyPackageStash::new(stash_db.clone());
    let buffer = mls::EpochCatchupBuffer::new(stash_db);
    let ctx = MlsContext {
        provider: &provider,
        stash:    &stash,
        buffer:   &buffer,
        dht,
    };
    let result = process_inbound_envelope(
        &ctx,
        &msg.from_device,
        &msg.payload,
        msg.accepted_at_ms,
        msg.id.0,
    )
    .await;

    let attempts = match &result {
        Err(e) if !crate::utils::is_storage_error(e) => failed_attempts(&msg.from, &msg.id.0),
        _ => 0,
    };
    let disposition = disposition(&result, attempts);
    let from = hex::encode(&msg.from[..4]);
    match &result {
        Ok(InboundDecoded::ApplicationNoGroup { .. }) => {
            // `messaging` already asked the sender to re-establish.
            warn!("MESSAGE: dropped message for dead group from {from}; re-establishment fired")
        },
        Ok(InboundDecoded::ApplicationStale) => {
            warn!("MESSAGE: stale-epoch envelope from {from}; dropping")
        },
        Err(e) if disposition == Disposition::Settle => {
            warn!("MESSAGE: dropping an undeliverable dispatch from {from} after {attempts} attempts: {e}")
        },
        Err(e) if crate::utils::is_storage_error(e) => {
            warn!("MESSAGE: retaining dispatch from {from}: {e:#}")
        },
        Err(e) => warn!("MESSAGE: process_inbound_envelope failed from {from}: {e}"),
        Ok(_) => {},
    }
    if let (Disposition::Retain, Err(e)) = (disposition, &result) {
        bail!("process failed: {e}");
    }
    if disposition == Disposition::Settle {
        crate::chats::seen::Seen::record(&msg.from, &msg.id.0, now_secs());
    }
    Ok(())
}

/// What happens to a processed dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Disposition {
    /// Left unacknowledged, so the relay redelivers it.
    Retain,
    Ack,
    /// Acknowledged and recorded, so a copy from another home is acked without processing.
    Settle,
}

/// `attempts` counts this dispatch's failures, this one included. A storage failure is retried
/// forever, any other one `MAX_PROCESS_ATTEMPTS` times.
fn disposition(result: &Result<InboundDecoded>, attempts: u8) -> Disposition {
    match result {
        Ok(InboundDecoded::Welcome | InboundDecoded::WelcomeDropped | InboundDecoded::PairDeclined) => {
            Disposition::Settle
        },
        // A spent sender-ratchet secret, a dead group and a stale epoch never decrypt later.
        Ok(
            InboundDecoded::ApplicationBuffered
            | InboundDecoded::ApplicationUndecryptable
            | InboundDecoded::ApplicationNoGroup { .. }
            | InboundDecoded::ApplicationStale,
        ) => Disposition::Ack,
        Err(e) if crate::utils::is_storage_error(e) => Disposition::Retain,
        Err(_) if attempts < MAX_PROCESS_ATTEMPTS => Disposition::Retain,
        Err(_) => Disposition::Settle,
    }
}

const MAX_PROCESS_ATTEMPTS: u8 = 3;

/// Count one more failed attempt for a dispatch; a new entry evicts the map when it grows large.
fn failed_attempts(from: &[u8; 32], id: &[u8; 16]) -> u8 {
    let mut failed = core().messaging.failed_dispatches.lock();
    if failed.len() >= 1024 && !failed.contains_key(&(*from, *id)) {
        failed.clear();
    }
    let attempts = failed.entry((*from, *id)).or_insert(0);
    *attempts = attempts.saturating_add(1);
    *attempts
}

/// `sender` and `dispatch_id` must come from the verified dispatch, whose signature covers them
/// and the payload.
pub async fn process_inbound_envelope<C: DhtClient>(
    ctx: &MlsContext<'_, C>, sender: &DeviceAuth, payload: &[u8], accepted_at_ms: u64,
    dispatch_id: [u8; 16],
) -> Result<InboundDecoded> {
    let sender_ipk = sender.ipk.0;
    let envelope =
        MlsEnvelopeP::deser(payload).map_err(|e| anyhow!("postcard deser MlsEnvelopeP: {e}"))?;

    // Size caps before openmls touches the bytes, so an oversize blob cannot amplify parsing cost.
    match &envelope {
        MlsEnvelopeP::Welcome(env) | MlsEnvelopeP::GroupWelcome { welcome: env, .. }
        | MlsEnvelopeP::GroupMigrationWelcome { welcome: env, .. } => {
            if env.welcome_blob.0.len() > MAX_WELCOME_BYTES {
                bail!(
                    "inbound welcome_blob {} exceeds MAX_WELCOME_BYTES = {}",
                    env.welcome_blob.0.len(),
                    MAX_WELCOME_BYTES
                );
            }
        },
        MlsEnvelopeP::Application(env) | MlsEnvelopeP::GroupApplication { message: env, .. } => {
            if env.mls_message.0.len() > MAX_FRAMED_MLS_BYTES {
                bail!(
                    "inbound mls_message {} exceeds MAX_FRAMED_MLS_BYTES = {}",
                    env.mls_message.0.len(),
                    MAX_FRAMED_MLS_BYTES
                );
            }
        },
        MlsEnvelopeP::GroupMemberRequest { .. } | MlsEnvelopeP::PairDecline(_) => {}, /* fixed-size, no cap */
        MlsEnvelopeP::DeviceListUpdate(_) => {}, /* verify() caps it at MAX_DEVICES */
        MlsEnvelopeP::DeviceKem(_) | MlsEnvelopeP::DeviceGrants(_) | MlsEnvelopeP::Device(_) => {}, /* the frame caps them */
        MlsEnvelopeP::GroupMigrationReady { .. } | MlsEnvelopeP::GroupReturn { .. } => {},
        MlsEnvelopeP::ContactRequest { .. } => {},
    }

    crate::locked::transport::prepare_direct_envelope(ctx.provider, &envelope, sender)?;
    if crate::locked::transport::maybe_buffer(ctx.provider, &envelope, sender, payload, accepted_at_ms, &dispatch_id)? {
        return Ok(InboundDecoded::ApplicationBuffered);
    }
    let welcomed = match &envelope {
        MlsEnvelopeP::Welcome(env) | MlsEnvelopeP::GroupWelcome { welcome: env, .. } => Some(env.group_id.0),
        _ => None,
    };
    let result = async {
    match envelope {
        MlsEnvelopeP::GroupMigrationReady { .. } | MlsEnvelopeP::GroupMigrationWelcome { .. } => {
            Ok(InboundDecoded::ApplicationStale)
        },
        MlsEnvelopeP::GroupMemberRequest { group, request } => {
            crate::groups::member_requests::received(group.0, request)?;
            Ok(InboundDecoded::ApplicationBuffered)
        },
        MlsEnvelopeP::GroupReturn { group, step } => {
            crate::groups::member_requests::returning(group.0, sender_ipk, step);
            Ok(InboundDecoded::ApplicationBuffered)
        },
        MlsEnvelopeP::GroupWelcome { welcome, history, signature } => {
            ensure!(
                history.0.len() <= common::proto::mls_wire::MAX_WELCOME_BYTES,
                "invitation history too long"
            );
            let input = common::proto::mls_wire::group_welcome_signing_input(&welcome, &history.0);
            sender.verify_for(&sender_ipk, &input, &signature.0)?;
            let _gate = crate::locked::sync::gate_read();
            if crate::locked::transport::welcome_deferred(ctx.provider, &welcome.group_id.0)?
                && crate::locked::transport::maybe_buffer(
                    ctx.provider, &MlsEnvelopeP::deser(payload)?, sender, payload, accepted_at_ms, &dispatch_id,
                )?
            {
                Ok(InboundDecoded::ApplicationBuffered)
            } else {
                Ok(if process_welcome_inbound(ctx, sender_ipk, welcome, Some(&history.0))? {
                    InboundDecoded::Welcome
                } else {
                    InboundDecoded::WelcomeDropped
                })
            }
        },
        MlsEnvelopeP::GroupApplication { branch, message, proof } => {
            let ours = Identity::require_ipk()?;
            let frame = crate::groups::recovery::Frame { branch: branch.0, message, proof: proof.map(|p| p.0) };
            Ok(crate::groups::recovery::receive(ctx.provider, &ours, sender, frame, dispatch_id, accepted_at_ms)?)
        },
        MlsEnvelopeP::Welcome(env) => {
            let _gate = crate::locked::sync::gate_read();
            if crate::locked::transport::welcome_deferred(ctx.provider, &env.group_id.0)?
                && crate::locked::transport::maybe_buffer(
                    ctx.provider, &MlsEnvelopeP::deser(payload)?, sender, payload, accepted_at_ms, &dispatch_id,
                )?
            {
                Ok(InboundDecoded::ApplicationBuffered)
            } else {
                Ok(if process_welcome_inbound(ctx, sender_ipk, env, None)? {
                    InboundDecoded::Welcome
                } else {
                    InboundDecoded::WelcomeDropped
                })
            }
        },
        MlsEnvelopeP::Application(env) => process_application_inbound(ctx, sender, env, accepted_at_ms, dispatch_id),
        // Retired with message requests. Dropped like a refused Welcome, which
        // acknowledges it, so a queued one cannot hold up the drain.
        MlsEnvelopeP::ContactRequest { .. } => Ok(InboundDecoded::WelcomeDropped),
        MlsEnvelopeP::PairDecline(d) => {
            process_pair_decline_inbound(sender, d)?;
            Ok(InboundDecoded::PairDeclined)
        },
        MlsEnvelopeP::DeviceListUpdate(list) => {
            // Only the sender's own list or ours, so a stranger cannot fill the table.
            if list.ipk == sender.ipk || Identity::local_ipk() == Some(list.ipk.0) {
                crate::devices::store_peer_list(&list)?;
            }
            Ok(InboundDecoded::PairDeclined)
        },
        MlsEnvelopeP::DeviceKem(kem) => {
            crate::devices::channel::kem_received(sender, kem);
            Ok(InboundDecoded::PairDeclined)
        },
        MlsEnvelopeP::DeviceGrants(grants) => {
            crate::devices::channel::grants_received(sender, grants);
            Ok(InboundDecoded::PairDeclined)
        },
        // Settled once stored, so another home's copy is acked unread.
        MlsEnvelopeP::Device(env) => Ok(if crate::devices::channel::received(sender, env, dispatch_id, accepted_at_ms)? {
            InboundDecoded::PairDeclined
        } else {
            InboundDecoded::ApplicationBuffered
        }),
    }
    }.await;
    let result = match result {
        Ok(InboundDecoded::ApplicationNoGroup { group_id }) => {
            // A Welcome handled alongside can create the group at any point here. Checking again
            // after the hold means either we replay or its replay finds the row.
            let loaded = || mls::MlsGroupHandle::load(ctx.provider, &group_id).ok().flatten().is_some();
            // No chat points at the group yet, or it's a group chat, or a pair this device doesn't
            // seat: its Welcome is still on the way, so hold the message. Healing a pair from a
            // linked device would replace the account's working one.
            let dead_pair = Conversation::for_group(&group_id)
                .is_some_and(|c| Conversation::peer_of(&c).is_some() && crate::devices::is_main());
            if loaded() || !dead_pair {
                if !super::early::hold(ctx.provider, &group_id, sender, payload, accepted_at_ms, &dispatch_id, false)? {
                    return Ok(InboundDecoded::ApplicationNoGroup { group_id });
                }
                if loaded() {
                    super::early::replay(ctx, &group_id).await;
                }
                Ok(InboundDecoded::ApplicationBuffered)
            } else {
                // A chat bound to a group with no state is a dead pair.
                heal_dead_group(ctx, sender_ipk, &group_id).await;
                Ok(InboundDecoded::ApplicationNoGroup { group_id })
            }
        },
        Ok(InboundDecoded::Welcome) => {
            if let Some(gid) = welcomed {
                super::early::replay(ctx, &gid).await;
            }
            super::send::SEATED.notify_one();
            Ok(InboundDecoded::Welcome)
        },
        other => other,
    };
    // A lock can interrupt the check before the operation lock. Welcome handling also turns
    // refusal into a successful dropped outcome, so check every result before acknowledging.
    // Rebuffering a completed application is safe: dispatch and ratchet identities deduplicate it.
    let envelope = MlsEnvelopeP::deser(payload)?;
    if crate::locked::transport::maybe_buffer(ctx.provider, &envelope, sender, payload, accepted_at_ms, &dispatch_id)? {
        return Ok(InboundDecoded::ApplicationBuffered);
    }
    result
}

/// Verified so a malicious relay cannot forge a rejection to grief a pair.
fn process_pair_decline_inbound(sender: &DeviceAuth, d: PairDeclineP) -> Result<()> {
    let sender_ipk = sender.ipk.0;
    if d.sender_ipk.0 != sender_ipk {
        bail!("pair-decline sender_ipk mismatch");
    }
    let our_ipk = Identity::require_ipk()?;
    if d.recipient_ipk.0 != our_ipk {
        bail!("pair-decline not addressed to us");
    }
    let msg = pair_decline_signing_input(&sender_ipk, &our_ipk, &d.group_id.0, d.reason, d.timestamp);
    (sender.verify_for(&sender_ipk, &msg, &d.sig.0))
        .map_err(|_| anyhow!("pair-decline signature invalid"))?;
    let Some(contact) = Contact::get(&sender_ipk) else {
        bail!("pair-decline from non-contact");
    };
    // Only a pair they never confirmed, and only the group it names: a late decline of an older
    // handshake must not undo a working pair.
    if contact.inner.status != crate::people::contact::PAIR_STATUS_PENDING
        || contact.inner.mls_group_id != Some(d.group_id.0)
    {
        warn!(
            "PAIR: ignoring decline (reason {}) of another pair from {}",
            d.reason,
            hex::encode(&sender_ipk[..4])
        );
        return Ok(());
    }
    Contact::mark_rejected(&sender_ipk, d.reason);
    if let Ok(conversation) = Conversation::for_peer(&sender_ipk) {
        Message::mark_all_failed_in(&conversation);
        if d.reason == common::proto::mls_wire::DECLINE_USER_REJECTED {
            let note: [u8; 16] = blake3::hash(&[b"declined:".as_slice(), &d.group_id.0].concat()).as_bytes()[..16]
                .try_into()
                .expect("16 bytes");
            Message::save_system(
                conversation,
                sender_ipk,
                &note,
                store::messages::SYSTEM_DECLINED,
                "",
                now_secs(),
                false,
            )?;
        }
    }
    warn!("PAIR: {} declined (reason {})", hex::encode(&sender_ipk[..4]), d.reason);
    Ok(())
}

#[derive(Debug)]
pub enum InboundDecoded {
    Welcome,
    /// Refused: ack and discard.
    WelcomeDropped,
    /// Delivered, buffered for a future epoch, or consumed without producing a message.
    ApplicationBuffered,
    /// Can never apply: a retired envelope, a stale or far-future epoch, a refused commit, or a
    /// sender or payload the group does not permit.
    ApplicationStale,
    /// Application message whose sender-ratchet secret was already discarded.
    ApplicationUndecryptable,
    /// No local state for the group: the ciphertext is unrecoverable, so the caller must ack it.
    /// `heal_dead_group` re-establishes a known contact's pair.
    ApplicationNoGroup { group_id: [u8; 32] },
    /// A plain control message (a pair decline or a device list), already applied; the caller just acks.
    PairDeclined,
}

fn process_application_inbound<C: DhtClient>(
    ctx: &MlsContext<'_, C>, sender: &DeviceAuth, env: MlsApplicationEnvelopeP,
    accepted_at_ms: u64, dispatch_id: [u8; 16],
) -> Result<InboundDecoded> {
    let our_ipk = Identity::require_ipk()?;
    process_application_inbound_for(ctx, sender, &our_ipk, env, accepted_at_ms, dispatch_id)
}

/// Needs a verified outer dispatch: the inner envelope signature does not cover `dispatch_id`.
pub fn process_application_inbound_for<C: DhtClient>(
    ctx: &MlsContext<'_, C>, sender: &DeviceAuth, our_ipk: &[u8; 32], env: MlsApplicationEnvelopeP,
    accepted_at_ms: u64, dispatch_id: [u8; 16],
) -> Result<InboundDecoded> {
    let _backup = crate::locked::sync::gate_read();
    let sender_ipk = sender.ipk.0;
    let input = envelope_signing_input(
        common::PROTOCOL_VERSION, our_ipk, &env.group_id.0, env.epoch, &env.mls_message.0,
    );
    sender.verify_for(&sender_ipk, &input, &env.sender_sig.0)
        .map_err(|_| anyhow!("application envelope sig invalid"))?;

    // A recovery-enabled group must publish every ratchet and commit through
    // its journal. The retired envelope cannot bypass branch validation.
    if mls::recovery::registered(ctx.provider, &env.group_id.0)? {
        return Ok(InboundDecoded::ApplicationStale);
    }

    // No local state is a typed outcome, not an error, so the caller acks instead of being
    // redelivered forever.
    let operation = mls::recovery::operation_lock(&env.group_id.0).lock();
    let Some(mut group) = MlsGroupHandle::load(ctx.provider, &env.group_id.0)
        .map_err(|e| anyhow!("load group: {e}"))?
    else {
        warn!(
            "MLS: no local state for group {} (sender {})",
            hex::encode(&env.group_id.0[..4]),
            hex::encode(&sender_ipk[..4])
        );
        return Ok(InboundDecoded::ApplicationNoGroup { group_id: env.group_id.0 });
    };

    let current = group.epoch();
    if env.epoch > current {
        // Refuse envelopes more than `MAX_EPOCH_AHEAD` epochs ahead: we cannot catch up that far,
        // and a malicious member could otherwise pin buffer memory for free.
        let delta = env.epoch - current;
        if delta > common::proto::mls_wire::MAX_EPOCH_AHEAD {
            warn!(
                "MLS: dropping far-future envelope (delta={} > MAX_EPOCH_AHEAD={}) for group {}",
                delta,
                common::proto::mls_wire::MAX_EPOCH_AHEAD,
                hex::encode(&env.group_id.0[..4])
            );
            return Ok(InboundDecoded::ApplicationStale);
        }
        // Buffer for catchup later. A full buffer is not an ack: the relay
        // keeps its copy.
        let pushed = ctx
            .buffer
            .push_dispatch(
                &group,
                env.mls_message.0.clone(),
                env.epoch,
                sender_ipk,
                dispatch_id,
                accepted_at_ms,
            )
            .map_err(|e| anyhow!("epoch-ahead buffer push: {e}"))?;
        if pushed == mls::epoch_catchup::PushOutcome::Discarded {
            bail!("epoch-ahead buffer full for group {}", hex::encode(&env.group_id.0[..4]));
        }
        return Ok(InboundDecoded::ApplicationBuffered);
    }
    if env.epoch + (mls::PAST_EPOCHS as u64) < current {
        // Stale: `process_incoming` would error and the relay redeliver forever, so return a typed
        // outcome the caller acks.
        warn!(
            "MLS: dropping stale-epoch envelope (env={} < current={}) for group {}",
            env.epoch,
            current,
            hex::encode(&env.group_id.0[..4])
        );
        return Ok(InboundDecoded::ApplicationStale);
    }

    use openmls::prelude::tls_codec::Deserialize as _;
    let epoch_before = group.epoch();
    let in_msg = openmls::prelude::MlsMessageIn::tls_deserialize_exact(&env.mls_message.0)
        .map_err(|e| anyhow!("MlsMessageIn deser: {e:?}"))?;
    let proto: ProtocolMessage =
        in_msg.try_into_protocol_message().map_err(|e| anyhow!("not a ProtocolMessage: {e:?}"))?;
    if proto.epoch().as_u64() != env.epoch {
        warn!("MLS: envelope epoch {} doesn't match its message in {}", env.epoch, hex::encode(&env.group_id.0[..4]));
        return Ok(InboundDecoded::ApplicationStale);
    }

    // A commit is processed and merged in one storage operation, and a permitted plaintext is
    // staged in the one that decrypts it, so a failure leaves the group at its epoch and the
    // redelivery still decrypts.
    let gid = env.group_id.0;
    let mut merging = false;
    let processed = ctx.provider.storage().atomic(|| -> Result<_, MlsGroupError> {
        let processed = match group.process_incoming(ctx.provider, proto) {
            Err(MlsGroupError::UnboundSender) => return Ok(None),
            processed => processed?,
        };
        // The MLS leaf credential says who wrote this; the outer sender only proves who put it on
        // the wire. They coincide in a pair and routinely diverge in a group.
        let author = processed.sender;
        let inbound = match processed.content {
            ProcessedMessageContent::StagedCommitMessage(staged) => {
                merging = true;
                Inbound::Commit(group.merge_staged_commit_if_permitted(
                    ctx.provider,
                    *staged,
                    author,
                )?)
            },
            ProcessedMessageContent::ApplicationMessage(app) => {
                let payload = app.into_bytes();
                let staged = group.application_is_permitted(&author, &payload);
                if staged {
                    let live = Received { author, id: dispatch_id, accepted_at_ms, payload };
                    ctx.provider.storage().with_conn(|conn| live.stage(conn, &gid, &[0; 32]))?;
                }
                Inbound::Message { staged }
            },
            _ => Inbound::Content,
        };
        Ok(Some((author, inbound)))
    });
    let (author, inbound) = match processed {
        Ok(Some(processed)) => processed,
        Ok(None) => {
            warn!(
                "GROUP: dropped a message from an unbound leaf in {}",
                hex::encode(&env.group_id.0[..4])
            );
            return Ok(InboundDecoded::ApplicationStale);
        },
        Err(err) if merging => return Err(anyhow!("merge_staged_commit: {err}")),
        Err(err) if err.is_spent_secret() => {
            // A copy already applied reuses its secret; a key past the ratchet window is a real loss.
            if !matches!(&err, MlsGroupError::OpenMls(r) if r.contains("SecretReuseError")) {
                warn!("MLS: lost a message in {} beyond the ratchet window: {err}", hex::encode(&gid[..4]));
            }
            // Its plaintext was staged with the decrypt, and applying it may have failed since.
            if let Some(conversation) = Conversation::for_group(&gid) {
                crate::groups::recovery::deliver_plaintext(ctx.provider, gid, conversation)?;
            }
            return Ok(InboundDecoded::ApplicationUndecryptable);
        },
        // A commit from a past epoch, or a message whose epoch secrets are gone, can never apply.
        Err(err) if env.epoch < current && !matches!(err, MlsGroupError::Storage(_)) => {
            warn!("MLS: dropping past-epoch envelope (env={} < current={current}) in {}: {err}", env.epoch, hex::encode(&gid[..4]));
            return Ok(InboundDecoded::ApplicationStale);
        },
        Err(err) => return Err(err.into()),
    };

    let (live, changed) = match inbound {
        Inbound::Message { staged: true } => (true, None),
        // Every honest device refuses it alike, and a refused commit holds the epoch for all but
        // the committer. Acked as stale: redelivery would only be refused again.
        Inbound::Message { staged: false }
        | Inbound::Commit(mls::CommitOutcome::Refused) => {
            return Ok(InboundDecoded::ApplicationStale);
        },
        Inbound::Commit(mls::CommitOutcome::Merged(changed)) => (false, changed),
        // External join proposals; commits were merged above.
        Inbound::Content => return Ok(InboundDecoded::ApplicationBuffered),
    };
    // Read the roster after draining, since a drained commit may have moved it. The drain stages
    // its messages and the live one was staged with its decrypt, so a failure below loses neither.
    let drained = ctx.buffer.drain_when_ready(&mut group, ctx.provider);
    // A restored group may outlive its messages-DB mapping, so resolve its real chat, and only
    // after every group mutation: homing can spawn an introduction.
    let conversation = home_for_group(&group, &author)?;
    sync_group_from(&group, &gid);
    if let Some(changed) = changed {
        crate::groups::changed(
            conversation,
            &changed,
            accepted_at_secs(accepted_at_ms),
        )?;
    }
    // Drained copies are recorded before applying, so a copy from another home is caught before
    // decrypt. Older buffer rows carry a ciphertext-derived id instead of the dispatch id.
    let now = now_secs();
    for drained in drained {
        match drained {
            Drained::Message(m) => {
                let id = <[u8; 16]>::try_from(m.dispatch_id.as_slice());
                if let (Some(from), Ok(id)) = (m.dispatch_sender, id) {
                    crate::chats::seen::Seen::record(&from, &id, now);
                }
            },
            Drained::Change { changed, accepted_at_ms } => {
                let ts = accepted_at_secs(accepted_at_ms);
                if let Err(e) = crate::groups::changed(conversation, &changed, ts) {
                    warn!("GROUP: could not record a buffered change: {e}");
                }
            },
        }
    }
    if live {
        // Any decryptable message proves the pair works, confirming a pending contact.
        Contact::mark_paired(&sender_ipk, Conversation::peer_of(&conversation) == Some(sender_ipk));
    }
    crate::groups::recovery::deliver_plaintext(ctx.provider, gid, conversation)?;
    if live {
        // Only once applied: until then its redelivery is what finishes applying it.
        crate::chats::seen::Seen::record(&sender_ipk, &dispatch_id, now);
    }
    drop(operation);
    crate::chats::receipts::schedule();
    if group.epoch() != epoch_before {
        crate::groups::resume(conversation);
    }
    Ok(InboundDecoded::ApplicationBuffered)
}

/// What processing one message produced: an application message, staged when its author may send
/// it, the outcome of merging a commit, or other content.
enum Inbound {
    Message { staged: bool },
    Commit(mls::CommitOutcome),
    Content,
}

/// The merged tree says who is in the group and its context who runs it, not the commit's
/// narration. A removed member keeps an inactive row so old messages still resolve to a name.
fn sync_group_from(group: &MlsGroupHandle, group_id: &[u8; 32]) {
    if let Some(conversation) = Conversation::for_group(group_id)
        && let Err(e) =
            Conversation::sync_group(&conversation, &group.roster(), group.group_meta().as_ref())
    {
        warn!("GROUP: could not sync the roster after a commit: {e}");
    }
}

/// The single application handler for live delivery, catch-up, and recovery.
/// Call only after MLS has authenticated and authorized the plaintext at its epoch.
pub(crate) fn receive_application_content(
    conv: [u8; 16], author: [u8; 32], dispatch_id: [u8; 16], accepted_at_ms: u64, plaintext: &[u8],
) -> Result<()> {
    receive_content(conv, author, dispatch_id, accepted_at_ms, plaintext)?;
    let conn = core().db.messages().lock();
    if let Err(e) = crate::sync::chat_state::arrived(&conn, &conv, &author, &dispatch_id, accepted_at_ms) {
        warn!("SYNC: read mark not checked: {e}");
    }
    Ok(())
}

fn receive_content(
    conv: [u8; 16], author: [u8; 32], dispatch_id: [u8; 16], accepted_at_ms: u64, plaintext: &[u8],
) -> Result<()> {
    let payload = AppPayload::deser(plaintext);
    if crate::groups::delete_pending(&conv)
        && !matches!(
            &payload,
            Ok(AppPayload::GroupRequest(_)
                | AppPayload::GroupWelcome { .. }
                | AppPayload::GroupInvitation { .. })
        )
    {
        return Ok(());
    }
    // The own group carries the lease, its own membership, and Saved Messages from our devices.
    let saved = crate::account::identity::Identity::local_ipk() == Some(author)
        && matches!(
            payload,
            Ok(AppPayload::Post { .. } | AppPayload::Forward { .. } | AppPayload::Revise { .. }
                | AppPayload::Delete { .. } | AppPayload::Media(_) | AppPayload::React { .. }
                | AppPayload::LinkPreview { .. } | AppPayload::P2pOffer { .. })
        );
    if !saved && Conversation::get(&conv).is_some_and(|c| c.kind == crate::chats::conversation::KIND_SELF) {
        match payload {
            Ok(AppPayload::Sync(msg)) if crate::account::identity::Identity::local_ipk() == Some(author) => {
                core().spawn(crate::sync::receive(msg));
            },
            _ => {},
        }
        return Ok(());
    }
    // Ours, from another of our devices (3.5).
    if crate::account::identity::Identity::local_ipk() == Some(author) {
        match payload {
            Ok(AppPayload::Post { reply_to, body }) => {
                return receive_own_post(conv, dispatch_id, accepted_at_ms, reply_to, body, None);
            },
            Ok(AppPayload::Forward { from, body }) => {
                let from = from.trim().chars().take(64).collect::<String>();
                return receive_own_post(conv, dispatch_id, accepted_at_ms, None, body, Some(from));
            },
            Ok(AppPayload::Revise { target, body }) => {
                if let Some((row, content)) = super::body::apply_revise_body(&conv, &target, body, true, None)? {
                    MessageEv::Edited { id: row.id, conversation: conv, content }.emit();
                }
                return Ok(());
            },
            Ok(AppPayload::Delete { target }) => {
                // The tombstone keeps a Post that arrives after its Delete from reappearing.
                Message::receive_delete(&conv, &target, &author)?;
                if let Some(row) = Message::apply_delete(&conv, &target, true, None) {
                    MessageEv::Deleted { id: row.id, conversation: conv }.emit();
                }
                return Ok(());
            },
            // A finished video of ours.
            Ok(AppPayload::Media(common::proto::media::MediaUpdate::Complete(c))) => {
                ensure!(c.target == dispatch_id, "media completion under another message's id");
                let from = c.forwarded.map(|f| f.trim().chars().take(64).collect::<String>());
                let p = c.presentation;
                receive_own_post(conv, c.target, accepted_at_ms, c.reply_to, c.body, from)?;
                core().db.messages().lock().execute(
                    "UPDATE message_media SET width = ?3, height = ?4, duration_ms = ?5
                     WHERE conversation_id = ?1 AND dispatch_id = ?2",
                    (conv.as_slice(), c.target.as_slice(), p.width, p.height, p.duration_ms),
                )?;
                return Ok(());
            },
            Ok(AppPayload::React { .. } | AppPayload::System(_) | AppPayload::GroupPicture { .. }
                | AppPayload::GroupRequest(_) | AppPayload::GroupInvitation { .. }
                | AppPayload::LinkPreview { .. } | AppPayload::P2pOffer { .. }) => {},
            _ => return Ok(()),
        }
    }
    match payload {
        Ok(AppPayload::Media(update)) => {
            if let common::proto::media::MediaUpdate::Complete(c) = &update {
                ensure!(c.target == dispatch_id, "media completion under another message's id");
            }
            super::preparation::receive(conv, author, accepted_at_secs(accepted_at_ms), update)?;
        },
        Ok(AppPayload::GroupAdmins { .. }) => {},
        Ok(payload @ (AppPayload::Post { .. } | AppPayload::Forward { .. })) => {
            let (reply_to, body, forwarded) = match payload {
                AppPayload::Post { reply_to, body } => (reply_to, body, None),
                AppPayload::Forward { from, body } => (None, body, Some(from.trim().chars().take(64).collect::<String>())),
                _ => unreachable!(),
            };
            let did = dispatch_id;
            let timestamp = accepted_at_secs(accepted_at_ms);
            if let Some(c) =
                super::preparation::post_completes(&conv, &author, &did, reply_to, &body, &forwarded)?
            {
                return super::preparation::receive(
                    conv,
                    author,
                    timestamp,
                    common::proto::media::MediaUpdate::Complete(c),
                );
            }
            let auto = match &body {
                Body::Attachment { size, file_id, .. } => Some((*size, *file_id)),
                _ => None,
            };
            let sticker = match &body {
                Body::Sticker { pack, id, token, store, .. } => {
                    Some(common::proto::sticker::StickerRef {
                        pack:  *pack,
                        id:    *id,
                        token: *token,
                        store: *store,
                    })
                },
                _ => None,
            };
            match crate::messaging::body::save_inbound_body(
                &conv, &author, &did, timestamp, reply_to, body,
            ) {
                Ok(Some((saved, content))) => {
                    if let Some(from) = forwarded {
                        let conn = core().db.messages().lock();
                        if let Err(e) = crate::chats::message::Message::set_forwarded_tx(&conn, &conv, &did, &from) {
                            log::warn!("forwarded flag not saved: {e}");
                        }
                    }
                    MessageEv::Received {
                        id: saved.inner.id,
                        conversation: conv,
                        sender: author,
                        content,
                        timestamp,
                    }
                    .emit();
                    info!("MESSAGE: received from {}", hex::encode(&author[..4]));
                    // Event time was persisted with the incoming message.
                    crate::chats::receipts::schedule();
                    let from = author;
                    // Fetch the bytes without a tap only from a paired contact over a trusted
                    // network; otherwise the UI drives the pull.
                    if !crate::locked::is_private(&conv) && let Some((size, file_id)) = auto
                        && crate::transfer::should_auto_download(&from, size)
                    {
                        core().spawn(async move {
                            let _ = crate::transfer::download_automatic(file_id, false).await;
                        });
                    }
                    // A sticker is small and named by hash: fetch it now so
                    // the chat opens on the picture, not on a fetch.
                    if !crate::locked::is_private(&conv) && let Some(r) = sticker {
                        core().spawn(async move {
                            if let Err(e) = crate::stickers::fetch(&r).await {
                                debug!("STICKERS: prefetch failed: {e:#}");
                            }
                        });
                    }
                },
                // Relay redelivered a dispatch_id we already stored: no
                // re-emit, but still Ok so the caller acks and the relay GCs.
                Ok(None) => {
                    debug!("MESSAGE: duplicate from {}, already stored", hex::encode(&author[..4]));
                },
                Err(e) => {
                    warn!("MESSAGE: failed to save incoming: {e}");
                    return Err(e.context("save failed"));
                },
            }
        },
        Ok(AppPayload::LinkPreview { target, preview }) => {
            crate::chats::preview::save_tx(&core().db.messages().lock(), &conv, &target, &author, &preview)?;
        },
        Ok(AppPayload::AttachmentSharing(offer)) => {
            if let Err(e) = crate::transfer::sharing::receive(conv, author, offer) {
                warn!("TRANSFER: sharing grant rejected: {e}");
            }
        },
        Ok(payload @ (AppPayload::Receipt { .. } | AppPayload::ReceiptDetails(_))) => {
            crate::chats::receipts::receive(&conv, &author, payload)?;
        },
        Ok(payload @ (AppPayload::Revise { .. } | AppPayload::Delete { .. })) => {
            receive_message_mutation(&conv, &author, payload)?;
        },
        Ok(AppPayload::React { target, emoji, add }) => {
            // `author` is the MLS-authenticated sender, so group reactions attribute correctly.
            let ts = accepted_at_secs(accepted_at_ms);
            if crate::chats::reaction::Reaction::apply(&conv, &target, &author, &emoji, add, ts) {
                crate::events::messaging::ReactionEv {
                    conversation: conv,
                    dispatch_id: target,
                    reactor: author,
                    emoji,
                    add,
                }
                .emit();
            }
        },
        Ok(AppPayload::System(event)) => {
            use common::proto::mls_wire::SystemEvent;

            let ts = accepted_at_secs(accepted_at_ms);
            let (code, actor, target) = crate::groups::system_row(&event, author);
            // A rename has no Commit behind it, so the event is the change. Membership events only
            // narrate; the merged Commit is what moved the roster.
            if let SystemEvent::Titled { title } = &event {
                // Only a group has a shared name; a rename from the wire must not relabel a DM.
                let is_group = Conversation::get(&conv)
                    .is_some_and(|c| c.kind == crate::chats::conversation::KIND_GROUP);
                if !is_group {
                    warn!("GROUP: ignored a rename aimed at a direct chat");
                } else {
                    Conversation::set_title(&conv, title)?;
                }
            }
            // A new member needs the current group picture.
            if let SystemEvent::Added { who } = &event
                && who.0
                    != crate::account::identity::Identity::local_ipk().unwrap_or_default()
            {
                crate::messaging::welcome::send_group_picture_to(conv, who.0);
            }
            match Message::save_system(conv, actor, &dispatch_id, code, &target, ts, false) {
                Ok(Some(row)) => MessageEv::Received {
                    id:           row.inner.id,
                    conversation: conv,
                    sender:       actor,
                    content:      target,
                    timestamp:    ts,
                }
                .emit(),
                Ok(None) => debug!("GROUP: duplicate system event, already stored"),
                Err(e) => return Err(e),
            }
        },
        // Retired profile controls retain their wire ordinals so queued packets can drain.
        // Only the encrypted profile store may update personal profile fields.
        Ok(AppPayload::Profile { .. } | AppPayload::ProfileDetails { .. }
            | AppPayload::ProfileDetailsSync { .. } | AppPayload::ProfileDetailsAck { .. }
            | AppPayload::Avatar { .. } | AppPayload::AvatarSync { .. } | AppPayload::AvatarAck { .. }) => {},
        Ok(AppPayload::GroupPicture { revision, avif }) => {
            if let Err(e) = crate::groups::picture::receive_authorized(conv, author, revision, avif, accepted_at_secs(accepted_at_ms), false) {
                log::warn!("GROUP: picture rejected: {e}");
            }
        },
        Ok(AppPayload::Unpaired) => crate::messaging::welcome::unpaired(conv, author),
        Ok(AppPayload::GroupRequest(request)) => crate::groups::requested(conv, author, request),
        Ok(AppPayload::GroupInvitation { who, kp_ref, welcome, history }) => {
            crate::groups::forward_welcome(conv, author, who.0, kp_ref.0, welcome, history)?;
        },
        Ok(AppPayload::GroupWelcome { .. }) => {}, // Retired wire ordinal.
        Ok(AppPayload::LeaseBeat { .. } | AppPayload::Sync(_)) => {},
        Ok(AppPayload::ProfileKeys(keys)) => crate::people::profile_sync::store::keys_received(conv, author, keys),
        Ok(AppPayload::PairAck) => {
            // Proof of pair: delivery already marked the contact paired.
            info!("PAIR: confirmed by {}", hex::encode(&author[..4]));
        },
        Ok(AppPayload::P2pOffer {
            from_device,
            to_device,
            session,
            in_reply_to,
            expires_at_ms,
            candidates,
            relay,
            token,
            disco_key,
        }) => {
            // Routed to the waiting P2P session, never stored.
            debug!(
                "P2P[{}]: received offer — {} cands",
                hex::encode(&author[..4]),
                candidates.len()
            );
            crate::net::p2p::deliver_offer(
                (author, from_device),
                to_device,
                crate::net::p2p::Offer {
                    session,
                    in_reply_to,
                    expires_at_ms,
                    candidates,
                    relay,
                    token,
                    disco_key,
                },
            );
        },
        Ok(AppPayload::P2p { .. }) => {
            // A sender this old cannot read our answer, so there is
            // nothing to do with its offer but let it go.
            debug!("P2P[{}]: legacy offer ignored", hex::encode(&author[..4]));
        },
        Ok(AppPayload::FileWant { file_id }) => {
            // Reverse wake, never stored: the push already revived us, so bring the P2P listener up
            // for the receiver's retry dial.
            debug!("P2P: FileWant received from {}", hex::encode(&author[..4]));
            crate::transfer::on_file_want(author, file_id);
        },
        Ok(AppPayload::Call(signal)) => {
            // Routed to the call engine, never stored. Only the direct chat with
            // the caller carries a call, so the answer goes to them alone.
            use crate::chats::conversation::Conversation;
            let direct = Conversation::get(&conv)
                .is_some_and(|c| c.kind == crate::chats::conversation::KIND_DIRECT)
                && Conversation::peer_of(&conv) == Some(author);
            if direct {
                crate::call::on_signal(author, conv, signal);
            } else {
                debug!("CALL: signal from {} outside a direct chat ignored", hex::encode(&author[..4]));
            }
        },
        Err(e) => {
            warn!("MESSAGE: undecodable AppPayload from {}: {e}", hex::encode(&author[..4]));
            // The ciphertext is already consumed. A newer app may send a variant we do not know;
            // discard it without tearing down the relay connection.
        },
    }
    Ok(())
}

fn receive_own_post(
    conv: [u8; 16], did: [u8; 16], accepted_at_ms: u64, reply_to: Option<[u8; 16]>, body: Body,
    forwarded: Option<String>,
) -> Result<()> {
    let me = crate::account::identity::Identity::require_ipk()?;
    let timestamp = accepted_at_secs(accepted_at_ms);
    let file = match &body {
        Body::Attachment { file_id, size, .. } => Some((*file_id, *size)),
        _ => None,
    };
    let saved = super::body::save_inbound_body(&conv, &me, &did, timestamp, reply_to, body)?;
    Message::adopt_own(&conv, &did)?;
    // Moving files between our devices is what Saved Messages is for: fetch on unmetered networks.
    if let Some((file_id, size)) = file
        && Conversation::get(&conv).is_some_and(|c| c.kind == crate::chats::conversation::KIND_SELF)
        && crate::transfer::downloads::allowed(
            crate::transfer::downloads::ORIGIN_SAVED,
            size,
            crate::transfer::sharing::unmetered(core()),
        )
    {
        core().spawn(async move {
            if let Err(e) = crate::transfer::download_automatic(file_id, true).await {
                debug!("MESSAGE: saved file not fetched yet: {e}");
            }
        });
    }
    let Some((saved, content)) = saved else { return Ok(()) };
    if let Some(from) = forwarded {
        let conn = core().db.messages().lock();
        crate::chats::message::Message::set_forwarded_tx(&conn, &conv, &did, &from)?;
    }
    MessageEv::Sent { id: saved.inner.id, conversation: conv, content, timestamp }.emit();
    Ok(())
}

/// The MLS leaf author, never the outer carrier, owns the target. A delete is kept even before its
/// target arrives; edits and revisions need the body to enforce the revision matrix.
pub(crate) fn receive_message_mutation(
    conversation: &[u8; 16], author: &[u8; 32], payload: AppPayload,
) -> Result<()> {
    match payload {
        AppPayload::Revise { target, body } => {
            crate::transfer::sharing::revoke(conversation, author, &target)?;
            if let Some((row, content)) = apply_revise_body(conversation, &target, body, false, Some(author))? {
                MessageEv::Edited { id: row.id, conversation: *conversation, content }.emit();
            }
        },
        AppPayload::Delete { target } => {
            if let Some(row) = Message::receive_delete(conversation, &target, author)? {
                MessageEv::Deleted { id: row.id, conversation: *conversation }.emit();
            }
        },
        _ => bail!("not a message mutation"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use common::PROTOCOL_VERSION;
    use common::proto::mls_wire::AttachmentSharing;
    use common::proto::mls_wire::MAX_EPOCH_AHEAD;
    use common::proto::mls_wire::MLS_ENVELOPE_VERSION;
    use common::proto::mls_wire::ReceiptDetails;
    use common::proto::mls_wire::ReceiptEntry;
    use common::proto::mls_wire::WelcomeEnvelopeP;
    use common::proto::pack::Packer;
    use common::types::bytes::ByteVec;
    use ed25519_dalek::Signer;
    use ed25519_dalek::SigningKey;
    use openmls::prelude::MlsMessageIn;
    use openmls::prelude::tls_codec::Deserialize as _;

    use super::*;
    use crate::chats::message::next_dispatch_id;
    use crate::messaging::body::save_inbound_body;
    use crate::messaging::send::SealedMessage;
    use crate::messaging::send::seal_application_message;
    use crate::messaging::session::lazy_create_group;
    use crate::messaging::session::leaf_signer_for_group;
    use mls::EpochCatchupBuffer;
    use mls::GroupMeta;
    use mls::KeyPackageStash;
    use crate::test_support::ScopedCore;
    use crate::test_support::data::identity;
    use mls::test_support::Party;
    use mls::test_support::found;
    use mls::test_support::with_failing_trigger;
    use crate::test_support::net::Device;
    use crate::test_support::net::FakeDhtClient;
    use crate::test_support::net::pair;

    fn storage_failure() -> Result<InboundDecoded> {
        Err(anyhow::Error::new(rusqlite::Error::InvalidQuery).context("save incoming"))
    }

    fn refused() -> Result<InboundDecoded> {
        Err(anyhow!("undecodable envelope"))
    }

    /// A dispatch that keeps failing is retried a few times and then settled, so it cannot hold
    /// the inbox; a storage failure is retried until it clears.
    /// A post from another of our devices is stored as ours: outgoing, never a notification, and
    /// its receipts wait only on the other person.
    #[tokio::test]
    async fn our_post_from_another_device_is_stored_as_sent() {
        let scope = ScopedCore::new();
        let db = scope.core.db;
        identity(&db.identity().lock(), 0xB6);
        let me = Identity::local_ipk().unwrap();
        let peer = Party::new(0xA6).ipk;
        let conv = Conversation::for_peer(&peer).unwrap();
        let did = next_dispatch_id();
        let post = AppPayload::Post { reply_to: None, body: Body::Text("from my laptop".into()) };
        receive_application_content(conv, me, did, 5_000, &post.ser().unwrap()).unwrap();
        let row = Message::get_by_dispatch(&conv, &did).unwrap().inner;
        assert!(row.outgoing);
        assert_eq!(row.status, crate::chats::message::STATUS_SENT);
        let conn = db.messages().lock();
        let audience: Vec<[u8; 32]> = conn
            .prepare("SELECT member FROM message_recipients WHERE message_id = ?1")
            .unwrap()
            .query_map([row.id.to_string()], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(audience, [peer]);
        let unseen: i64 = conn
            .query_row("SELECT COUNT(*) FROM messages WHERE notification_seen = 0", [], |r| r.get(0))
            .unwrap();
        assert_eq!(unseen, 0);
    }

    #[test]
    fn a_failing_dispatch_is_retried_a_bounded_number_of_times() {
        use Disposition::*;
        let rows = [
            (Ok(InboundDecoded::Welcome), 0, Settle),
            (Ok(InboundDecoded::WelcomeDropped), 0, Settle),
            (Ok(InboundDecoded::PairDeclined), 0, Settle),
            (Ok(InboundDecoded::ApplicationBuffered), 0, Ack),
            (Ok(InboundDecoded::ApplicationUndecryptable), 0, Ack),
            (Ok(InboundDecoded::ApplicationNoGroup { group_id: [0; 32] }), 0, Ack),
            (Ok(InboundDecoded::ApplicationStale), 0, Ack),
            (storage_failure(), 0, Retain),
            (storage_failure(), u8::MAX, Retain),
            (refused(), 1, Retain),
            (refused(), MAX_PROCESS_ATTEMPTS - 1, Retain),
            (refused(), MAX_PROCESS_ATTEMPTS, Settle),
        ];
        for (result, attempts, want) in rows {
            assert_eq!(disposition(&result, attempts), want, "{result:?} after {attempts}");
        }
    }

    #[test]
    fn dispatch_sig_binds_sender_recipient_and_payload() {
        let sender = mls::test_support::device(0x11, 1);
        let me = SigningKey::from_bytes(&[0x22; 32]).verifying_key();
        let deliver = |to: &VerifyingKey| {
            let from = sender.ipk();
            let sig =
                sender.sign(&dispatch_sig_message(PROTOCOL_VERSION, to.as_bytes(), &from, &[7; 16], b"envelope"));
            DeliverP {
                id:             [7; 16].into(),
                from:           from.into(),
                from_device:    sender.auth,
                payload:        b"envelope".to_vec().into(),
                sig:            sig.to_bytes().into(),
                accepted_at_ms: 0,
                ttl_ms:         0,
            }
        };
        verify_dispatch_sig(&me, &deliver(&me)).unwrap();

        let someone_else = SigningKey::from_bytes(&[0x33; 32]).verifying_key();
        assert!(verify_dispatch_sig(&me, &deliver(&someone_else)).is_err(), "replayed at us");
        let mut rewritten = deliver(&me);
        rewritten.payload = b"other".to_vec().into();
        assert!(verify_dispatch_sig(&me, &rewritten).is_err(), "payload rewritten");
        let mut reattributed = deliver(&me);
        reattributed.from = SigningKey::from_bytes(&[0x44; 32]).verifying_key().to_bytes().into();
        assert!(verify_dispatch_sig(&me, &reattributed).is_err(), "sender minted by the relay");
    }

    #[test]
    fn accepted_at_is_capped_at_the_local_clock() {
        assert_eq!(accepted_at_secs(1_000_999), 1_000);
        let before = now_secs();
        let capped = accepted_at_secs(u64::MAX);
        assert!((before..=now_secs()).contains(&capped));
    }

    /// An envelope that can never decrypt is answered with an outcome the relay acknowledges,
    /// never an error that has it redelivered forever. Only a forged one is an error.
    #[tokio::test]
    async fn envelopes_that_cannot_decrypt_get_a_typed_outcome() {
        let (alice, bob, dht) = (Device::new(3), Device::new(4), FakeDhtClient::default());
        let (mut group, joined) = pair(&alice, &bob, &dht).await;
        bob.unroot(&joined.group_id());
        // A second pair whose Welcome Bob never processed, as after a restore.
        bob.publish_keypackage(&dht).await;
        let dead = lazy_create_group(&alice.ctx(&dht), &alice.ipk, &alice.device, &bob.ipk)
            .await
            .unwrap()
            .group_id();
        let leaf = leaf_signer_for_group(&alice.provider, &group, &alice.ipk).unwrap();
        let sealed = seal_application_message(&alice.provider, &mut group, &leaf, b"hi").unwrap();
        let envelope = |gid: [u8; 32], epoch: u64| {
            use ed25519_dalek::Signer;
            let transcript =
                envelope_signing_input(PROTOCOL_VERSION, &bob.ipk, &gid, epoch, &sealed.mls_bytes);
            MlsApplicationEnvelopeP {
                version: MLS_ENVELOPE_VERSION,
                group_id: gid.into(),
                epoch,
                mls_message: ByteVec(sealed.mls_bytes.clone()),
                sender_sig: alice.device.sign(&transcript).to_bytes().into(),
            }
        };
        let check = |env| {
            process_application_inbound_for(&bob.ctx(&dht), &alice.device.auth, &bob.ipk, env, 0, [0; 16])
        };
        let buffered = || {
            bob.provider
                .storage()
                .with_conn(|c| {
                    c.query_row("SELECT COUNT(*) FROM mls_epoch_ahead", [], |r| r.get::<_, u32>(0))
                })
                .unwrap()
        };
        let (gid, epoch) = (joined.group_id(), joined.epoch());

        assert!(matches!(
            check(envelope(dead, epoch)),
            Ok(InboundDecoded::ApplicationNoGroup { group_id }) if group_id == dead
        ));
        assert!(matches!(check(envelope(gid, epoch - 1)), Ok(InboundDecoded::ApplicationStale)));
        assert!(matches!(
            check(envelope(gid, epoch + MAX_EPOCH_AHEAD + 1)),
            Ok(InboundDecoded::ApplicationStale)
        ));
        assert_eq!(buffered(), 0, "no copy is kept for an epoch that never comes");
        assert!(matches!(check(envelope(gid, epoch + 1)), Ok(InboundDecoded::ApplicationBuffered)));
        assert_eq!(buffered(), 1, "a near epoch waits for its commit");
        let mut forged = envelope(gid, epoch);
        forged.sender_sig.0[0] ^= 1;
        assert!(check(forged).is_err());

        let oversize = MlsEnvelopeP::Welcome(WelcomeEnvelopeP {
            version:       MLS_ENVELOPE_VERSION,
            group_id:      [0; 32].into(),
            sender_ipk:    alice.ipk.into(),
            recipient_ipk: bob.ipk.into(),
            sender_device: alice.device.auth,
            welcome_blob:  ByteVec(vec![0; MAX_WELCOME_BYTES + 1]),
            kp_ref_used:   [0; 32].into(),
            sender_sig:    [0; 64].into(),
            pairing:       None,
        })
        .ser()
        .unwrap();
        let refused = process_inbound_envelope(&bob.ctx(&dht), &alice.device.auth, &oversize, 0, [0; 16])
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("MAX_WELCOME_BYTES"), "{refused}");
    }

    /// A commit whose merge fails leaves the group at its epoch, so the redelivery still applies.
    #[tokio::test]
    async fn a_commit_that_fails_to_merge_is_left_whole_for_its_redelivery() {
        let (alice, bob, dht) = (Device::new(7), Device::new(8), FakeDhtClient::default());
        let (mut group, joined) = pair(&alice, &bob, &dht).await;
        let (gid, epoch) = (joined.group_id(), joined.epoch());
        bob.unroot(&gid);
        drop(joined);
        let leaf = leaf_signer_for_group(&alice.provider, &group, &alice.ipk).unwrap();
        let params = openmls::prelude::LeafNodeParameters::default();
        let commit =
            group.openmls().self_update(&alice.provider, &leaf, params).unwrap().into_commit();
        let bytes = SealedMessage::from_mls_out(&commit, gid, epoch)
            .unwrap()
            .address_to(&bob.ipk, &alice.device)
            .unwrap();
        let Ok(MlsEnvelopeP::Application(env)) = MlsEnvelopeP::deser(&bytes) else {
            panic!("not an application envelope")
        };

        // The merge writes the new tree; processing the commit does not.
        let fail_merge = format!(
            "CREATE TEMP TRIGGER fail_merge BEFORE INSERT ON mls_storage WHEN NEW.key_tag = {}
             BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
            mls::storage::tags::TREE
        );
        bob.db.mls().lock().execute_batch(&fail_merge).unwrap();
        let ctx = bob.ctx(&dht);
        assert!(
            process_application_inbound_for(&ctx, &alice.device.auth, &bob.ipk, env.clone(), 0, [1; 16])
                .is_err()
        );
        bob.db.mls().lock().execute_batch("DROP TRIGGER fail_merge;").unwrap();

        let mut stored = MlsGroupHandle::load(&bob.provider, &gid).unwrap().unwrap();
        assert_eq!(stored.epoch(), epoch);
        let message = MlsMessageIn::tls_deserialize_exact(&env.mls_message.0)
            .unwrap()
            .try_into_protocol_message()
            .unwrap();
        let ProcessedMessageContent::StagedCommitMessage(staged) =
            stored.process_incoming(&bob.provider, message).unwrap().content
        else {
            panic!("not a commit")
        };
        stored.merge_staged_commit(&bob.provider, *staged).unwrap();
        assert_eq!(stored.epoch(), epoch + 1);
    }

    /// A plaintext that fails to stage takes its decrypt back with it, and one that fails to save
    /// stays staged, so a redelivery delivers the message either way.
    #[tokio::test]
    async fn a_message_that_fails_to_stage_or_save_arrives_on_redelivery() {
        let scope = ScopedCore::new();
        let (alice, bob) = (Party::new(0xA6), Party::new(0xB6));
        let gid = [0xD6; 32];
        let meta = GroupMeta::founded("Retry".into(), alice.ipk);
        let (mut group, _) = found(&alice, gid, Some(&meta), [&bob]);
        let conversation = Conversation::join_group(&alice.ipk, &[alice.ipk, bob.ipk]).unwrap();
        Conversation::bind_group(&conversation, &gid).unwrap();
        let stash = KeyPackageStash::new(bob.db.clone());
        let (buffer, dht) = (EpochCatchupBuffer::new(bob.db.clone()), FakeDhtClient::default());
        let ctx = MlsContext { provider: &bob.provider, stash: &stash, buffer: &buffer, dht: &dht };
        let post = AppPayload::Post { reply_to: None, body: Body::Text("hello".into()) };
        let post = post.ser().unwrap();
        let sealed = seal_application_message(&alice.provider, &mut group, &alice.leaf, &post);
        let bytes = sealed.unwrap().address_to(&bob.ipk, &alice.device).unwrap();
        let Ok(MlsEnvelopeP::Application(env)) = MlsEnvelopeP::deser(&bytes) else {
            panic!("not an application envelope")
        };
        let id = next_dispatch_id();
        let receive =
            || process_application_inbound_for(&ctx, &alice.device.auth, &bob.ipk, env.clone(), 0, id);

        let failed = with_failing_trigger(&bob.db, "INSERT ON mls_group_received", receive);
        assert!(crate::utils::is_storage_error(&failed.unwrap_err()));
        let failed = with_failing_trigger(scope.core.db.messages(), "INSERT ON messages", receive);
        assert!(crate::utils::is_storage_error(&failed.unwrap_err()));
        assert!(matches!(receive(), Ok(InboundDecoded::ApplicationUndecryptable)));
        let sql = "SELECT content FROM messages WHERE conversation_id = ?1 AND dispatch_id = ?2";
        let key = (conversation.as_slice(), id.as_slice());
        let saved: String =
            scope.core.db.messages().lock().query_row(sql, key, |r| r.get(0)).unwrap();
        assert_eq!(saved, "hello");
    }

    /// Messages that arrive a commit early apply, once it lands, as their MLS author wrote them,
    /// whoever carried them.
    #[tokio::test]
    async fn caught_up_messages_apply_as_their_mls_author_wrote_them() {
        let scope = ScopedCore::new();
        let (alice, bob, carol) = (Party::new(0xA5), Party::new(0xB5), Party::new(0xC5));
        let db = scope.core.db;
        identity(&db.identity().lock(), 0xB5);
        let gid = [0xD5; 32];
        let meta = GroupMeta::founded("Catch-up".into(), alice.ipk);
        let (mut group, _) = found(&alice, gid, Some(&meta), [&bob, &carol]);
        let members = [alice.ipk, bob.ipk, carol.ipk];
        let conversation = Conversation::join_group(&alice.ipk, &members).unwrap();
        Conversation::bind_group(&conversation, &gid).unwrap();
        let stash = KeyPackageStash::new(bob.db.clone());
        let (buffer, dht) = (EpochCatchupBuffer::new(bob.db.clone()), FakeDhtClient::default());
        let ctx = MlsContext { provider: &bob.provider, stash: &stash, buffer: &buffer, dht: &dht };
        let receive = |sealed: SealedMessage, carrier: &Party, id| {
            let bytes = sealed.address_to(&bob.ipk, &carrier.device).unwrap();
            let Ok(MlsEnvelopeP::Application(env)) = MlsEnvelopeP::deser(&bytes) else {
                panic!("not an application envelope")
            };
            process_application_inbound_for(&ctx, &carrier.device.auth, &bob.ipk, env, 123_000, id).unwrap()
        };

        let id = next_dispatch_id;
        let (post, revised, edited, deleted, foreign) = (id(), id(), id(), id(), id());
        for (did, author) in [(revised, alice.ipk), (edited, alice.ipk), (foreign, carol.ipk)] {
            let original = Body::Text("original".into());
            save_inbound_body(&conversation, &author, &did, 1, None, original).unwrap();
        }
        let mine = Message::save_outgoing(conversation, "hello", None).unwrap().inner.dispatch_id;
        let mine: [u8; 16] = mine.try_into().unwrap();
        let attachment = |caption: &str, file_id| Body::Attachment {
            caption: caption.into(),
            group_id: None,
            mime: "application/octet-stream".into(),
            name: "f.bin".into(),
            size: 1,
            thumb: vec![],
            file_id,
        };
        let file = [0xF5; 32];
        let mut audience = vec![bob.ipk, carol.ipk];
        audience.sort_unstable();
        let grant = AttachmentSharing {
            message_id: post,
            file_id: file,
            size: 1,
            expires_at: now_secs() + 3600,
            recipients: audience.clone(),
        };
        let (delivered_at, read_at) = (Some(100), Some(101));
        let receipt = ReceiptEntry { message_id: mine, delivered_at, read_at };
        let image = b"\0\0\0\x0cftypavif".to_vec();
        let revision = Body::Text("revised".into());
        // In arrival order, each with its carrier and dispatch id. The grant outruns its post.
        let rows = [
            (AppPayload::AttachmentSharing(grant), &bob, id()),
            (AppPayload::Post { reply_to: None, body: attachment("file", file) }, &alice, post),
            (AppPayload::Revise { target: revised, body: revision }, &carol, id()),
            (AppPayload::Revise { target: edited, body: Body::Text("edited".into()) }, &carol, id()),
            (AppPayload::Delete { target: deleted }, &carol, id()),
            (AppPayload::Delete { target: foreign }, &alice, id()),
            (AppPayload::ReceiptDetails(ReceiptDetails { entries: vec![receipt] }), &carol, id()),
            (AppPayload::Avatar { revision: 10, avif: Some(image.clone()) }, &alice, id()),
            (AppPayload::AvatarSync { known_revision: Some(9), reply: true }, &alice, id()),
            (AppPayload::AvatarAck { revision: 9 }, &alice, id()),
        ];
        let epoch = group.epoch();
        let commit = alice.update(&mut group);
        group.merge_pending_commit(&alice.provider).unwrap();
        for (payload, carrier, id) in rows {
            let bytes = payload.ser().unwrap();
            let sealed = seal_application_message(&alice.provider, &mut group, &alice.leaf, &bytes);
            let outcome = receive(sealed.unwrap(), carrier, id);
            assert!(matches!(outcome, InboundDecoded::ApplicationBuffered));
        }
        assert!(crate::chats::media::get(&conversation, &post).unwrap().is_none());
        let before = crate::people::avatar::generation();
        receive(SealedMessage::from_mls_out(&commit, gid, epoch).unwrap(), &alice, id());

        let stored = |did: [u8; 16]| -> (String, Vec<u8>) {
            let sql = "SELECT content, sender_ipk FROM messages \
                       WHERE conversation_id = ?1 AND dispatch_id = ?2";
            let key = (conversation.as_slice(), did.as_slice());
            db.messages().lock().query_row(sql, key, |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
        };
        let media = crate::chats::media::get(&conversation, &post).unwrap().unwrap();
        assert_eq!(media.file_id, Some(file.to_vec()));
        assert_eq!(stored(post).1, alice.ipk);
        assert!(crate::chats::seen::Seen::contains(&alice.ipk, &post));
        let sql = "SELECT author, group_id, recipients FROM attachment_sharing \
                   WHERE conversation_id = ?1 AND message_id = ?2";
        let key = (conversation.as_slice(), post.as_slice());
        let shared: (Vec<u8>, Vec<u8>, Vec<u8>) = db
            .messages()
            .lock()
            .query_row(sql, key, |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap();
        let recipients = postcard::to_allocvec(&audience).unwrap();
        assert_eq!(shared, (alice.ipk.to_vec(), gid.to_vec(), recipients));

        let content = [revised, edited, foreign].map(|did| stored(did).0);
        assert_eq!(content, ["revised", "edited", "original"]);
        let late = [0xF6; 32];
        let body = attachment("late", late);
        let saved = save_inbound_body(&conversation, &alice.ipk, &deleted, 1, None, body);
        assert!(saved.unwrap().is_none());
        assert!(crate::chats::media::get(&conversation, &deleted).unwrap().is_none());
        let offer = crate::chats::media::attachment_offer_tx(&db.messages().lock(), &late);
        assert!(offer.unwrap().is_none());

        let info = crate::chats::receipts::info(&conversation, &mine).unwrap();
        let seat = |who: [u8; 32]| {
            let r = info.recipients.iter().find(|r| r.member == who).unwrap();
            (r.status, r.delivered_at, r.read_at)
        };
        assert!(info.complete);
        let read = (4, delivered_at, read_at);
        assert_eq!([seat(alice.ipk), seat(carol.ipk)], [read, (0, None, None)]);

        assert!(
            crate::people::avatar::get(&alice.ipk).is_none(),
            "retired profile controls cannot restore pictures"
        );
        assert_eq!(crate::people::avatar::generation(), before);
    }
}
