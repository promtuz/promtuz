//! Identity-signed requests that survive loss or retirement of an MLS epoch, with no chat content.
//! A refresh needs a fresh member-owned KP; a leave still works after the leaver deleted its keys.

use std::collections::BTreeMap;

use anyhow::Result;
use anyhow::anyhow;
use anyhow::bail;
use anyhow::ensure;
use common::proto::client_rel::Wake;
use common::proto::device::DeviceId;
use common::proto::mls_wire::GroupChange;
use common::proto::mls_wire::GroupMemberAction;
use common::proto::mls_wire::GroupMemberRequest;
use common::proto::mls_wire::GroupReturn;
use common::proto::mls_wire::MlsEnvelopeP;
use common::proto::mls_wire::SignedChange;
use common::proto::mls_wire::group_change_signing_input;
use common::proto::mls_wire::group_member_request_signing_input;
use common::proto::pack::Packer;
use common::utils::now_secs;
use ed25519_dalek::Signer;
use serde::Deserialize;
use serde::Serialize;

use crate::sync::app_prefs;
use crate::chats::conversation::Conversation;
use crate::account::identity::Identity;
use store::outbox::OpType;
use mls::MlsGroupHandle;
use mls::PromtuzMlsProvider;
use crate::state::core;

#[derive(Serialize, Deserialize)]
struct Pending {
    request:    GroupMemberRequest,
    recipients: Vec<[u8; 32]>,
    last_sent:  u64,
}

fn key(gid: &[u8; 32], action: &GroupMemberAction) -> String {
    format!(
        "group_{}:{}",
        if *action == GroupMemberAction::Leave { "exit" } else { "refresh" },
        hex::encode(gid)
    )
}

fn load(gid: &[u8; 32], action: &GroupMemberAction) -> Option<Pending> {
    app_prefs::get(&key(gid, action))
        .and_then(|s| hex::decode(s).ok())
        .and_then(|b| postcard::from_bytes(&b).ok())
}

fn left_key(gid: &[u8; 32]) -> String {
    format!("group_left:{}", hex::encode(gid))
}

pub fn left(gid: &[u8; 32]) -> bool {
    way_out(gid).is_some()
}

/// What an invitation's history has to contain to follow our leave: the nonce we signed, or the
/// branch we were already out at. Empty when nothing can follow it.
pub fn way_out(gid: &[u8; 32]) -> Option<Vec<u8>> {
    app_prefs::get(&left_key(gid)).map(|out| hex::decode(out).unwrap_or_default())
        .or_else(|| load(gid, &GroupMemberAction::Leave).map(|p| p.request.nonce.0.to_vec()))
}

/// This device hasn't seen our request carried yet.
pub fn leaving(gid: &[u8; 32]) -> bool {
    app_prefs::get(&left_key(gid)).is_none() && left(gid)
}

/// We are out: keep that fact, drop the request behind it.
pub fn leave_carried(gid: &[u8; 32], way_out: &[u8]) -> Result<()> {
    app_prefs::set(&left_key(gid), &hex::encode(way_out))?;
    app_prefs::remove(&key(gid, &GroupMemberAction::Leave))
}

/// A leave nobody carried in this long is not going to be; the request stops
/// waking former members while the marker keeps standing.
const LEAVE_REQUEST_LIFE_MS: u64 = 30 * 24 * 3_600_000;

/// The minting time a UUIDv7 nonce carries.
fn minted_ms(nonce: &[u8; 16]) -> u64 {
    u64::from_be_bytes([0, 0, nonce[0], nonce[1], nonce[2], nonce[3], nonce[4], nonce[5]])
}

pub fn drop_leave(gid: &[u8; 32]) -> Result<()> {
    app_prefs::remove(&key(gid, &GroupMemberAction::Leave))
}

/// An invitation was accepted.
pub fn refreshed(gid: &[u8; 32]) -> Result<()> {
    app_prefs::remove(&left_key(gid))?;
    app_prefs::remove(&key(gid, &GroupMemberAction::Refresh))
}

