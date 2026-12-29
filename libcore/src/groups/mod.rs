//! Group chats: founding one, and every later change to who is in it, who runs it and by what
//! rules. The committer carries other members' signed requests; every member checks each commit.

use anyhow::Result;
use anyhow::anyhow;
use anyhow::bail;
use anyhow::ensure;
use common::proto::mls_wire::AppPayload;
use common::proto::mls_wire::GroupChange;
use common::proto::mls_wire::GroupRequest;
use common::proto::mls_wire::GroupRules;
use common::proto::mls_wire::MlsEnvelopeP;
use common::proto::mls_wire::SignedChange;
use common::proto::mls_wire::SystemEvent;
use common::proto::mls_wire::group_change_signing_input;
use common::types::bytes::Bytes;
use common::utils::now_secs;
use ed25519_dalek::Signer as _;
use log::info;
use log::warn;
use serde::Deserialize;
use serde::Serialize;

use crate::chats::conversation::Conversation;
use crate::chats::conversation::KIND_DIRECT;
use crate::chats::conversation::KIND_GROUP;
use crate::chats::conversation::KIND_SELF;
use crate::chats::conversation::ROLE_ADMIN;
use crate::account::identity::Identity;
use crate::chats::message::Message;
use crate::db::messages::SYSTEM_ADDED;
use crate::db::messages::SYSTEM_LEFT;
use crate::db::messages::SYSTEM_REMOVED;
use crate::db::messages::SYSTEM_ROLE;
use crate::db::messages::SYSTEM_RULES;
use crate::db::outbox::OpType;
use crate::events::Emittable;
use crate::events::messaging::MessageEv;
use crate::messaging::send::SealedMessage;
use crate::messaging::send_control;
use crate::messaging::session::MlsContext;
use crate::mls::Changed;
use crate::mls::EpochCatchupBuffer;
use crate::mls::GroupMeta;
use crate::mls::GroupState;
use crate::mls::KeyPackageStash;
use crate::mls::MlsGroupHandle;
use crate::mls::PromtuzMlsProvider;
use crate::mls::policy;
use crate::net::dht_client::DhtClientError;
use crate::state::core;

pub mod picture;
mod departure;
pub use departure::Departure;
pub use departure::LeavingAs;
pub(crate) mod member_requests;
pub(crate) mod recovery;

#[derive(Default)]
pub(crate) struct Groups {
    /// One commit at a time on this device. Two built from the same epoch would fork the group.
    membership:               tokio::sync::Mutex<()>,
    /// One follow-up of pending requests at a time, so a burst of commits asks the committer once
    /// rather than once per commit.
    follow_up:                tokio::sync::Mutex<()>,
    pub(crate) picture_write: tokio::sync::Mutex<()>,
}

/// How long an admin's request waits on a silent committer before the admin
/// takes its role.
const TAKEOVER_AFTER_SECS: u64 = 24 * 60 * 60;

/// A request nobody carried in this long is dropped. A leave never is.
const REQUEST_TTL_SECS: u64 = 7 * 24 * 60 * 60;

/// Binds `$ctx` to a live [`MlsContext`], or bails without a relay: a membership change has no
/// offline path.
macro_rules! with_mls {
    ($ctx:ident, $body:block) => {{
        let Some(client) = core().session().map(|s| s.dht.clone()) else {
            return Err(refused("You're offline. A group only changes while you're connected."));
        };
        let provider = PromtuzMlsProvider::shared();
        let stash = KeyPackageStash::new(core().db.mls());
        let buffer = EpochCatchupBuffer::new(core().db.mls());
        let $ctx = MlsContext {
            provider: &provider,
            stash:    &stash,
            buffer:   &buffer,
            dht:      client.as_ref(),
        };
        $body
    }};
}

// After the macro, which it uses.
pub(crate) mod devices;
pub(crate) mod migration;

/// We become owner and committer. Every invitation is durably queued before this returns.
pub async fn create_group(title: String, members: Vec<[u8; 32]>) -> Result<[u8; 16]> {
    if members.is_empty() {
        bail!("a group needs at least one other member");
    }
    if members.len() + 1 > crate::mls::MAX_GROUP_MEMBERS {
        return Err(too_many());
    }
    let our_ipk = Identity::require_ipk()?;
    if members.contains(&our_ipk) {
        bail!("you are already in the group you are creating");
    }
    let meta = GroupMeta::founded(title.clone(), our_ipk);
    let (group_id, _) = found_group(&meta, &members, false).await?;
    let conversation = Conversation::create_group(&title, &members)?;
    bind_founded(conversation, group_id).await?;
    core().spawn(devices::seat_siblings(group_id));
    info!("GROUP: created {} with {} members", hex::encode(&conversation[..4]), members.len() + 1);
    Ok(conversation)
}

/// Founds a group with `meta` and every device of `members`, queueing their Welcomes. Returns
/// the group and who was seated; with `skip_unreachable` someone without KeyPackages is left
/// out instead of failing the whole group.
async fn found_group(
    meta: &GroupMeta, members: &[[u8; 32]], skip_unreachable: bool,
) -> Result<([u8; 32], Vec<[u8; 32]>)> {
    let (our_ipk, ipk_signer) = local_signer()?;
    with_mls!(ctx, {
        // Every KeyPackage first: finding a member without one after minting would leave a
        // half-built group behind.
        let mut kps = Vec::with_capacity(members.len());
        let mut seated = Vec::with_capacity(members.len());
        for m in members {
            match crate::messaging::session::fetch_verified_keypackages(&ctx, m).await {
                Ok(fetched) => {
                    kps.extend(fetched.into_iter().map(|(kp, kp_ref)| (*m, kp, kp_ref)));
                    seated.push(*m);
                },
                Err(e) if skip_unreachable => {
                    warn!("GROUP: {} has no keys yet: {e}", hex::encode(&m[..4]));
                },
                Err(e) => return Err(no_keys_error(m, e)),
            }
        }
        ensure!(!kps.is_empty(), "nobody in the group can be reached yet");

        let group_id = crate::messaging::session::mint_group_id(&our_ipk);
        let (leaf_kp, cwk) = crate::messaging::session::build_self_credential(&ipk_signer)
            .map_err(|e| anyhow!("build credential: {e}"))?;
        leaf_kp.store(ctx.provider.storage()).map_err(|e| anyhow!("store leaf kp: {e:?}"))?;

        // The meta tells joiners this is a group, not a pair, and who runs it. It rides in the MLS
        // group context, so no relay can strip it from the Welcome.
        MlsGroupHandle::create(ctx.provider, &leaf_kp, cwk, &group_id, Some(meta))
            .map_err(|e| anyhow!("create group: {e}"))?;
        let root = load_group(ctx.provider, &group_id)?;
        crate::mls::recovery::ensure_root(ctx.provider, &root, &ipk_signer)?;
        let root_history =
            crate::mls::recovery::history(ctx.provider, &group_id, root.branch_id())?;
        member_requests::anchor(&group_id, root_history[0].branch.0)?;
        // The held transaction ends before the network is awaited.
        let mut operation = crate::mls::recovery::Transaction::open(ctx.provider, group_id, None)?
            .ok_or_else(|| anyhow!("group state missing"))?;
        let (commit, welcome) = operation.group.add_members(
            &operation.provider,
            &leaf_kp,
            &kps.iter().map(|(_, kp, _)| kp.clone()).collect::<Vec<_>>(),
        )?;
        let sealed = SealedMessage::from_mls_out(&commit, group_id, operation.group.epoch())?;
        operation.group.merge_pending_commit(&operation.provider)?;
        let mut candidate = crate::mls::recovery::Candidate {
            rank:    policy::ROLE_OWNER,
            message: sealed.mls_bytes,
            change:  None,
            proof:   None,
        };
        let proof = crate::mls::branch_proof::sign(
            &operation.group,
            Some(operation.parent),
            candidate.rank,
            &candidate.message,
            &ipk_signer,
        )?;
        candidate.proof = Some(proof.clone());
        let history =
            crate::mls::recovery::next_history(ctx.provider, &group_id, operation.parent, &proof)?;
        let encrypted_history = crate::mls::branch_proof::seal(
            &operation.provider,
            &operation.group,
            crate::mls::branch_proof::INVITATION_LABEL,
            &postcard::to_allocvec(&history)?,
        )?;
        let jobs = kps
            .iter()
            .map(|(member, _, kp_ref)| {
                welcome_job(&welcome, group_id, our_ipk, *member, *kp_ref, &ipk_signer, &encrypted_history)
            })
            .collect::<Result<Vec<_>>>()?;
        operation.publish(Some(candidate), &jobs, None, None)?;
        Ok((group_id, seated))
    })
}

