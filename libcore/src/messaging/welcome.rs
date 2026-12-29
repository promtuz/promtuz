//! Pairing and Welcomes: starting a pair, accepting a Welcome, and introducing ourselves.

use anyhow::Result;
use anyhow::anyhow;
use anyhow::bail;
use anyhow::ensure;
use common::proto::mls_wire::AppPayload;
use common::proto::mls_wire::PairingP;
use common::proto::mls_wire::WelcomeEnvelopeP;
use log::debug;
use log::info;
use log::warn;

use super::send_control;
use super::send_control_to;
use super::session::MlsContext;
use super::session::lazy_create_group_paired;
use crate::data::contact::Contact;
use crate::data::conversation::Conversation;
use crate::data::identity::Identity;
use crate::delivery::send_pair_decline;
use crate::mls::EpochCatchupBuffer;
use crate::mls::KeyPackageStash;
use crate::mls::MlsGroupHandle;
use crate::mls::PromtuzMlsProvider;
use crate::mls::process_welcome;
use crate::quic::dht_client::DhtClient;
use crate::state::core;

/// Proof of pair: being decryptable is what marks the inviter's contact paired.
pub async fn send_pair_ack(to: [u8; 32]) -> Result<()> {
    let conversation = Conversation::for_peer(&to)?;
    send_control(conversation, AppPayload::PairAck).await
}

/// `from` deleted our direct chat and its pair group. We drop our copy of the group but keep the
/// history; our next message starts a fresh pair, which reaches them as a request.
pub(crate) fn unpaired(conversation: [u8; 16], from: [u8; 32]) {
    let direct = Conversation::get(&conversation)
        .is_some_and(|c| c.kind == crate::data::conversation::KIND_DIRECT);
    let Some(gid) = Conversation::group_of(&conversation) else { return };
    if !direct || Conversation::peer_of(&conversation) != Some(from) {
        return;
    }
    match Contact::unpair(&from) {
        Ok(true) => {},
        Ok(false) => return,
        Err(e) => {
            return warn!("PAIR: could not drop the pair {} ended: {e}", hex::encode(&from[..4]));
        },
    }
    if let Err(e) = Conversation::unbind_group(&conversation) {
        warn!("PAIR: could not unbind the ended pair group: {e}");
    }
    crate::p2p::drop_link(&from);
    crate::api::messaging::purge_mls_group(&gid);
    info!("PAIR: {} deleted our chat; the next message starts a fresh pair", hex::encode(&from[..4]));
}

/// Confirm a working pair with `to`. Profile grants follow accepted contact status.
pub(crate) fn confirm_pair(to: [u8; 32]) {
    core().spawn(async move {
        if let Err(e) = send_pair_ack(to).await {
            warn!("PAIR: ack send to {} failed: {e}", hex::encode(&to[..4]));
        }
    });
}

/// Builds the pair group and publishes a Welcome carrying our invite and name. The contact is saved
/// as pending only on success, so an unreachable peer leaves no dead row.
/// `held` is [`super::session::pairing_guard`], taken before the caller moved on.
pub async fn pair(
    to: [u8; 32], peer_name: String, pairing: PairingP, held: Option<tokio::sync::OwnedMutexGuard<()>>,
) -> Result<()> {
    pair_with_consent(to, peer_name, Some(pairing), held).await
}