pub fn refresh_request(gid: &[u8; 32]) -> Option<GroupMemberRequest> {
    load(gid, &GroupMemberAction::Refresh).map(|p| p.request)
}

pub fn known_anchor(gid: &[u8; 32]) -> Option<[u8; 32]> {
    app_prefs::get(&format!("group_anchor:{}", hex::encode(gid)))
        .and_then(|h| hex::decode(h).ok())
        .and_then(|b| b.try_into().ok())
}

pub fn anchor(gid: &[u8; 32], root: [u8; 32]) -> Result<()> {
    let key = format!("group_anchor:{}", hex::encode(gid));
    if let Some(old) = app_prefs::get(&key) {
        anyhow::ensure!(old == hex::encode(root), "invitation changes the group's identity");
        return Ok(());
    }
    app_prefs::set(&key, &hex::encode(root))
}

fn begin(conversation: [u8; 16], action: GroupMemberAction) -> Result<()> {
    let gid = super::require_group(&conversation)?;
    if left(&gid) && action == GroupMemberAction::Refresh {
        return Ok(());
    }
    let new = if load(&gid, &action).is_none() {
        let (me, signer) = super::local_signer()?;
        let nonce = crate::chats::message::next_dispatch_id();
        let signature =
            signer.sign(&group_member_request_signing_input(&gid, &me, &nonce, &action));
        let pending = Pending {
            request:    GroupMemberRequest {
                who:       me.into(),
                device:    signer.auth,
                nonce:     nonce.into(),
                action:    action.clone(),
                signature: signature.to_bytes().into(),
            },
            recipients: Conversation::recipients(&conversation),
            last_sent:  0,
        };
        Some(hex::encode(postcard::to_allocvec(&pending)?))
    } else {
        None
    };
    // A failed leave must not reach anyone, even after restart. Persist the signed
    // request and the local "left" state together before waking the sender.
    {
        let mut conn = core().db.messages().lock();
        let tx = conn.transaction()?;
        if let Some(value) = new {
            app_prefs::set_tx(&tx, &key(&gid, &action), &value)?;
        }
        if action == GroupMemberAction::Leave {
            super::remember_tx(&tx, &conversation, GroupChange::Leave { successor: None })?;
        }
        tx.commit()?;
    }
    core().spawn(async move {
        if let Err(e) = send(gid, action).await {
            log::debug!("GROUP: member request remains pending: {e}");
        }
    });
    Ok(())
}

/// Nobody can carry a request for the final member. Keep the same durable departure
/// marker so delayed group traffic cannot resurrect this conversation.
pub(super) fn leave_alone(conversation: &[u8; 16], me: &[u8; 32]) -> Result<()> {
    let gid = super::require_group(conversation)?;
    let mut conn = core().db.messages().lock();
    let tx = conn.transaction()?;
    app_prefs::set_tx(&tx, &left_key(&gid), "1")?;
    Conversation::deactivate_member_tx(&tx, conversation, me)?;
    tx.commit()?;
    Ok(())
}

pub fn leave(conversation: [u8; 16]) -> Result<()> {
    begin(conversation, GroupMemberAction::Leave)
}

pub fn refresh(conversation: [u8; 16]) -> Result<()> {
    begin(conversation, GroupMemberAction::Refresh)
}

/// `devices::ask_reseat` asks them after ten minutes.
const SIBLINGS_FIRST_MS: u64 = 15 * 60 * 1000;