/// Points `conversation` at a group `found_group` made and sends its Welcomes.
async fn bind_founded(conversation: [u8; 16], group_id: [u8; 32]) -> Result<()> {
    let provider = PromtuzMlsProvider::shared();
    let group = load_group(&provider, &group_id)?;
    Conversation::bind_group(&conversation, &group_id)?;
    Conversation::sync_group(&conversation, &group.roster(), group.group_meta().as_ref())?;
    recovery::dispatch(recovery::flush_jobs(&provider, group_id)?).await;
    Ok(())
}

/// No pre-join history: forward secrecy means its keys no longer exist. Returns whether it is
/// done or was asked of the committer.
pub async fn add_members(conversation: [u8; 16], who: Vec<[u8; 32]>) -> Result<bool> {
    {
        let _access = crate::locked::require_access(&conversation)?;
        require_signed_rules(&conversation)?;
        // Marks the adds we asked for, so we deliver only the Welcomes we wanted
        // delivered.
        for w in &who {
            crate::db::app_prefs::set(&asked_key(&conversation, w), "1")?;
        }
    }
    ask(conversation, GroupChange::Add { who: who.into_iter().map(Into::into).collect() }).await
}

/// The removing commit refreshes the group's keys, so their device cannot read what follows.
pub async fn remove_member(conversation: [u8; 16], who: [u8; 32]) -> Result<bool> {
    {
        let _access = crate::locked::require_access(&conversation)?;
        require_signed_rules(&conversation)?;
    }
    ask(conversation, GroupChange::Remove { who: who.into() }).await
}

/// `role` is 0 member, 1 admin or 2 owner.
pub async fn set_role(conversation: [u8; 16], who: [u8; 32], role: u8) -> Result<bool> {
    {
        let _access = crate::locked::require_access(&conversation)?;
        require_signed_rules(&conversation)?;
    }
    ask(conversation, GroupChange::Role { who: who.into(), role }).await
}

pub async fn set_rules(conversation: [u8; 16], rules: GroupRules) -> Result<bool> {
    {
        let _access = crate::locked::require_access(&conversation)?;
        require_signed_rules(&conversation)?;
    }
    ask(conversation, GroupChange::Rules(rules)).await
}

/// The conversation and its history stay. The signed departure survives epoch changes and local
/// deletion, and the chat shows us gone at once while delivery finishes.
pub async fn leave(conversation: [u8; 16]) -> Result<()> {
    let _access = crate::locked::require_access(&conversation)?;
    leave_now(conversation)
}

fn leave_now(conversation: [u8; 16]) -> Result<()> {
    require_signed_rules(&conversation)?;
    let me = Identity::require_ipk()?;
    let members = Conversation::active_members(&conversation);
    ensure!(members.contains(&me), refused("You're no longer in this group."));
    if members == [me] {
        // Nobody left to tell.
        member_requests::leave_alone(&conversation, &me)?;
        forget_group(&conversation);
        return Ok(());
    }
    member_requests::leave(conversation)
}

/// Carries `change` when we commit for the group; otherwise asks the committer, again at every
/// new epoch until it is carried. Returns whether it is done.
async fn ask(conversation: [u8; 16], change: GroupChange) -> Result<bool> {
    ask_reviewed(conversation, change, None).await
}

async fn ask_reviewed(
    conversation: [u8; 16], change: GroupChange, review: Option<Departure>,
) -> Result<bool> {
    let (committer, signed) = {
        let _access = crate::locked::require_access(&conversation)?;
        let _operation = review.as_ref().map(Departure::check).transpose()?;
        let me = Identity::require_ipk()?;
        let state = require_state(&conversation)?;
        let members = Conversation::active_members(&conversation);
        permitted(&state, &members, &me, &change).map_err(|e| anyhow!("{e}"))?;
        if overfills(&members, &change) {
            return Err(too_many());
        }
        let signed = if state.committer == me { Some(sign(&conversation, change.clone())?) } else { None };
        remember(&conversation, change.clone())?;
        (state.committer, signed)
    };
    if let Some(signed) = signed {
        let done = commit_change(conversation, signed).await;
        if done.is_err() {
            // We say that it failed, so it must not happen later.
            let _access = crate::locked::require_access(&conversation)?;
            let mut list = pending(&conversation);
            list.retain(|p| p.change != change);
            keep_pending(&conversation, &list)?;
        }
        return done.map(|()| true);
    }
    send_change(conversation, change, committer).await?;
    Ok(false)
}

fn overfills(members: &[[u8; 32]], change: &GroupChange) -> bool {
    matches!(change, GroupChange::Add { who } if members.len() + who.len() > crate::mls::MAX_GROUP_MEMBERS)
}

/// Whether the committer would carry `change` for `me`. Removing the committer is allowed: it
/// hands its role over first.
fn permitted(
    state: &GroupState, members: &[[u8; 32]], me: &[u8; 32], change: &GroupChange,
) -> std::result::Result<(), &'static str> {
    let mut state = state.clone();
    if matches!(change, GroupChange::Remove { who } if who.0 == state.committer) {
        state.committer = *me;
    }
    let probe = SignedChange {
        by:     (*me).into(),
        epoch:  0,
        branch: [0; 32].into(),
        change: change.clone(),
        device: common::proto::device::DeviceAuth::from_bytes(&[0; 164]).expect("fixed length"),
        sig:    Bytes([0; 64]),
    };
    // Another member carries the committer's own request, as its author.
    let author = match change {
        GroupChange::MemberRequest(r) if r.who.0 == state.committer => *me,
        _ => state.committer,
    };
    policy::apply(&state, members, &author, &probe).map(|_| ())
}