pub(crate) async fn pair_with_consent(
    to: [u8; 32], peer_name: String, pairing: Option<PairingP>, held: Option<tokio::sync::OwnedMutexGuard<()>>,
) -> Result<()> {
    let our_ipk = Identity::local_ipk().ok_or_else(|| anyhow!("identity not found"))?;
    let ipk_signer = crate::data::device::ThisDevice::for_ipk(&our_ipk)?;

    let client = core()
        .session()
        .map(|s| s.dht.clone())
        .ok_or_else(|| anyhow!("not connected to a relay; reconnect before pairing"))?;
    let provider = PromtuzMlsProvider::shared();
    let stash = KeyPackageStash::new(core().db.mls());
    let buffer = EpochCatchupBuffer::new(core().db.mls());
    let ctx = MlsContext {
        provider: &provider,
        stash:    &stash,
        buffer:   &buffer,
        dht:      client.as_ref(),
    };

    // A first send racing this waits, then adopts the group instead of making its own.
    let _pairing = match held {
        Some(guard) => guard,
        None => super::session::group_create_lock(&to).lock_owned().await,
    };
    let group = lazy_create_group_paired(&ctx, &our_ipk, &ipk_signer, &to, pairing).await?;
    Contact::save_pending(to, peer_name)?;
    if let Err(e) = Contact::set_mls_group_id(&to, &group.group_id()) {
        warn!("PAIR: persist mls_group_id failed: {e}");
    }
    core().spawn(crate::groups::devices::seat_siblings(group.group_id()));
    Ok(())
}

/// Group pictures still travel through MLS until group storage is migrated.
pub(crate) fn send_group_picture_to(conversation: [u8; 16], who: [u8; 32]) {
    let me = Identity::local_ipk().unwrap_or_default();
    if !Conversation::may_edit(&conversation, &me) {
        return;
    }
    let Some((revision, avif)) = crate::data::group_picture::snapshot(&conversation) else { return };
    core().spawn(async move {
        if let Err(e) =
            send_control_to(conversation, AppPayload::GroupPicture { revision, avif }, who).await
        {
            debug!("GROUP: could not send picture to member: {e}");
        }
    });
}

/// The other person in a direct chat.
fn pair_peer(group: &MlsGroupHandle, ours: &[u8; 32]) -> Option<[u8; 32]> {
    group.roster().into_iter().find(|r| r != ours)
}

/// The group context, not the roster, says whether this is a group: a group of two and a pair
/// have the same roster. A group chat always gets its own conversation, never a DM's.
pub(crate) fn home_for_group(group: &MlsGroupHandle, from: &[u8; 32]) -> Result<[u8; 16]> {
    let gid = group.group_id();
    if let Some(id) = Conversation::for_group(&gid) {
        return Ok(id); // already homed; a redelivered Welcome mints no second one
    }
    let Some(meta) = group.group_meta() else {
        ensure!(!group.is_group_chat(), "cannot open unsupported group rules as a direct chat");
        let our_ipk = Identity::local_ipk().ok_or_else(|| anyhow!("identity not found"))?;
        let peer = pair_peer(group, &our_ipk).unwrap_or(*from);
        let id = Conversation::for_peer(&peer)?;
        Conversation::bind_group(&id, &gid)?;
        let _ = Contact::set_mls_group_id(&peer, &gid);
        return Ok(id);
    };
    let roster = group.roster();
    // Our devices sync on the device channel now.
    if meta.own {
        crate::api::messaging::purge_mls_group(&gid);
        bail!("own groups are retired");
    }
    // A re-founded group carries on the chat it replaces.
    if let Some(id) = crate::groups::migration::moving(group, &meta, from) {
        if let Some(old) = Conversation::group_of(&id) {
            crate::api::messaging::purge_mls_group(&old);
        }
        Conversation::bind_group(&id, &gid)?;
        Conversation::sync_group(&id, &roster, Some(&meta))?;
        crate::groups::resume(id);
        info!("GROUP: {} moved to its re-founded group", hex::encode(&id[..4]));
        return Ok(id);
    }
    // Roles from the context, not from `from`: on a group re-opened by an
    // arriving message, `from` is whoever spoke first, not who runs the group.
    let id = Conversation::join_group(&meta.founder, &roster)?;
    Conversation::bind_group(&id, &gid)?;
    Conversation::sync_group(&id, &roster, Some(&meta))?;
    if !meta.title.is_empty() {
        let _ = Conversation::set_title(&id, &meta.title);
    }
    // Whatever the committer sent us before our Welcome landed was dropped:
    // the group's photo. Ask again.
    let committer = meta.effective().committer;
    if Identity::get().is_some_and(|i| i.ipk() != committer) {
        core().spawn(async move {
            let ask = AppPayload::GroupRequest(common::proto::mls_wire::GroupRequest::Sync);
            if let Err(e) = send_control_to(id, ask, committer).await {
                debug!("GROUP: could not ask the committer to catch us up: {e}");
            }
        });
    }
    crate::groups::resume(id);
    info!(
        "GROUP: opened one with {} members as conversation {}",
        roster.len(),
        hex::encode(&id[..4])
    );
    Ok(id)
}