async fn send(gid: [u8; 32], action: GroupMemberAction) -> Result<()> {
    // Whoever lets us back in needs our keys.
    for _ in 0..60 {
        if action == GroupMemberAction::Leave || crate::devices::key_packages::kp_publish_ready() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    let Some(mut pending) = load(&gid, &action) else { return Ok(()) };
    let now = now_secs();
    if now.saturating_sub(pending.last_sent) < 60 {
        return Ok(());
    }
    if action == GroupMemberAction::Leave
        && (now * 1000).saturating_sub(minted_ms(&pending.request.nonce.0)) > LEAVE_REQUEST_LIFE_MS
    {
        return Ok(());
    }
    let (me, signer) = super::local_signer()?;
    // Whoever carries a committer's request becomes the committer, so our own devices go first.
    if action == GroupMemberAction::Refresh
        && (now * 1000).saturating_sub(minted_ms(&pending.request.nonce.0)) < SIBLINGS_FIRST_MS
        && crate::devices::own_list().is_some_and(|list| list.devices.len() > 1)
        && Conversation::for_group(&gid).and_then(|c| Conversation::state(&c)).is_some_and(|s| s.committer == me)
        && MlsGroupHandle::load(&PromtuzMlsProvider::shared(), &gid)?.is_none()
    {
        // It comes back here once they had their time.
        core().spawn(super::devices::ask_reseat());
        return Ok(());
    }
    let bytes =
        MlsEnvelopeP::GroupMemberRequest { group: gid.into(), request: pending.request.clone() }
            .ser()?;
    let id = crate::chats::message::next_dispatch_id();
    let mut copies = pending
        .recipients
        .iter()
        .map(|to| {
            Ok((
                *to,
                id,
                OpType::Control,
                crate::messaging::delivery::prepare_dispatch(
                    to,
                    &me,
                    &signer,
                    &id,
                    bytes.clone(),
                    Wake::Message,
                    0,
                )?,
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    crate::messaging::delivery::enqueue_batch(&mut copies)?;
    pending.last_sent = now;
    app_prefs::set(&key(&gid, &action), &hex::encode(postcard::to_allocvec(&pending)?))?;
    super::recovery::dispatch(copies).await;
    Ok(())
}

pub fn resume() {
    for (prefix, action) in
        [("group_exit:", GroupMemberAction::Leave), ("group_refresh:", GroupMemberAction::Refresh)]
    {
        for (name, _) in app_prefs::with_prefix(prefix) {
            let Some(gid) = name
                .strip_prefix(prefix)
                .and_then(|s| hex::decode(s).ok())
                .and_then(|b| <[u8; 32]>::try_from(b).ok())
            else {
                continue;
            };
            let action = action.clone();
            core().spawn(async move {
                let _ = send(gid, action).await;
            });
        }
    }
}

pub fn received(gid: [u8; 32], request: GroupMemberRequest) -> Result<()> {
    mls::branch_proof::verify_member_request(&gid, &request)?;
    let provider = PromtuzMlsProvider::shared();
    let Some(group) = MlsGroupHandle::load(&provider, &gid)? else { return Ok(()) };
    if !group.roster().contains(&request.who.0) {
        return Ok(());
    }
    let conversation =
        Conversation::for_group(&gid).ok_or_else(|| anyhow!("group has no conversation"))?;
    let me = Identity::require_ipk()?;
    if request.who.0 == me {
        return Ok(());
    }
    let state = group.group_meta().ok_or_else(|| anyhow!("not a group chat"))?.effective();
    let unseated = is_unseated(&group, &request);
    let may_carry = state.committer == me
        || (state.committer == request.who.0
            && (state.role(&me) >= super::ROLE_ADMIN
                || state.owners.len() + state.admins.len() == 1));
    if may_carry && unseated {
        app_prefs::set(&return_key(&gid, &request.who.0), &hex::encode(request.nonce.0))?;
        core().spawn(async move {
            if let Err(e) = offer(conversation, gid, &request).await {
                log::warn!("GROUP: couldn't offer a restored member their place: {e}");
            }
        });
    } else if may_carry {
        if completed(&provider, &gid, &request)? {
            return Ok(());
        }
        super::remember(&conversation, GroupChange::MemberRequest(request))?;
        super::resume(conversation);
    } else {
        // The requester may predate the current committer. A known member can
        // relay the original signature; it cannot alter the requested action.
        core().spawn(async move {
            let Ok((me, signer)) = super::local_signer() else { return };
            let Ok(payload) =
                (MlsEnvelopeP::GroupMemberRequest { group: gid.into(), request }).ser()
            else {
                return;
            };
            let id = crate::chats::message::next_dispatch_id();
            crate::messaging::delivery::dispatch_to_member(
                (&state.committer, &me),
                &signer,
                (&id, payload, OpType::Control, Wake::Message, 0),
            )
            .await;
        });
    }
    Ok(())
}

pub fn completed(
    provider: &PromtuzMlsProvider, gid: &[u8; 32], request: &GroupMemberRequest,
) -> Result<bool> {
    let Some(group) = MlsGroupHandle::load(provider, gid)? else { return Ok(false) };
    if app_prefs::get(&return_key(gid, &request.who.0)) == Some(hex::encode(request.nonce.0)) && !is_unseated(&group, request) {
        return Ok(true);
    }
    let history = mls::recovery::history(provider, gid, group.branch_id())?;
    Ok(mls::branch_proof::member_requests(&history)?
        .iter()
        .any(|old| old.who == request.who && old.nonce == request.nonce))
}

/// The last request of theirs that was answered with a [`GroupReturn`].
fn return_key(gid: &[u8; 32], who: &[u8; 32]) -> String {
    format!("group_return:{}:{}", hex::encode(gid), hex::encode(who))
}

fn is_unseated(group: &MlsGroupHandle, request: &GroupMemberRequest) -> bool {
    request.action == GroupMemberAction::Refresh && group.device_index(&request.who.0, request.device.device_id).is_none()
}

/// Whether none of their seated devices is still theirs, by the list just fetched. Otherwise one of
/// those seats the new device, and nobody takes over from them.
fn returns(group: &MlsGroupHandle, request: &GroupMemberRequest) -> bool {
    let who = &request.who.0;
    is_unseated(group, request)
        && group.roster().contains(who)
        && crate::devices::peer_list(who).is_some_and(|list| {
            list.lists(&request.device) && super::devices::present(group, who).iter().all(|d| list.entry(*d).is_none())
        })
}

/// Two taking over at once settle on one branch, and the swap signed on the other is lost.
const TURN_SECS: u64 = 60;

async fn offer(conversation: [u8; 16], gid: [u8; 32], request: &GroupMemberRequest) -> Result<()> {
    // Every member passes the same request on.
    static RECENT: parking_lot::Mutex<BTreeMap<[u8; 16], u64>> = parking_lot::Mutex::new(BTreeMap::new());
    {
        let (mut recent, now) = (RECENT.lock(), now_secs());
        recent.retain(|_, at| now.saturating_sub(*at) < 50);
        if recent.insert(request.nonce.0, now).is_some() {
            return Ok(());
        }
    }
    super::after_drain().await;
    let who = request.who.0;
    crate::devices::refresh_peer_list(who).await?;
    let returns = || {
        let _access = crate::locked::require_access(&conversation)?;
        Ok::<_, anyhow::Error>(returns(&super::load_group(&PromtuzMlsProvider::shared(), &gid)?, request))
    };
    if !returns()? {
        return Ok(());
    }
    let ahead = {
        let _access = crate::locked::require_access(&conversation)?;
        let (me, state) = (Identity::require_ipk()?, super::require_state(&conversation)?);
        let members = Conversation::active_members(&conversation);
        let mut ranked = state.owners.iter().chain(&state.admins).filter(|m| **m != who && members.contains(m));
        // A group whose only admin was restored has nobody the rules let commit this.
        ranked.position(|m| *m == me).ok_or_else(|| anyhow!("only an admin can"))? as u64
    };
    let committer = || super::require_state(&conversation).map(|it| it.committer);
    if committer()? == who {
        tokio::time::sleep(std::time::Duration::from_secs(ahead * TURN_SECS)).await;
        if committer()? == who && returns()? {
            super::commit_change(conversation, super::sign(&conversation, GroupChange::Takeover)?).await?;
        }
    }
    if committer()? != Identity::require_ipk()? || !returns()? {
        return Ok(());
    }
    place(conversation, gid, who).await
}

async fn place(conversation: [u8; 16], gid: [u8; 32], who: [u8; 32]) -> Result<()> {
    let step = {
        let _access = crate::locked::require_access(&conversation)?;
        let group = super::load_group(&PromtuzMlsProvider::shared(), &gid)?;
        GroupReturn::Place { epoch: group.epoch(), branch: group.branch_id().into(), seated: super::devices::present(&group, &who) }
    };
    reply(gid, who, step).await
}

async fn reply(gid: [u8; 32], to: [u8; 32], step: GroupReturn) -> Result<()> {
    let (me, signer) = super::local_signer()?;
    let payload = MlsEnvelopeP::GroupReturn { group: gid.into(), step }.ser()?;
    let id = crate::chats::message::next_dispatch_id();
    crate::messaging::delivery::dispatch_to_member((&to, &me), &signer, (&id, payload, OpType::Control, Wake::Message, 0)).await;
    Ok(())
}

pub fn returning(gid: [u8; 32], from: [u8; 32], step: GroupReturn) {
    core().spawn(async move {
        let done = match step {
            GroupReturn::Place { epoch, branch, seated } => swap(gid, from, epoch, branch.0, seated).await,
            GroupReturn::Swap(signed) => seat(gid, from, signed).await,
        };
        if let Err(e) = done {
            log::warn!("GROUP: a restored member isn't back in {}: {e}", hex::encode(&gid[..4]));
        }
    });
}

/// Signs this device into a group that we asked to be let back into.
async fn swap(gid: [u8; 32], from: [u8; 32], epoch: u64, branch: [u8; 32], seated: Vec<DeviceId>) -> Result<()> {
    let signed = {
        let conversation = Conversation::for_group(&gid).ok_or_else(|| anyhow!("group has no conversation"))?;
        let _access = crate::locked::require_access(&conversation)?;
        if refresh_request(&gid).is_none() || MlsGroupHandle::load(&PromtuzMlsProvider::shared(), &gid)?.is_some() {
            return Ok(());
        }
        let (me, signer) = super::local_signer()?;
        let list = crate::devices::own_list().ok_or_else(|| anyhow!("no device list"))?;
        let remove = seated.into_iter().filter(|d| list.entry(*d).is_none()).collect();
        let change = GroupChange::Devices { add: vec![signer.id()], remove, list };
        let sig = signer.sign(&group_change_signing_input(&gid, epoch, &branch, &me, &change)?);
        SignedChange { by: me.into(), epoch, branch: branch.into(), change, device: signer.auth, sig: sig.to_bytes().into() }
    };
    reply(gid, from, GroupReturn::Swap(signed)).await
}

async fn seat(gid: [u8; 32], from: [u8; 32], signed: SignedChange) -> Result<()> {
    super::after_drain().await;
    let GroupChange::Devices { list, add, .. } = &signed.change else { bail!("not a change of devices") };
    ensure!(signed.by.0 == from && list.ipk.0 == from, "signed by someone else");
    ensure!(list.verify() && list.lists(&signed.device) && add[..] == [signed.device.device_id], "signed by a device that isn't theirs");
    let conversation = Conversation::for_group(&gid).ok_or_else(|| anyhow!("group has no conversation"))?;
    let signed_for = (signed.epoch, signed.branch.0);
    let now_at = || {
        let _access = crate::locked::require_access(&conversation)?;
        let group = super::load_group(&PromtuzMlsProvider::shared(), &gid)?;
        ensure!(super::require_state(&conversation)?.committer == Identity::require_ipk()?, "someone else commits now");
        ensure!(group.roster().contains(&from), "they are out of the group");
        let seated = group.device_index(&from, signed.device.device_id).is_some();
        Ok((!seated).then(|| (group.epoch(), group.branch_id())))
    };
    if app_prefs::get(&return_key(&gid, &from)).is_none() || now_at()?.is_none() {
        return Ok(());
    }
    // Keep it, so the KeyPackage passes the listed filter.
    crate::devices::store_peer_list(list)?;
    ensure!(crate::devices::peer_list(&from).is_none_or(|n| !n.newer_than(list)), "an outdated device list");
    let Err(e) = super::commit_change(conversation, signed.clone()).await else { return Ok(()) };
    if now_at()?.is_some_and(|at| at != signed_for) {
        return place(conversation, gid, from).await;
    }
    Err(e)
}