pub(crate) fn requested(conversation: [u8; 16], from: [u8; 32], request: GroupRequest) {
    // Requests reach every device of the committer; two acting at once settle on one branch.
    core().spawn(async move {
        after_drain().await;
        let done = match request {
            GroupRequest::Change(signed) => carry_request(conversation, from, signed).await,
            GroupRequest::Sync => {
                catch_up(conversation, from).await;
                Ok(())
            },
            GroupRequest::Ready => Ok(()),
            GroupRequest::RecoveryReady => Ok(()),
            GroupRequest::Add { .. } | GroupRequest::Remove { .. } => Ok(()),
        };
        if let Err(e) = done {
            warn!("GROUP: could not carry a request from {}: {e}", hex::encode(&from[..4]));
        }
    });
}

async fn carry_request(conversation: [u8; 16], from: [u8; 32], signed: SignedChange) -> Result<()> {
    if signed.by.0 != from {
        bail!("the change was signed by someone else");
    }
    if Conversation::get(&conversation).is_some_and(|c| c.kind == KIND_DIRECT) {
        return devices::carry_in_pair(conversation, signed).await;
    }
    let me = Identity::require_ipk()?;
    let state = require_state(&conversation)?;
    if state.committer != me {
        // They ask again once they see who commits now.
        return Ok(());
    }
    // A committer can't commit its own removal. Hand the role to whoever may
    // remove us, and they carry it.
    if matches!(&signed.change, GroupChange::Remove { who } if who.0 == me) {
        let provider = crate::mls::PromtuzMlsProvider::shared();
        load_group(&provider, &require_group(&conversation)?)?
            .verify_change(&signed)
            .map_err(|e| anyhow!("{e}"))?;
        let as_them = GroupState { committer: from, ..state.clone() };
        policy::apply(&as_them, &Conversation::active_members(&conversation), &from, &signed)
            .map_err(|e| anyhow!("{e}"))?;
        return commit_change(
            conversation,
            sign(&conversation, GroupChange::Handover { to: from.into() })?,
        )
        .await;
    }
    commit_change(conversation, signed).await
}

/// Commit `signed` as the group's committer, or as the admin taking its place.
async fn commit_change(conversation: [u8; 16], signed: SignedChange) -> Result<()> {
    let _one = core().groups.membership.lock().await;
    let (our_ipk, ipk_signer, group_id) = {
        let _access = crate::locked::require_access(&conversation)?;
        let (our_ipk, ipk_signer) = local_signer()?;
        (our_ipk, ipk_signer, require_group(&conversation)?)
    };
    with_mls!(ctx, {
        let (adding, wanted, refreshing) = {
            let _access = crate::locked::require_access(&conversation)?;
            if let GroupChange::MemberRequest(request) = &signed.change
                && member_requests::completed(ctx.provider, &group_id, request)?
            {
                return Ok(());
            }
            // Validate before fetching, then validate again against the snapshot
            // after the network await. An incoming commit may have advanced us.
            load_group(ctx.provider, &group_id)?
                .state_after_change(&our_ipk, &signed)
                .map_err(|e| anyhow!("{e}"))?;
            let adding = match &signed.change {
                GroupChange::Add { who } => who.clone(),
                GroupChange::MemberRequest(request)
                    if request.action == common::proto::mls_wire::GroupMemberAction::Refresh =>
                {
                    vec![request.who]
                },
                GroupChange::Devices { list, add, .. } if !add.is_empty() => vec![list.ipk],
                _ => Vec::new(),
            };
            // A refresh replaces only the asking device's leaf; an add seats every device.
            // A refresh replaces only the asking device's leaf and a device change seats only the
            // devices it names; an add seats every device.
            let refreshing = matches!(&signed.change, GroupChange::MemberRequest(r)
                if r.action == common::proto::mls_wire::GroupMemberAction::Refresh);
            let wanted = match &signed.change {
                GroupChange::MemberRequest(request) if refreshing => Some(vec![request.device.device_id]),
                GroupChange::Devices { add, .. } => Some(add.clone()),
                _ => None,
            };
            (adding, wanted, refreshing)
        };
        let mut joiners = Vec::new();
        for w in adding {
            let fetched = crate::messaging::session::fetch_verified_keypackages(&ctx, &w.0)
                .await
                .map_err(|e| no_keys_error(&w.0, e))?;
            let _access = crate::locked::require_access(&conversation)?;
            joiners.extend(devices::seat(w.0, fetched, wanted.as_deref())?);
        }
        let copies = {
            let _access = crate::locked::require_access(&conversation)?;
            let _operation = crate::mls::recovery::operation_lock(&group_id).lock();
            let root = load_group(ctx.provider, &group_id)?;
            crate::mls::recovery::ensure_root(ctx.provider, &root, &ipk_signer)?;
            let root_history =
                crate::mls::recovery::history(ctx.provider, &group_id, root.branch_id())?;
            member_requests::anchor(&group_id, root_history[0].branch.0)?;
            let mut operation =
                crate::mls::recovery::Transaction::open(ctx.provider, group_id, None)?
                    .ok_or_else(|| anyhow!("group state missing"))?;
            let group = &mut operation.group;
            let provider = &operation.provider;
            let meta = group.group_meta().ok_or_else(|| anyhow!("not a group chat"))?;
            let before = meta.effective();
            let state = group.state_after_change(&our_ipk, &signed).map_err(|e| anyhow!("{e}"))?;
            let roster = group.roster();
            let new_people: std::collections::HashSet<_> =
                joiners.iter().map(|(w, _, _)| *w).filter(|w| !roster.contains(w)).collect();
            if group.roster().len() + new_people.len() > crate::mls::MAX_GROUP_MEMBERS
            {
                return Err(too_many());
            }
            // Removing a person takes every one of their devices' leaves.
            let removes: Vec<_> = match &signed.change {
                GroupChange::Remove { who } => group.member_indices_by_ipk(&who.0),
                GroupChange::Leave { .. } => group.member_indices_by_ipk(&signed.by.0),
                GroupChange::MemberRequest(request) if refreshing => {
                    group.device_index(&request.who.0, request.device.device_id).into_iter().collect()
                },
                GroupChange::MemberRequest(request) => group.member_indices_by_ipk(&request.who.0),
                GroupChange::Devices { list, remove, .. } => devices::leaves(group, &list.ipk.0, remove),
                _ => vec![],
            };
            let names_someone = matches!(
                signed.change,
                GroupChange::Remove { .. } | GroupChange::Leave { .. } | GroupChange::MemberRequest(_)
            );
            ensure!(!names_someone || !removes.is_empty(), "that member is not in this group");
            let recipients = devices::with_siblings(
                group.roster().into_iter().filter(|r| *r != our_ipk).collect(),
                our_ipk,
            );
            let title = Conversation::get(&conversation).map(|c| c.title).unwrap_or(meta.title);
            let next = GroupMeta { title, state: Some(state), ..meta };
            let leaf = leaf_for(provider, group, &our_ipk)?;
            let (commit, welcome) = group.commit_meta(
                provider,
                &leaf,
                &next,
                joiners.iter().map(|(_, kp, _)| kp.clone()).collect(),
                removes,
            )?;
            let mut sealed = SealedMessage::from_mls_out(&commit, group_id, group.epoch())?;
            sealed.branch = Some(operation.parent);
            let mut candidate = crate::mls::recovery::Candidate {
                rank:    before.rank(&our_ipk, Some(&signed.change)),
                message: sealed.mls_bytes.clone(),
                change:  Some(signed.clone()),
                proof:   None,
            };
            group.merge_pending_commit(provider)?;
            let proof = crate::mls::branch_proof::sign(
                group,
                Some(operation.parent),
                candidate.rank,
                &candidate.message,
                &ipk_signer,
            )?;
            let bootstrap: Option<common::proto::mls_wire::GroupBranch> = None;
            sealed.proof = Some(crate::mls::branch_proof::seal(
                ctx.provider,
                &root,
                crate::mls::branch_proof::COMMIT_LABEL,
                &postcard::to_allocvec(&(bootstrap, &proof))?,
            )?);
            candidate.proof = Some(proof.clone());
            let history = crate::mls::recovery::next_history(
                ctx.provider,
                &group_id,
                operation.parent,
                &proof,
            )?;
            crate::mls::branch_proof::verify_history(&group_id, &history, group)?;
            let encrypted_history = crate::mls::branch_proof::seal(
                provider,
                group,
                crate::mls::branch_proof::INVITATION_LABEL,
                &postcard::to_allocvec(&history)?,
            )?;
            let mut jobs = recovery::addressed(
                &sealed,
                crate::chats::message::next_dispatch_id(),
                &recipients,
                &ipk_signer,
                OpType::Control,
                common::proto::client_rel::Wake::Message,
                0,
            )?;
            if let Some(welcome) = welcome {
                if signed.by.0 == our_ipk {
                    for (who, _, kp_ref) in &joiners {
                        jobs.push(welcome_job(
                            &welcome,
                            group_id,
                            our_ipk,
                            *who,
                            *kp_ref,
                            &ipk_signer,
                            &encrypted_history,
                        )?);
                    }
                } else {
                    use common::proto::pack::Packer;
                    use openmls::prelude::tls_codec::Serialize as _;
                    let blob = crate::mls::encode_welcome(&welcome)?;
                    for (who, _, kp_ref) in &joiners {
                        let id = crate::chats::message::next_dispatch_id();
                        let payload = AppPayload::GroupInvitation {
                            who:     (*who).into(),
                            kp_ref:  (*kp_ref).into(),
                            welcome: blob.clone(),
                            history: encrypted_history.clone(),
                        }
                        .ser()?;
                        let wrapped = common::proto::mls_wire::GroupMessage {
                            id:      id.into(),
                            payload: payload.into(),
                        };
                        let message = group.create_application_message(
                            provider,
                            &leaf,
                            &postcard::to_allocvec(&wrapped)?,
                        )?;
                        let sealed = SealedMessage {
                            group_id,
                            epoch: group.epoch(),
                            branch: Some(group.branch_id()),
                            mls_bytes: message.tls_serialize_detached()?,
                            proof: None,
                        };
                        jobs.extend(recovery::addressed(
                            &sealed,
                            id,
                            &[signed.by.0],
                            &ipk_signer,
                            OpType::Control,
                            common::proto::client_rel::Wake::Message,
                            0,
                        )?);
                    }
                }
            }
            // Commit, every Welcome, and every forwarded Welcome become durable
            // together. A failed recipient cannot roll back a commit seen by others.
            operation.publish(Some(candidate), &jobs, None, None)?;
            let group = load_group(ctx.provider, &group_id)?;
            Conversation::sync_group(&conversation, &group.roster(), group.group_meta().as_ref())?;
            changed(
                conversation,
                &Changed { signed: signed.clone(), before },
                now_secs(),
            )?;
            recovery::flush_jobs(ctx.provider, group_id)?
        };
        recovery::dispatch(copies).await;
        if let Ok(_access) = crate::locked::require_access(&conversation) {
            resume(conversation);
        }
        info!("GROUP: committed {:?} in {}", std::mem::discriminant(&signed.change), hex::encode(&conversation[..4]));
        Ok(())
    })
}