pub(super) fn valid_initial_pair(
    roster: &[[u8; 32]], has_group_meta: bool, ours: &[u8; 32], peer: &[u8; 32],
) -> bool {
    !has_group_meta
        && roster.len() == 2
        && ours != peer
        && roster.contains(ours)
        && roster.contains(peer)
}

/// Who a Welcome lets in, by the sender's standing with us.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Admission {
    /// A contact, or a group we are recovering: no new contact and no request.
    Known,
    /// A stranger with an invite we minted becomes a contact.
    Invited,
    /// A stranger, or a requester still waiting, opens a message request.
    Request,
    Refused,
}

/// `status` is the sender's contact status. `requests_allowed` is asked only about a stranger
/// without an invite.
fn admission(
    recovering_group: bool, status: Option<u8>, invited: bool,
    requests_allowed: impl FnOnce() -> bool,
) -> Admission {
    if recovering_group || status.is_some_and(|s| s != crate::data::contact::PAIR_STATUS_REQUEST) {
        Admission::Known
    } else if invited {
        Admission::Invited
    } else if status.is_some() || requests_allowed() {
        Admission::Request
    } else {
        Admission::Refused
    }
}

/// Whether the Welcome was accepted; the caller acks either way, so queued junk cannot block inbox
/// sync. A refusal after the gates is answered with a `PairDecline`; an accepted pair is confirmed.
pub(super) fn process_welcome_inbound<C: DhtClient>(
    ctx: &MlsContext<'_, C>, sender_ipk: [u8; 32], env: WelcomeEnvelopeP, history: Option<&[u8]>,
) -> Result<bool> {
    if env.sender_ipk.0 != sender_ipk {
        warn!("MLS: dropped Welcome with sender_ipk mismatch with DispatchP.from");
        return Ok(false);
    }

    // The signature already binds `recipient_ipk`, but a delivery bug could still hand us another
    // device's envelope: drop and ack it rather than retry forever.
    let our_ipk = Identity::local_ipk().ok_or_else(|| anyhow!("identity not found"))?;
    let dropped = |why: &str| {
        info!("MLS: dropped a Welcome from {} into {}: {why}", hex::encode(&sender_ipk[..4]), hex::encode(&env.group_id.0[..4]));
        Ok(false)
    };
    if env.recipient_ipk.0 != our_ipk {
        warn!(
            "MLS: dropped Welcome addressed to {} (we are {})",
            hex::encode(&env.recipient_ipk.0[..4]),
            hex::encode(&our_ipk[..4])
        );
        return Ok(false);
    }
    // Every device gets each dispatched Welcome; only the one whose KeyPackage it names can join.
    if !ctx.stash.holds(&env.kp_ref_used.0) {
        return dropped("this device doesn't hold its key package");
    }

    // A stranger's Welcome needs an invite we minted, or opens a message request when allowed. The
    // name is saved only after a successful accept, so a failed one leaves no contact behind.
    if crate::requests::is_blocked(&sender_ipk) {
        return dropped("they are blocked");
    }
    let left = crate::groups::member_requests::way_out(&env.group_id.0);
    if left.is_some() && history.is_none() {
        return dropped("we left");
    }
    let bound = Conversation::for_group(&env.group_id.0);
    // A pair's chat is only ever handed back to the same person, or a stranger knowing a pair's id
    // could take over its chat after a restore.
    if sender_ipk != our_ipk
        && let Some(peer) = bound.as_ref().and_then(Conversation::direct_peer)
        && peer != sender_ipk
    {
        warn!("MLS: dropped a Welcome into someone else's chat");
        return Ok(false);
    }
    let recovering_group = left.is_none() && history.is_some() && bound.is_some_and(|c| Conversation::direct_peer(&c).is_none());
    let status = Contact::status(&sender_ipk);
    let invite = env.pairing.as_ref().filter(|p| Identity::verify_invite(&p.invite));
    // Our own listed device seats this one in a chat the account is in.
    let own = sender_ipk == our_ipk;
    if own && crate::data::device::listed(&env.sender_device) != Some(true) {
        warn!("MLS: dropped a Welcome from an unlisted device of ours");
        return Ok(false);
    }
    let refounding = !own && crate::groups::migration::awaited_from(&sender_ipk);
    let admitted = if own || refounding {
        Admission::Known
    } else {
        admission(recovering_group, status, invite.is_some(), crate::requests::admits_stranger)
    };
    let (new_contact_name, redeemed_invite, request) = match (admitted, invite) {
        (Admission::Known, _) => (None, None, false),
        (Admission::Invited, Some(pairing)) => (
            Some(pairing.sender_name.chars().take(32).collect::<String>()),
            Some(pairing.invite.clone()),
            false,
        ),
        (Admission::Request, _) => (None, None, true),
        _ => {
            warn!(
                "MLS: dropped Welcome from unknown sender {} (no valid invite)",
                hex::encode(&sender_ipk[..4])
            );
            return Ok(false);
        },
    };
    // A request that fails to build is dropped silently; only the user declines one.
    let group_id = env.group_id.0;
    let refuse = || -> Result<bool> {
        if !request {
            core().spawn(async move {
                let reason = common::proto::mls_wire::DECLINE_GROUP_BUILD_FAILED;
                if let Err(e) = send_pair_decline(sender_ipk, group_id, reason).await {
                    warn!("PAIR: decline send failed: {e}");
                }
            });
        }
        Ok(false)
    };

    // After the gate, an accept failure is a decline rather than an error: we were invited but
    // could not build the group.
    let existed = MlsGroupHandle::load(ctx.provider, &env.group_id.0)?.is_some();
    if history.is_none() && existed {
        return dropped("we are in it already");
    }
    let accepted = if let Some(history) = history {
        let kp_ref = env.kp_ref_used.0;
        let accepted = crate::mls::recovery::accept_welcome(
            ctx.provider,
            &env,
            history,
            crate::groups::member_requests::refresh_request(&env.group_id.0).as_ref(),
            crate::groups::member_requests::known_anchor(&env.group_id.0),
            left.as_deref(),
        );
        if accepted.is_ok()
            && let Err(e) = ctx.stash.on_consumed(&kp_ref)
        {
            warn!("MLS: stash on_consumed failed: {e}");
        }
        accepted
    } else {
        process_welcome_inbound_no_contacts(ctx, sender_ipk, env)
    };
    let mut group = match accepted {
        Ok(g) => g,
        Err(e) => {
            let error = anyhow::Error::from(e);
            if crate::utils::is_storage_error(&error) { return Err(error); }
            warn!("MLS: welcome accept failed from {}: {error}", hex::encode(&sender_ipk[..4]));
            // A redelivered or outdated invitation to a chat we already hold declines nothing.
            if existed {
                return Ok(false);
            }
            return refuse();
        },
    };

    // Let in only to re-found a chat of ours, it must do exactly that.
    if refounding
        && status.is_none_or(|s| s == crate::data::contact::PAIR_STATUS_REQUEST)
        && !group.group_meta().is_some_and(|m| crate::groups::migration::moving(&group, &m, &sender_ipk).is_some())
    {
        let _ = group.delete(ctx.provider);
        return Ok(false);
    }
    // A stranger may only open a direct chat, or a signed Welcome could pull a multi-person group
    // into a conversation the user believed was private.
    // A direct chat holds exactly its two people, whoever sent it.
    let pair = group.meta().is_some_and(|m| m.pair);
    let peer = if own { pair_peer(&group, &our_ipk) } else { Some(sender_ipk) };
    if own && pair && peer.is_some_and(|p| crate::requests::is_blocked(&p)) {
        let _ = group.delete(ctx.provider);
        return Ok(false);
    }
    if (new_contact_name.is_some() || request || pair)
        && !peer.is_some_and(|peer| {
            valid_initial_pair(&group.roster(), group.group_meta().is_some(), &our_ipk, &peer)
        })
    {
        let _ = group.delete(ctx.provider);
        warn!("MLS: initial pairing Welcome was not a two-person direct chat");
        return refuse();
    }

    if history.is_some() {
        let path =
            crate::mls::recovery::history(ctx.provider, &group.group_id(), group.branch_id())?;
        crate::groups::member_requests::anchor(&group.group_id(), path[0].branch.0)?;
        if left.is_some() {
            crate::groups::came_back(&group.group_id())?;
        }
        crate::groups::member_requests::refreshed(&group.group_id())?;
    }
    // Accepted: save the contact, which defaults to paired.
    if let Some(name) = new_contact_name {
        match Contact::save(sender_ipk, name) {
            Ok(_) => info!("IDENTITY: paired with {}", hex::encode(&sender_ipk[..4])),
            Err(e) => warn!("IDENTITY: failed to save paired contact: {e}"),
        }
        if let Some(invite) = redeemed_invite {
            Identity::spend_invite(&invite);
        }
    }
    // Without its row the chat would open as an ordinary one, ungated.
    if request && status.is_none() {
        if let Err(e) = Contact::save_request(sender_ipk) {
            let _ = group.delete(ctx.provider);
            warn!("REQUEST: could not record a request from {}: {e}", hex::encode(&sender_ipk[..4]));
            return Ok(false);
        }
        info!("REQUEST: message request from {}", hex::encode(&sender_ipk[..4]));
    }
    if let Some(conversation) = Conversation::for_group(&group.group_id()) {
        Conversation::sync_group(&conversation, &group.roster(), group.group_meta().as_ref())?;
        crate::groups::resume(conversation);
    }
    if let Err(e) = home_for_group(&group, &sender_ipk) {
        // The MLS state is sound; we just have nowhere to show it. Say so
        // loudly rather than silently filing a group under someone's DM.
        warn!("MLS: welcomed into a group we could not open a chat for: {e}");
    }

    info!(
        "MLS: welcome from {} activated group {}",
        hex::encode(&sender_ipk[..4]),
        hex::encode(&group.group_id()[..4])
    );
    // A request waits for the user to accept it.
    if !own && !refounding && !crate::requests::is_request(&sender_ipk) {
        confirm_pair(sender_ipk);
    }
    Ok(true)
}

/// Builds the group and marks the KeyPackage consumed without touching contacts. The caller must
/// already have gated the sender.
pub fn process_welcome_inbound_no_contacts<C: DhtClient>(
    ctx: &MlsContext<'_, C>, sender_ipk: [u8; 32], env: WelcomeEnvelopeP,
) -> Result<MlsGroupHandle> {
    if env.sender_ipk.0 != sender_ipk {
        bail!("welcome envelope sender_ipk mismatch with DispatchP.from");
    }
    let kp_ref = env.kp_ref_used.0;
    let group = process_welcome(ctx.provider, &env)?;
    if let Err(e) = ctx.stash.on_consumed(&kp_ref) {
        warn!("MLS: stash on_consumed failed: {e}");
    }
    Ok(group)
}

/// After this many failed polls, a Welcome from an unknown sender is acked and dropped.
const POLL_WELCOMES_MAX_RETRY: u8 = 5;

/// Returns how many Welcomes were accepted. Every outcome is acked except an error from an
/// unknown sender, held for `POLL_WELCOMES_MAX_RETRY` polls.
pub async fn poll_welcomes<C: DhtClient>(ctx: &MlsContext<'_, C>) -> Result<usize> {
    let entries = ctx.dht.fetch_welcomes().await.map_err(|e| anyhow!("fetch_welcomes: {e}"))?;

    let retries = &core().messaging.welcome_retries;
    let mut ack_ids: Vec<[u8; 8]> = Vec::with_capacity(entries.len());
    let mut count = 0usize;
    let mut fatal = None;
    for entry in entries {
        // Made for a sibling's KeyPackage: acking would delete it before that device fetches it.
        // ponytail: siblings' Welcomes are refetched each poll; name the device in the envelope
        // for a per-device prefix if that volume matters.
        if !ctx.stash.holds(&entry.envelope.kp_ref_used.0) {
            continue;
        }
        // A queued Welcome has no verified dispatch around it: the envelope's own `sender_ipk`,
        // checked by `process_welcome`'s signature verification, is the authentication.
        let sender_ipk = entry.envelope.sender_ipk.0;
        let welcome_id = entry.welcome_id.0;
        let known_contact = Contact::exists(&sender_ipk);
        let gid = entry.envelope.group_id.0;
        let envelope = common::proto::mls_wire::MlsEnvelopeP::Welcome(entry.envelope.clone());
        let prepared = crate::mls::privacy::prepare_direct_envelope(
            ctx.provider, &envelope, &entry.envelope.sender_device,
        );
        let outcome = match prepared {
            Err(error) if crate::utils::is_storage_error(&error) => {
                fatal = Some(error);
                break;
            },
            Err(error) => Err(error),
            Ok(private) => {
                let _gate = crate::sync::private_chat::gate_read();
                let deferred = match crate::mls::privacy::welcome_deferred(ctx.provider, &gid) {
                    Ok(deferred) => deferred,
                    Err(error) => {
                        fatal = Some(error);
                        break;
                    },
                };
                if deferred && !private {
                    Err(anyhow!("welcome does not belong to the private chat"))
                } else if deferred {
                    let payload = match postcard::to_allocvec(&envelope) {
                        Ok(payload) => payload,
                        Err(error) => {
                            fatal = Some(error.into());
                            break;
                        },
                    };
                    let mut hasher = blake3::Hasher::new_derive_key("promtuz 2026-12 private welcome buffer");
                    hasher.update(&welcome_id);
                    hasher.update(&sender_ipk);
                    hasher.update(&gid);
                    let buffer_id: [u8; 16] = hasher.finalize().as_bytes()[..16].try_into().expect("16-byte id");
                    match crate::mls::privacy::maybe_buffer(
                        ctx.provider,
                        &envelope,
                        &entry.envelope.sender_device,
                        &payload,
                        common::utils::now_ms(),
                        &buffer_id,
                    ) {
                        Ok(true) => {
                            ack_ids.push(welcome_id);
                            retries.lock().remove(&welcome_id);
                            continue;
                        },
                        Ok(false) => process_welcome_inbound(ctx, sender_ipk, entry.envelope, None),
                        Err(error) if crate::utils::is_storage_error(&error) => {
                            fatal = Some(error);
                            break;
                        },
                        Err(error) => Err(error),
                    }
                } else {
                    process_welcome_inbound(ctx, sender_ipk, entry.envelope, None)
                }
            },
        };
        match outcome {
            Ok(accepted) => {
                if accepted {
                    super::early::replay(ctx, &gid).await;
                }
                ack_ids.push(welcome_id);
                count += usize::from(accepted);
                retries.lock().remove(&welcome_id);
            },
            Err(e) => {
                if crate::utils::is_storage_error(&e) {
                    fatal = Some(e);
                    break;
                }
                if known_contact {
                    // Re-fetching the same bytes from a known contact will not help, so ack.
                    log::warn!(
                        "MLS: poll_welcomes: drop bad welcome from known contact {}: {e}",
                        hex::encode(&sender_ipk[..4])
                    );
                    ack_ids.push(welcome_id);
                    retries.lock().remove(&welcome_id);
                } else {
                    // Hold for the next reconnect: the sender may become a contact meanwhile.
                    let mut counts = retries.lock();
                    let entry_count = counts.entry(welcome_id).or_insert(0);
                    *entry_count = entry_count.saturating_add(1);
                    let attempts = *entry_count;
                    drop(counts);
                    log::warn!(
                        "MLS: poll_welcomes: hold welcome from unknown {} (attempt {}/{}): {e}",
                        hex::encode(&sender_ipk[..4]),
                        attempts,
                        POLL_WELCOMES_MAX_RETRY
                    );
                    if attempts >= POLL_WELCOMES_MAX_RETRY {
                        log::warn!(
                            "MLS: poll_welcomes: ack-and-drop welcome from unknown {} after {} attempts",
                            hex::encode(&sender_ipk[..4]),
                            attempts
                        );
                        ack_ids.push(welcome_id);
                        retries.lock().remove(&welcome_id);
                    }
                }
            },
        }
    }

    if !ack_ids.is_empty()
        && let Err(e) = ctx.dht.ack_welcomes(&ack_ids).await
    {
        log::warn!("MLS: poll_welcomes: ack_welcomes failed: {e}");
    }
    if let Some(error) = fatal {
        return Err(error);
    }

    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messaging::react;
    use crate::messaging::session::build_self_credential;
    use crate::messaging::session::fetch_verified_keypackages;
    use crate::mls::GroupMeta;
    use crate::mls::make_welcome_envelope;
    use crate::test_support::ScopedCore;
    use crate::test_support::data::identity;
    use crate::test_support::net::Device;
    use crate::test_support::net::FakeDhtClient;

    /// Who a Welcome lets in. Only a stranger without our invite depends on the requests setting.
    #[test]
    fn welcome_admission_follows_the_senders_standing() {
        use Admission::*;

        use crate::data::contact::PAIR_STATUS_PAIRED as PAIRED;
        use crate::data::contact::PAIR_STATUS_PENDING as PENDING;
        use crate::data::contact::PAIR_STATUS_REQUEST as REQUEST;
        // (recovering a group, contact status, invited, requests on) -> (admission, setting read)
        let rows = [
            ((true, None, false, false), (Known, false)),
            ((false, Some(PAIRED), false, false), (Known, false)),
            ((false, Some(PENDING), false, false), (Known, false)),
            ((false, Some(REQUEST), false, false), (Request, false)),
            ((false, Some(REQUEST), true, false), (Invited, false)),
            ((false, None, true, false), (Invited, false)),
            ((false, None, false, true), (Request, true)),
            ((false, None, false, false), (Refused, true)),
        ];
        for ((recovering, status, invited, requests_on), want) in rows {
            let asked = std::cell::Cell::new(false);
            let got = admission(recovering, status, invited, || {
                asked.set(true);
                requests_on
            });
            assert_eq!((got, asked.get()), want, "{recovering} {status:?} {invited} {requests_on}");
        }
    }

    #[test]
    fn discovery_consent_cannot_be_used_to_join_a_room_or_a_different_peer() {
        let (me, peer, third) = ([1u8; 32], [2u8; 32], [3u8; 32]);
        assert!(valid_initial_pair(&[peer, me], false, &me, &peer));
        assert!(!valid_initial_pair(&[peer, me], true, &me, &peer));
        assert!(!valid_initial_pair(&[peer, me, third], false, &me, &peer));
        assert!(!valid_initial_pair(&[third, me], false, &me, &peer));
        assert!(!valid_initial_pair(&[me, me], false, &me, &me));
    }

    /// A stranger's Welcome opens a silent request only while requests are on, never a group. Only
    /// the peer ends the accepted pair, and blocking drops their next Welcome.
    #[tokio::test]
    async fn stranger_welcome_is_a_silent_request_until_accepted() {
        async fn welcome(
            from: &Device, to: &Device, dht: &FakeDhtClient, gid: [u8; 32],
            meta: Option<&GroupMeta>,
        ) -> WelcomeEnvelopeP {
            let fetched = fetch_verified_keypackages(&from.ctx(dht), &to.ipk).await;
            let (kp, kp_ref) = fetched.unwrap().swap_remove(0);
            let (leaf, credential) = build_self_credential(&from.device).unwrap();
            leaf.store(from.provider.storage()).unwrap();
            let (provider, leaf) = (&from.provider, &leaf);
            let mut group = MlsGroupHandle::create(provider, leaf, credential, &gid, meta).unwrap();
            let (_, welcome) = group.add_members(provider, leaf, &[kp]).unwrap();
            group.merge_pending_commit(provider).unwrap();
            make_welcome_envelope(welcome, gid, from.ipk, to.ipk, kp_ref, &from.device).unwrap()
        }
        let scope = ScopedCore::new();
        let (bob, alice, mallory) = (Device::new(0xB1), Device::new(0xA1), Device::new(0xE1));
        identity(&scope.core.db.identity().lock(), 0xB1);
        let dht = FakeDhtClient::default();
        for _ in 0..4 {
            bob.publish_keypackage(&dht).await;
        }
        let ctx = bob.ctx(&dht);
        let admit = |from: &Device, envelope| {
            process_welcome_inbound(&ctx, from.ipk, envelope, None).unwrap()
        };

        crate::requests::set_message_requests_enabled(false).unwrap();
        let first = welcome(&alice, &bob, &dht, [0xA2; 32], None).await;
        assert!(!admit(&alice, first.clone()));
        assert_eq!(Contact::status(&alice.ipk), None);
        crate::requests::set_message_requests_enabled(true).unwrap();
        assert!(admit(&alice, first));
        let chat = Conversation::for_peer(&alice.ipk).unwrap();
        assert!(crate::requests::is_request_chat(&chat));
        assert!(crate::api::messaging::get_conversation(chat.to_vec()).unwrap().unwrap().request);
        assert!(crate::api::messaging::get_contacts().iter().all(|c| c.ipk != alice.ipk));
        let refused = |e: anyhow::Error| {
            e.to_string().contains("request") || panic!("not the request gate: {e}")
        };
        assert!(refused(send_control(chat, AppPayload::PairAck).await.unwrap_err()));
        assert!(refused(react(chat, [1; 16], "👍".into(), true).await.unwrap_err()));
        let meta = GroupMeta::founded("Spam".into(), alice.ipk);
        assert!(!admit(&alice, welcome(&alice, &bob, &dht, [0xA3; 32], Some(&meta)).await));

        crate::requests::accept_message_request(alice.ipk.to_vec()).unwrap();
        assert!(Contact::is_paired(&alice.ipk) && !crate::requests::is_request_chat(&chat));
        let group_chat = Conversation::join_group(&alice.ipk, &[alice.ipk, bob.ipk]).unwrap();
        Conversation::bind_group(&group_chat, &[0xA4; 32]).unwrap();
        let carol = [0xC1; 32];
        Contact::save(carol, "Carol".into()).unwrap();
        unpaired(group_chat, alice.ipk);
        unpaired(chat, carol);
        assert!(Contact::is_paired(&alice.ipk) && Contact::is_paired(&carol));
        assert!(Conversation::group_of(&chat).is_some());
        unpaired(chat, alice.ipk);
        assert_eq!(Contact::status(&alice.ipk), Some(crate::data::contact::PAIR_STATUS_PENDING));
        assert!(Conversation::group_of(&chat).is_none());
        assert!(Conversation::group_of(&group_chat).is_some());

        assert!(admit(&mallory, welcome(&mallory, &bob, &dht, [0xE2; 32], None).await));
        crate::requests::block_message_request(mallory.ipk.to_vec()).await.unwrap();
        assert_eq!(Contact::status(&mallory.ipk), None);
        assert!(!admit(&mallory, welcome(&mallory, &bob, &dht, [0xE3; 32], None).await));
    }
}