fn welcome_job(
    welcome: &openmls::prelude::MlsMessageOut, group_id: [u8; 32], from: [u8; 32], who: [u8; 32],
    kp_ref: [u8; 32], signer: &crate::devices::ThisDevice, history: &[u8],
) -> Result<crate::mls::recovery::DispatchJob> {
    use common::proto::pack::Packer;
    let env =
        crate::mls::make_welcome_envelope(welcome.clone(), group_id, from, who, kp_ref, signer)?;
    let payload = recovery::welcome_envelope(env, history, signer)?.ser()?;
    let id = crate::chats::message::next_dispatch_id();
    Ok(crate::mls::recovery::DispatchJob {
        recipient: who,
        id,
        logical_id: id,
        kind: OpType::Welcome as i64,
        frame: crate::messaging::delivery::prepare_dispatch(
            &who,
            &from,
            signer,
            &id,
            payload,
            common::proto::client_rel::Wake::Message,
            0,
        )?,
    })
}

/// Narrate a change a commit made, the same way on every member's device, and
/// introduce ourselves to anyone it added.
pub(crate) fn changed(conversation: [u8; 16], changed: &Changed, ts: u64) -> Result<()> {
    use sha2::Digest;
    use sha2::Sha256;
    let Some(me) = Identity::local_ipk() else { return Ok(()) };
    if let GroupChange::Lease { .. } = &changed.signed.change {
        return Ok(());
    }
    let by = match &changed.signed.change {
        GroupChange::MemberRequest(request) => request.who.0,
        _ => changed.signed.by.0,
    };
    let mut rows = Vec::new();
    match &changed.signed.change {
        GroupChange::Add { who } => {
            for w in who {
                rows.push((SYSTEM_ADDED, hex::encode(w.0)));
            }
        },
        GroupChange::Remove { who } => rows.push((SYSTEM_REMOVED, hex::encode(who.0))),
        GroupChange::Leave { .. } => rows.push((SYSTEM_LEFT, hex::encode(by))),
        GroupChange::Role { who, role } => {
            rows.push((SYSTEM_ROLE, format!("{}:{role}", hex::encode(who.0))))
        },
        GroupChange::Rules(rules) => {
            let was = changed.before.rules;
            for (name, now, then) in [
                ("add", rules.members_add, was.members_add),
                ("edit", rules.members_edit, was.members_edit),
                ("send", rules.members_send, was.members_send),
                ("appoint", rules.admins_appoint, was.admins_appoint),
            ] {
                if now != then {
                    rows.push((SYSTEM_RULES, format!("{name}:{}", u8::from(now))));
                }
            }
        },
        GroupChange::MemberRequest(request) => {
            if request.action == common::proto::mls_wire::GroupMemberAction::Leave {
                rows.push((SYSTEM_LEFT, hex::encode(request.who.0)));
            }
        },
        // A removed device's keys still open recent epochs, so its messages are refused by this list.
        GroupChange::Devices { list, .. } => {
            crate::devices::store_peer_list(list)?;
        },
        GroupChange::Handover { .. }
        | GroupChange::Takeover
        | GroupChange::Upgrade
        | GroupChange::Lease { .. } => {},
    }
    let id: [u8; 32] = Sha256::digest(postcard::to_allocvec(&changed.signed)?).into();
    if let Some(saved) =
        crate::chats::message::Message::record_group_change(conversation, id, by, &rows, ts)?
    {
        for row in saved {
            crate::events::messaging::MessageEv::Received {
                id: row.inner.id,
                conversation,
                sender: by,
                content: row.inner.content,
                timestamp: ts,
            }
            .emit();
        }
        if let GroupChange::Add { who } = &changed.signed.change {
            for who in who.iter().filter(|w| w.0 != me) {
                crate::messaging::welcome::send_group_picture_to(conversation, who.0);
            }
        }
    }
    Ok(())
}

/// Stores a membership or title line locally, then sends it to every member. Best-effort: the
/// Commit is what moves the roster, the line only narrates it.
pub(crate) async fn announce(conversation: [u8; 16], event: SystemEvent) {
    let Some(our_ipk) = Identity::local_ipk() else { return };
    let (code, actor, target) = system_row(&event, our_ipk);
    narrate(conversation, code, actor, &target, now_secs());
    if let Err(e) = send_control(conversation, AppPayload::System(event)).await {
        warn!("GROUP: system event not delivered: {e}");
    }
}

pub(crate) fn narrate(conversation: [u8; 16], code: u8, actor: [u8; 32], target: &str, ts: u64) {
    let did = crate::chats::message::next_dispatch_id();
    let ours = Identity::get().is_some_and(|i| i.ipk() == actor);
    match Message::save_system(conversation, actor, &did, code, target, ts, ours) {
        Ok(Some(row)) => MessageEv::Received {
            id: row.inner.id,
            conversation,
            sender: actor,
            content: target.to_string(),
            timestamp: ts,
        }
        .emit(),
        Ok(None) => {},
        Err(e) => warn!("GROUP: could not record a system row: {e}"),
    }
}

/// How a system event is stored: its code, who did it, and its target, which
/// is a member's hex for the membership events and the new name for a rename.
pub(crate) fn system_row(event: &SystemEvent, author: [u8; 32]) -> (u8, [u8; 32], String) {
    use crate::db::messages::SYSTEM_ADDED;
    use crate::db::messages::SYSTEM_LEFT;
    use crate::db::messages::SYSTEM_REMOVED;
    use crate::db::messages::SYSTEM_TITLED;
    match event {
        SystemEvent::Added { who } => (SYSTEM_ADDED, author, hex::encode(who.0)),
        SystemEvent::Left { who } => (SYSTEM_LEFT, author, hex::encode(who.0)),
        SystemEvent::Removed { who } => (SYSTEM_REMOVED, author, hex::encode(who.0)),
        SystemEvent::Titled { title } => (SYSTEM_TITLED, author, title.clone()),
        SystemEvent::AddedBy { who, by } => (SYSTEM_ADDED, by.0, hex::encode(who.0)),
        SystemEvent::RemovedBy { who, by } => (SYSTEM_REMOVED, by.0, hex::encode(who.0)),
    }
}

/// A change we asked the committer for, kept until it's carried.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Pending {
    change: GroupChange,
    since:  u64,
}

fn pending_key(conversation: &[u8; 16]) -> String {
    format!("group_pending:{}", hex::encode(conversation))
}

fn pending(conversation: &[u8; 16]) -> Vec<Pending> {
    if !crate::state::has_core() {
        return Vec::new();
    }
    pending_tx(&core().db.messages().lock(), conversation).unwrap_or_default()
}

fn pending_tx(conn: &rusqlite::Connection, conversation: &[u8; 16]) -> Result<Vec<Pending>> {
    let Some(value) = crate::db::app_prefs::get_tx(conn, &pending_key(conversation)) else {
        return Ok(Vec::new());
    };
    let text = if crate::locked::is_private_tx(conn, conversation)? {
        crate::locked::open_content(conversation, &value)?
    } else {
        value
    };
    Ok(postcard::from_bytes(&hex::decode(text)?)?)
}

fn keep_pending(conversation: &[u8; 16], list: &[Pending]) -> Result<()> {
    keep_pending_tx(&core().db.messages().lock(), conversation, list)
}

fn keep_pending_tx(
    conn: &rusqlite::Connection, conversation: &[u8; 16], list: &[Pending],
) -> Result<()> {
    if list.is_empty() {
        return crate::db::app_prefs::remove_tx(conn, &pending_key(conversation));
    }
    let value = hex::encode(postcard::to_allocvec(list)?);
    let protected = crate::locked::seal_tx(conn, conversation, &value)?;
    crate::db::app_prefs::set_tx(conn, &pending_key(conversation), &protected)
}

fn remember(conversation: &[u8; 16], change: GroupChange) -> Result<()> {
    remember_tx(&core().db.messages().lock(), conversation, change)
}

fn remember_tx(
    conn: &rusqlite::Connection, conversation: &[u8; 16], change: GroupChange,
) -> Result<()> {
    let mut list = pending_tx(conn, conversation)?;
    let before = list.len();
    // Carried again after its successor, an old one would undo it.
    list.retain(|p| p.change == change || !overrules(&change, &p.change));
    if !list.iter().any(|p| p.change == change) {
        list.push(Pending { change, since: now_secs() });
    } else if list.len() == before {
        return Ok(());
    }
    keep_pending_tx(conn, conversation, &list)
}

fn overrules(new: &GroupChange, old: &GroupChange) -> bool {
    match (new, old) {
        (GroupChange::Rules(_), GroupChange::Rules(_)) => true,
        (GroupChange::Role { who, .. }, GroupChange::Role { who: old, .. }) => who == old,
        (GroupChange::Add { who }, GroupChange::Remove { who: old }) => who.contains(old),
        _ => false,
    }
}

/// Some of an add may have come in another way.
fn drop_joined(list: &mut [Pending], members: &[[u8; 32]]) {
    for p in list {
        if let GroupChange::Add { who } = &mut p.change {
            who.retain(|w| !members.contains(&w.0));
        }
    }
}

/// What we asked for and nobody carried yet.
pub(crate) fn waiting(conversation: &[u8; 16]) -> Vec<GroupChange> {
    let Some((me, state)) = Identity::local_ipk().zip(Conversation::state(conversation)) else { return vec![] };
    let (members, now) = (Conversation::active_members(conversation), now_secs());
    let mut list = pending(conversation);
    drop_joined(&mut list, &members);
    list.into_iter().filter(|p| wanted(&state, &members, &me, p, now)).map(|p| p.change).collect()
}

pub(crate) fn forget_requests(conversation: &[u8; 16]) {
    let _ = keep_pending(conversation, &[]);
}

/// We asked to leave and the committer hasn't carried it yet. The chat already
/// shows us gone.
pub(crate) fn is_leaving(conversation: &[u8; 16]) -> bool {
    pending(conversation).iter().any(|p| matches!(p.change, GroupChange::Leave { .. }))
}

pub(crate) fn delete_pending(conversation: &[u8; 16]) -> bool {
    crate::db::app_prefs::get(&format!("group_delete:{}", hex::encode(conversation))).is_some()
}

/// Hide the chat and remove its history, retaining the state needed to finish
/// a leave after another commit makes our original request stale.
pub(crate) fn delete_after_leave(conversation: &[u8; 16]) -> Result<()> {
    let gid = Conversation::group_of(conversation);
    let _operation = gid.as_ref().map(|g| crate::mls::recovery::operation_lock(g).lock());
    let clear = recovery::clear_marker(conversation)?;
    let mut conn = core().db.messages().lock();
    let tx = conn.transaction()?;
    recovery::mark_clear_tx(&tx, clear)?;
    tx.execute(
        "INSERT OR REPLACE INTO app_prefs(key,value) VALUES(?1,'1')",
        [format!("group_delete:{}", hex::encode(conversation))],
    )?;
    let orphaned = Conversation::clear_history_tx(&tx, conversation)?;
    tx.commit()?;
    crate::chats::media::unlink_orphaned(core(), &conn, &orphaned);
    drop(conn);
    recovery::finish_clears()
}

pub(crate) fn may_post(conversation: &[u8; 16], who: &[u8; 32]) -> bool {
    !is_leaving(conversation) && Conversation::state(conversation).is_none_or(|s| s.may_send(who))
}

/// The group moved on: follow up on our requests.
pub(crate) fn resume(conversation: [u8; 16]) {
    core().spawn(async move {
        if let Err(e) = follow_up(conversation).await {
            warn!("GROUP: could not follow up in {}: {e}", hex::encode(&conversation[..4]));
        }
    });
}

/// Runs once the queue has drained. Follows up in every group and, as an admin, takes over one
/// whose committer has left a request of ours waiting a day.
static DRAINED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static DRAIN: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// The relay is handing over what queued while we were away.
pub(crate) fn draining() {
    DRAINED.store(false, std::sync::atomic::Ordering::SeqCst);
}

/// Acting on a request before the commits queued behind it would commit on an old head, and that
/// branch can win the election and undo everything since.
/// ponytail: the first relay's drain opens this; per-relay tracking if another relay's backlog matters.
pub(crate) async fn after_drain() {
    loop {
        let drained = DRAIN.notified();
        if DRAINED.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        drained.await;
    }
}

pub(crate) fn on_reconnect() {
    DRAINED.store(true, std::sync::atomic::Ordering::SeqCst);
    DRAIN.notify_waiters();
    member_requests::resume();
    core().spawn(async move {
        let Ok(me) = Identity::require_ipk() else { return };
        migration::retire_own_group();
        core().spawn(devices::reconcile());
        core().spawn(devices::ask_reseat());
        core().spawn(crate::sync::announce());
        core().spawn(crate::devices::channel::tick());
        if let Err(e) = recovery::finish_clears() {
            warn!("GROUP: replay cleanup remains pending: {e}");
        }
        let provider = PromtuzMlsProvider::shared();
        // Publication may have completed just before the messages database
        // acquired its conversation mapping. Home it before draining jobs.
        if let Ok(gids) = crate::mls::recovery::recoverable_groups(&provider) {
            for gid in gids {
                if !member_requests::left(&gid)
                    && Conversation::for_group(&gid).is_none()
                    && let Ok(Some(group)) = MlsGroupHandle::load(&provider, &gid)
                    && let Err(e) = crate::messaging::welcome::home_for_group(&group, &me)
                {
                    warn!("GROUP: could not restore chat: {e}");
                }
            }
        }
        let now = now_secs();
        let groups = Conversation::list()
            .into_iter()
            .filter(|c| (c.kind == KIND_GROUP || journaled_pair(&c.id))
                && c.mls_group_id.is_some()
                && crate::locked::require_access(&c.id).is_ok())
            .map(|c| c.id);
        for conversation in groups {
            let state = Conversation::state(&conversation);
            let members = Conversation::active_members(&conversation);
            let stale = state.as_ref().is_some_and(|state| {
                pending(&conversation).iter().any(|p| {
                    now.saturating_sub(p.since) >= TAKEOVER_AFTER_SECS
                        && wanted(state, &members, &me, p, now)
                })
            });
            if stale
                && Conversation::has_signed_rules(&conversation)
                && let Some(state) = Conversation::state(&conversation)
                && state.committer != me
                && state.role(&me) >= ROLE_ADMIN
            {
                info!(
                    "GROUP: taking over {} from a committer that went quiet",
                    hex::encode(&conversation[..4])
                );
                let taken = match sign(&conversation, GroupChange::Takeover) {
                    Ok(signed) => commit_change(conversation, signed).await,
                    Err(e) => Err(e),
                };
                if let Err(e) = taken {
                    warn!("GROUP: could not take over: {e}");
                }
            }
            if let Err(e) = migration::refound(conversation).await {
                warn!("GROUP: could not re-found {}: {e}", hex::encode(&conversation[..4]));
            }
            if let Err(e) = follow_up(conversation).await {
                warn!("GROUP: could not follow up in {}: {e}", hex::encode(&conversation[..4]));
            }
        }
        migration::repair_pairs().await;
    });
}

/// Drops requests that are done or no longer allowed and asks again for the rest, signed for the
/// current epoch; carried directly once this device commits.
async fn follow_up(conversation: [u8; 16]) -> Result<()> {
    after_drain().await;
    let _one = core().groups.follow_up.lock().await;
    {
        let Ok(_access) = crate::locked::require_access(&conversation) else { return Ok(()) };
        // Backups preserve the public group anchor and roster, not epoch secrets.
        // Request fresh keys without waiting for someone to send into the lost epoch.
        if let Some(gid) = Conversation::group_of(&conversation)
            && Conversation::direct_peer(&conversation).is_none()
            && member_requests::known_anchor(&gid).is_some()
            && MlsGroupHandle::load(&PromtuzMlsProvider::shared(), &gid)?.is_none()
        {
            if !member_requests::left(&gid) { member_requests::refresh(conversation)?; }
            return Ok(());
        }
    }
    let reconcile_now = {
        let Ok(_access) = crate::locked::require_access(&conversation) else { return Ok(()) };
        Conversation::has_signed_rules(&conversation) || journaled_pair(&conversation)
    };
    if reconcile_now {
        recovery::reconcile(conversation).await?;
    }
    let (me, list) = {
        let Ok(_access) = crate::locked::require_access(&conversation) else { return Ok(()) };
        if !Conversation::has_signed_rules(&conversation) {
            return Ok(());
        }
        let mut list = pending(&conversation);
        if list.is_empty() {
            return Ok(());
        }
        let me = Identity::require_ipk()?;
        let state = require_state(&conversation)?;
        let members = Conversation::active_members(&conversation);
        let leaving = list.iter().any(|p| matches!(p.change, GroupChange::Leave { .. }));
        if leaving && !members.contains(&me) {
            // Our leave was carried.
            keep_pending(&conversation, &[])?;
            if let Some(gid) = Conversation::group_of(&conversation) {
                let group = MlsGroupHandle::load(&PromtuzMlsProvider::shared(), &gid)?;
                // Let back in already, but the app stopped before it was through with that.
                if let Some(group) = group.as_ref().filter(|g| g.is_active()) {
                    came_back(&gid)?;
                    member_requests::refreshed(&gid)?;
                    let home = crate::messaging::welcome::home_for_group(group, &me)?;
                    return Conversation::sync_group(&home, &group.roster(), group.group_meta().as_ref());
                }
                // Reconciling noted a carried request. Without one we were removed first.
                if member_requests::leaving(&gid) {
                    member_requests::leave_carried(&gid, &group.map(|g| g.branch_id()).unwrap_or_default())?;
                }
            }
            forget_group(&conversation);
            return delete_if_asked(&conversation);
        }
        let now = now_secs();
        drop_joined(&mut list, &members);
        list.retain(|p| {
            if let GroupChange::MemberRequest(request) = &p.change
                && let Some(gid) = Conversation::group_of(&conversation)
                && member_requests::completed(&PromtuzMlsProvider::shared(), &gid, request)
                    .unwrap_or(false)
            {
                return false;
            }
            wanted(&state, &members, &me, p, now)
        });
        keep_pending(&conversation, &list)?;
        (me, list)
    };
    // One that keeps failing, say an invitee with no keys published, mustn't
    // hold up the rest.
    let mut failed = None;
    for p in list {
        if matches!(p.change, GroupChange::Leave { .. }) {
            let Ok(_access) = crate::locked::require_access(&conversation) else { return Ok(()) };
            member_requests::leave(conversation)?;
            continue;
        }
        if let Err(e) = carry_or_ask(conversation, &me, p.change).await {
            failed = Some(e);
        }
    }
    failed.map_or(Ok(()), Err)
}

async fn carry_or_ask(conversation: [u8; 16], me: &[u8; 32], change: GroupChange) -> Result<()> {
    if matches!(change, GroupChange::Leave { .. }) {
        // A committer can't commit its own removal: pass the role on.
        let handover = {
            let _access = crate::locked::require_access(&conversation)?;
            let state = require_state(&conversation)?;
            if state.committer == *me {
                let members = Conversation::active_members(&conversation);
                let to = successor(&state, &members, me)
                    .ok_or_else(|| anyhow!("nobody to hand the group to"))?;
                Some(sign(&conversation, GroupChange::Handover { to: to.into() })?)
            } else {
                None
            }
        };
        if let Some(signed) = handover {
            commit_change(conversation, signed).await?;
        }
    }
    let (commit, send) = {
        let _access = crate::locked::require_access(&conversation)?;
        let state = require_state(&conversation)?;
        let change = match change {
            GroupChange::Leave { .. } => leave_change(&state, me),
            change => change,
        };
        let special_request =
            matches!(&change, GroupChange::MemberRequest(r) if r.who.0 == state.committer);
        if state.committer == *me || special_request {
            (Some(sign(&conversation, change)?), None)
        } else {
            (None, Some((change, state.committer)))
        }
    };
    if let Some(signed) = commit {
        commit_change(conversation, signed).await
    } else if let Some((change, committer)) = send {
        send_change(conversation, change, committer).await
    } else {
        Ok(())
    }
}

fn wanted(state: &GroupState, members: &[[u8; 32]], me: &[u8; 32], p: &Pending, now: u64) -> bool {
    let done = match &p.change {
        GroupChange::Add { who } => who.iter().all(|w| members.contains(&w.0)),
        GroupChange::Remove { who } => !members.contains(&who.0),
        GroupChange::Leave { .. } => return members.contains(me),
        GroupChange::Role { who, role } => !members.contains(&who.0) || state.role(&who.0) == *role,
        GroupChange::Rules(rules) => state.rules == *rules,
        GroupChange::MemberRequest(request) => !members.contains(&request.who.0),
        _ => true,
    };
    !done
        && now.saturating_sub(p.since) < REQUEST_TTL_SECS
        && !overfills(members, &p.change)
        && permitted(state, members, me, &p.change).is_ok()
}

/// Who takes the committer's role when it leaves: another owner, else an
/// admin, else whoever has been in the group longest.
fn successor(state: &GroupState, members: &[[u8; 32]], me: &[u8; 32]) -> Option<[u8; 32]> {
    let others = || members.iter().filter(|m| *m != me);
    state
        .owners
        .iter()
        .chain(&state.admins)
        .find(|m| *m != me && members.contains(m))
        .or_else(|| others().next())
        .copied()
}

/// Our leave, naming who owns the group after us when we're its last owner.
fn leave_change(state: &GroupState, me: &[u8; 32]) -> GroupChange {
    let successor = (state.owners == [*me]).then(|| state.committer.into());
    GroupChange::Leave { successor }
}

fn sign(conversation: &[u8; 16], change: GroupChange) -> Result<SignedChange> {
    sign_in(&require_group(conversation)?, change)
}

fn sign_in(group_id: &[u8; 32], change: GroupChange) -> Result<SignedChange> {
    let (me, signer) = local_signer()?;
    let group_id = *group_id;
    let group = load_group(&PromtuzMlsProvider::shared(), &group_id)?;
    let epoch = group.epoch();
    let branch = group.branch_id();
    let sig = signer.sign(&group_change_signing_input(&group_id, epoch, &branch, &me, &change)?);
    Ok(SignedChange {
        by: me.into(),
        epoch,
        branch: branch.into(),
        change,
        device: signer.auth,
        sig: Bytes(sig.to_bytes()),
    })
}

/// Ask the committer, signed for the current epoch. Outboxed, and it wakes
/// their phone.
async fn send_change(
    conversation: [u8; 16], change: GroupChange, committer: [u8; 32],
) -> Result<()> {
    let signed = {
        let _access = crate::locked::require_access(&conversation)?;
        sign(&conversation, change)?
    };
    let request = AppPayload::GroupRequest(GroupRequest::Change(signed));
    crate::messaging::send_control_wake_to(conversation, request, committer).await
}

/// Introduce ourselves to a member who joined after us, and give them the
/// group's name when its state doesn't carry the current one.
async fn catch_up(conversation: [u8; 16], who: [u8; 32]) {
    if !Conversation::active_members(&conversation).contains(&who) {
        return;
    }
    let title = Conversation::get(&conversation).map(|c| c.title).unwrap_or_default();
    if !title.is_empty() {
        let titled = AppPayload::System(SystemEvent::Titled { title });
        if let Err(e) = crate::messaging::send_control_to(conversation, titled, who).await {
            warn!("GROUP: the new member may not have the group's name yet: {e}");
        }
    }
    crate::messaging::welcome::send_group_picture_to(conversation, who);
}

/// The committer's Welcome for someone we asked to add. They know us, and may
/// not know the committer, so we seal it as ours and deliver it.
pub(crate) fn forward_welcome(
    conversation: [u8; 16], _from: [u8; 32], who: [u8; 32], kp_ref: [u8; 32], welcome: Vec<u8>,
    history: Vec<u8>,
) -> Result<()> {
    let asked = asked_key(&conversation, &who);
    // The MLS application gate checked the sender's role at its own epoch.
    // We only vouch for invitations we actually requested.
    if crate::db::app_prefs::get(&asked).is_none() {
        return Ok(());
    }
    let (me, signer) = local_signer()?;
    let gid = require_group(&conversation)?;
    let env = crate::mls::seal_welcome_blob(welcome, gid, me, who, kp_ref, &signer)?;
    let envelope = recovery::welcome_envelope(env, &history, &signer)?;
    let mut copies = vec![welcome_copy(who, &envelope, &me, &signer)?];
    crate::messaging::delivery::enqueue_batch(&mut copies)?;
    crate::db::app_prefs::remove(&asked)?;
    core().spawn(async move {
        recovery::dispatch(copies).await;
    });
    Ok(())
}

fn asked_key(conversation: &[u8; 16], who: &[u8; 32]) -> String {
    format!("group_add:{}{}", hex::encode(conversation), hex::encode(who))
}

/// `envelope` framed for `who`'s outbox row.
fn welcome_copy(
    who: [u8; 32], envelope: &MlsEnvelopeP, me: &[u8; 32], signer: &crate::devices::ThisDevice,
) -> Result<recovery::Copy> {
    use common::proto::pack::Packer;
    let id = crate::chats::message::next_dispatch_id();
    let wake = common::proto::client_rel::Wake::Message;
    let frame = crate::messaging::delivery::prepare_dispatch(&who, me, signer, &id, envelope.ser()?, wake, 0)?;
    Ok((who, id, OpType::Welcome, frame))
}

/// Someone let us back into a group we left, maybe before this device was through leaving it.
pub(crate) fn came_back(gid: &[u8; 32]) -> Result<()> {
    member_requests::drop_leave(gid)?;
    let Some(conversation) = Conversation::for_group(gid) else { return Ok(()) };
    keep_pending(&conversation, &[])?;
    if delete_pending(&conversation) {
        Conversation::unbind_group(&conversation)?;
    }
    delete_if_asked(&conversation)
}

fn delete_if_asked(conversation: &[u8; 16]) -> Result<()> {
    if delete_pending(conversation) {
        Conversation::delete(conversation)?;
        crate::db::app_prefs::remove(&format!("group_delete:{}", hex::encode(conversation)))?;
    }
    Ok(())
}

/// Drop our copy of a group we're out of. The conversation keeps its history.
fn forget_group(conversation: &[u8; 16]) {
    if let Some(gid) = Conversation::group_of(conversation) {
        crate::api::messaging::purge_mls_group(&gid);
        let _ = Conversation::unbind_group(conversation);
    }
}

/// Turns a KeyPackage miss into something a person can act on.
fn no_keys_error(who: &[u8; 32], e: anyhow::Error) -> anyhow::Error {
    let name = crate::people::contact::Contact::get(who)
        .map(|c| c.inner.name.clone())
        .unwrap_or_else(|| hex::encode(&who[..4]));
    let shown = if e.chain().any(|c| matches!(c.downcast_ref::<DhtClientError>(), Some(DhtClientError::NoStash)))
    {
        refused(format!("{name} has to open Promtuz once before they can be in a group."))
    } else {
        warn!("GROUP: no keys for {}: {e:#}", hex::encode(&who[..4]));
        refused(format!("Couldn't reach {name}. Try again in a moment."))
    };
    // What is logged doesn't name them.
    shown.context(format!("no keys for {}", hex::encode(&who[..4])))
}

fn refused(why: impl Into<String>) -> anyhow::Error {
    anyhow!(crate::platform::Refused(why.into()))
}

fn too_many() -> anyhow::Error {
    refused(format!("A group is limited to {} people.", crate::mls::MAX_GROUP_MEMBERS))
}

/// A committer must hand over management before deleting a group they still belong to.
pub(crate) fn require_not_stranding_the_group(
    conversation: &[u8; 16], who: &[u8; 32],
) -> Result<()> {
    let members = Conversation::active_members(conversation);
    if members.iter().any(|m| m != who)
        && members.contains(who)
        && Conversation::has_signed_rules(conversation)
        && Conversation::state(conversation).is_some_and(|s| s.committer == *who)
    {
        bail!("leave the group before deleting it, so someone else can manage it");
    }
    Ok(())
}

fn require_signed_rules(conversation: &[u8; 16]) -> Result<()> {
    require_group(conversation)?;
    if !Conversation::has_signed_rules(conversation) {
        bail!("This group uses an unsupported format. Create a new group to continue.");
    }
    Ok(())
}

fn require_state(conversation: &[u8; 16]) -> Result<GroupState> {
    Conversation::state(conversation).ok_or_else(|| anyhow!("no such group"))
}

fn journaled_pair(conversation: &[u8; 16]) -> bool {
    Conversation::get(conversation).is_some_and(|c| c.kind == crate::chats::conversation::KIND_DIRECT)
        && Conversation::group_of(conversation).is_some_and(|gid| {
            crate::mls::recovery::registered(&PromtuzMlsProvider::shared(), &gid).unwrap_or(false)
        })
}

fn require_group(conversation: &[u8; 16]) -> Result<[u8; 32]> {
    let row = Conversation::get(conversation).ok_or_else(|| anyhow!("no such conversation"))?;
    if row.kind != KIND_GROUP && row.kind != KIND_SELF {
        bail!("membership changes only apply to group conversations");
    }
    Conversation::group_of(conversation).ok_or_else(|| anyhow!("this group has no MLS state"))
}

fn local_signer() -> Result<([u8; 32], crate::devices::ThisDevice)> {
    let ipk = Identity::require_ipk()?;
    let signer = crate::devices::ThisDevice::for_ipk(&ipk)?;
    Ok((ipk, signer))
}

fn load_group(provider: &PromtuzMlsProvider, group_id: &[u8; 32]) -> Result<MlsGroupHandle> {
    MlsGroupHandle::load(provider, group_id)
        .map_err(|e| anyhow!("load group: {e}"))?
        .ok_or_else(|| anyhow!("no local state for this group"))
}

fn leaf_for(
    provider: &PromtuzMlsProvider, group: &MlsGroupHandle, our_ipk: &[u8; 32],
) -> Result<openmls_basic_credential::SignatureKeyPair> {
    crate::messaging::session::leaf_signer_for_group(provider, group, our_ipk)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::ScopedCore;

    #[tokio::test]
    async fn a_later_wish_replaces_the_one_it_overrules() {
        let _scope = ScopedCore::new();
        let (chat, ann, bob) = ([1; 16], Bytes([2; 32]), Bytes([3; 32]));
        let role = |who, role| GroupChange::Role { who, role };
        for change in [role(ann, 1), role(bob, 1), GroupChange::Remove { who: bob }, role(ann, 0), GroupChange::Add { who: vec![bob] }] {
            remember(&chat, change).unwrap();
        }
        let left: Vec<_> = pending(&chat).into_iter().map(|p| p.change).collect();
        assert_eq!(left, [role(bob, 1), role(ann, 0), GroupChange::Add { who: vec![bob] }]);
        let mut list = vec![Pending { change: GroupChange::Add { who: vec![ann, bob] }, since: 0 }];
        drop_joined(&mut list, &[ann.0]);
        assert_eq!(list[0].change, GroupChange::Add { who: vec![bob] });
    }
}
