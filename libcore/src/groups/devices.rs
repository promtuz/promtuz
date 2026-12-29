//! Keeps every chat's leaves in step with the device lists. Each identity seats and removes its
//! own devices; only a chat's committer removes someone else's unlisted ones. A pair has one
//! writer, its committer, which carries the other side's own-device changes.

use anyhow::Result;
use anyhow::anyhow;
use anyhow::bail;
use anyhow::ensure;
use common::proto::client_rel::Wake;
use common::proto::device::DeviceId;
use common::proto::device::DeviceList;
use common::proto::mls_wire::AppPayload;
use common::proto::mls_wire::GroupChange;
use common::proto::mls_wire::GroupRequest;
use common::proto::mls_wire::SignedChange;
use std::collections::BTreeMap;

use log::info;
use log::warn;
use openmls::prelude::KeyPackage;
use openmls::prelude::LeafNodeIndex;

use super::*;

type Joiner = ([u8; 32], KeyPackage, [u8; 32]);

/// The fetched KeyPackages of `who` to seat: those of `wanted` devices, or all of them.
pub(crate) fn seat(
    who: [u8; 32], fetched: Vec<(KeyPackage, [u8; 32])>, wanted: Option<&[DeviceId]>,
) -> Result<Vec<Joiner>> {
    let device = |kp: &KeyPackage| crate::mls::credential::leaf_node_device(kp.leaf_node());
    let joiners: Vec<Joiner> = fetched
        .into_iter()
        .filter(|(kp, _)| wanted.is_none_or(|ids| device(kp).is_some_and(|d| ids.contains(&d.device_id))))
        .map(|(kp, kp_ref)| (who, kp, kp_ref))
        .collect();
    if let Some(ids) = wanted {
        for id in ids {
            ensure!(
                joiners.iter().any(|(_, kp, _)| device(kp).is_some_and(|d| d.device_id == *id)),
                "no KeyPackage for device {id}"
            );
        }
    }
    Ok(joiners)
}

pub(crate) fn leaves(group: &MlsGroupHandle, ipk: &[u8; 32], ids: &[DeviceId]) -> Vec<LeafNodeIndex> {
    ids.iter().filter_map(|id| group.device_index(ipk, *id)).collect()
}

pub(crate) fn present(group: &MlsGroupHandle, ipk: &[u8; 32]) -> Vec<DeviceId> {
    group
        .members()
        .filter_map(|m| crate::mls::credential::member_who(&m))
        .filter(|(who, _)| who == ipk)
        .map(|(_, id)| id)
        .collect()
}

/// The device changes `group` needs from us under the lists we hold.
/// Only main changes which of our devices sit in a chat; any of our devices evicts a contact's.
fn wanted(group: &MlsGroupHandle, me: &[u8; 32], own: &DeviceList, main: bool) -> Vec<GroupChange> {
    let Some(state) = group.meta().and_then(|m| m.state) else { return Vec::new() };
    let mut out = Vec::new();
    for who in group.roster() {
        let ours = who == *me;
        let Some(list) = (if ours { Some(own.clone()) } else { crate::devices::peer_list(&who) })
        else {
            continue;
        };
        let leaves = present(group, &who);
        let remove: Vec<_> = leaves.iter().copied().filter(|d| list.entry(*d).is_none()).collect();
        if ours {
            if !main {
                continue;
            }
            let add: Vec<_> =
                list.devices.iter().map(|d| d.device_id).filter(|d| !leaves.contains(d)).collect();
            if !add.is_empty() || !remove.is_empty() {
                out.push(GroupChange::Devices { list, add, remove });
            }
        } else if state.committer == *me
            && !remove.is_empty()
            && list.version > state.list_version(&who)
        {
            // ponytail: only the committer evicts; others should evict before sending (4.2).
            out.push(GroupChange::Devices { list, add: Vec::new(), remove });
        }
    }
    out
}

/// Our other devices need every commit too, or they fall an epoch behind. Only when there are any:
/// a dispatch to ourselves with no other device has nowhere to land.
pub(crate) fn with_siblings(mut recipients: Vec<[u8; 32]>, me: [u8; 32]) -> Vec<[u8; 32]> {
    if crate::devices::own_list().is_some_and(|l| l.devices.len() > 1) {
        recipients.push(me);
    }
    recipients
}

/// One seating pass at a time, or two would commit the same device twice.
static SEATING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Seating a device tells everyone in the chat about it, which someone blocked needn't hear unless
/// we share a group with them anyway.
fn is_hushed(conversation: &[u8; 16], group: &MlsGroupHandle) -> bool {
    group.roster().iter().any(crate::people::requests::is_blocked)
        && Conversation::get(conversation).is_none_or(|c| c.kind != KIND_GROUP)
}

/// A chat this device just founded holds none of our other devices, so the founder seats them.
/// A sibling that hasn't published a KeyPackage yet is tried again a few times.
pub(crate) async fn seat_siblings(gid: [u8; 32]) {
    for wait in [30, 120, 600] {
        if seat_once(gid).await {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
    }
    seat_once(gid).await;
}

async fn seat_once(gid: [u8; 32]) -> bool {
    let _one = SEATING.lock().await;
    // A pair made by pairing has no chat yet; seating a pair names one only in its log.
    let conversation = Conversation::for_group(&gid).unwrap_or_default();
    let (Some(me), Some(own)) = (Identity::local_ipk(), crate::devices::own_list()) else {
        return true;
    };
    if own.devices.len() < 2 {
        return true;
    }
    let Ok(Some(group)) = MlsGroupHandle::load(&PromtuzMlsProvider::shared(), &gid) else { return true };
    if is_hushed(&conversation, &group) {
        return true;
    }
    let ours = wanted(&group, &me, &own, true)
        .into_iter()
        .filter(|c| matches!(c, GroupChange::Devices { list, .. } if list.ipk.0 == me));
    let mut done = true;
    for change in ours {
        done &= apply_fanned(conversation, gid, change).await;
    }
    done
}

/// One device with no KeyPackage would keep the others out too, so on failure each goes alone.
async fn apply_fanned(conversation: [u8; 16], gid: [u8; 32], change: GroupChange) -> bool {
    if apply(conversation, gid, change.clone()).await.is_ok() {
        return true;
    }
    let GroupChange::Devices { list, add, remove } = change else { return true };
    let mut done = true;
    let singles = add.into_iter().map(|d| GroupChange::Devices { list: list.clone(), add: vec![d], remove: Vec::new() });
    for single in singles.chain((!remove.is_empty()).then(|| GroupChange::Devices { list: list.clone(), add: Vec::new(), remove })) {
        if let Err(e) = apply(conversation, gid, single).await {
            warn!("DEVICES: seating devices in {} failed: {e}", hex::encode(&conversation[..4]));
            done = false;
        }
    }
    done
}

/// One pass over every chat.
pub(crate) async fn reconcile() {
    // One already waiting for its turn will see what changed.
    static NEXT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let Ok(next) = NEXT.try_lock() else { return };
    let _one = SEATING.lock().await;
    drop(next);
    let main = crate::devices::is_main();
    let (Some(me), Some(own)) = (Identity::local_ipk(), crate::devices::own_list()) else {
        return;
    };
    for row in Conversation::list() {
        let Some(gid) = row.mls_group_id.as_deref().and_then(|g| <[u8; 32]>::try_from(g).ok())
        else {
            continue;
        };
        let changes = match MlsGroupHandle::load(&PromtuzMlsProvider::shared(), &gid) {
            Ok(Some(group)) if !is_hushed(&row.id, &group) => {
                wanted(&group, &me, &own, main)
            },
            _ => continue,
        };
        if changes.is_empty() {
            continue;
        }
        for change in changes {
            apply_fanned(row.id, gid, change).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
}

const ASKS_PER_CHAT: u32 = 3;

/// Per chat with no local state: when first seen so, when last asked, and how often.
static UNSEATED: parking_lot::Mutex<Unseated> = parking_lot::Mutex::new((BTreeMap::new(), BTreeMap::new()));
type Unseated = (BTreeMap<[u8; 32], u64>, BTreeMap<[u8; 32], (u64, u32)>);

/// Runs after the drain. A chat still unseated after ten minutes most likely lost its Welcome,
/// so another device is asked, hourly and a few times at most: a chat we left is never seated.
pub(crate) async fn ask_reseat() {
    static RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if RUNNING.swap(true, std::sync::atomic::Ordering::AcqRel) {
        return;
    }
    while ask_reseat_once().await {
        tokio::time::sleep(std::time::Duration::from_secs(610)).await;
    }
    RUNNING.store(false, std::sync::atomic::Ordering::Release);
}

/// Whether a chat is still inside its ten minutes.
async fn ask_reseat_once() -> bool {
    let (Some(me), Ok(device), Some(own)) =
        (Identity::local_ipk(), crate::devices::ThisDevice::get(), crate::sync::own_group())
    else {
        return false;
    };
    let missing: Vec<[u8; 32]> = {
        let provider = PromtuzMlsProvider::shared();
        Conversation::list()
            .into_iter()
            .filter_map(|row| row.mls_group_id.as_deref().and_then(|g| <[u8; 32]>::try_from(g).ok()))
            .filter(|gid| matches!(MlsGroupHandle::load(&provider, gid), Ok(None)))
            .collect()
    };
    let now = now_secs();
    let (due, waiting) = {
        let mut guard = UNSEATED.lock();
        let (first, asked) = &mut *guard;
        first.retain(|g, _| missing.contains(g));
        let (mut due, mut waiting) = (Vec::new(), false);
        for gid in missing {
            let (last, count) = asked.get(&gid).copied().unwrap_or((0, 0));
            if now.saturating_sub(*first.entry(gid).or_insert(now)) < 600 {
                waiting = true;
            } else if count < ASKS_PER_CHAT {
                waiting = true;
                if now.saturating_sub(last) >= 3600 {
                    asked.insert(gid, (now, count + 1));
                    due.push(gid);
                }
            }
        }
        (due, waiting)
    };
    for gid in due {
        use ed25519_dalek::Signer as _;
        info!("DEVICES: asking to be seated again in {}", hex::encode(&gid[..4]));
        let from = device.id();
        let sig = device.key().sign(&common::proto::sync::reseat_input(&me, from, &gid)).to_bytes();
        let ask = AppPayload::Sync(common::proto::sync::SyncMsg::Reseat { from, group: gid.into(), sig: sig.into() });
        if let Err(e) = crate::messaging::send_control(own, ask).await {
            warn!("DEVICES: could not ask to be seated again: {e}");
        }
    }
    waiting
}

/// A device of ours asks to be seated again in `gid`. Its old leaf, if any, goes in the same commit.
pub(crate) async fn reseat(device: DeviceId, gid: [u8; 32], sig: [u8; 64]) {
    static RECENT: parking_lot::Mutex<BTreeMap<(DeviceId, [u8; 32]), u64>> = parking_lot::Mutex::new(BTreeMap::new());
    super::after_drain().await;
    let _one = SEATING.lock().await;
    let (Some(me), Some(own)) = (Identity::local_ipk(), crate::devices::own_list()) else { return };
    let Some(entry) = own.entry(device) else { return };
    let input = common::proto::sync::reseat_input(&me, device, &gid);
    if common::crypto::verify_ed25519(&entry.device_pk.0, &input, &sig).is_err() {
        warn!("DEVICES: a reseat request for device {device} isn't signed by it");
        return;
    }
    let Ok(Some(group)) = MlsGroupHandle::load(&PromtuzMlsProvider::shared(), &gid) else { return };
    let seated = present(&group, &me);
    // Any other seated device answers; two answering at once settle on one branch.
    let this = crate::devices::ThisDevice::get().ok().map(|d| d.id());
    if this.is_none_or(|this| this == device || !seated.contains(&this)) {
        return;
    }
    let now = now_secs();
    {
        let mut recent = RECENT.lock();
        recent.retain(|_, t| now.saturating_sub(*t) < 600);
        if recent.contains_key(&(device, gid)) {
            return;
        }
        recent.insert((device, gid), now);
    }
    let remove = if seated.contains(&device) { vec![device] } else { Vec::new() };
    let conversation = Conversation::for_group(&gid).unwrap_or_default();
    let change = GroupChange::Devices { list: own, add: vec![device], remove };
    match apply(conversation, gid, change).await {
        Ok(()) => info!("DEVICES: seated device {device} again in {}", hex::encode(&gid[..4])),
        Err(e) => warn!("DEVICES: could not seat device {device} again in {}: {e}", hex::encode(&gid[..4])),
    }
}

async fn apply(conversation: [u8; 16], gid: [u8; 32], change: GroupChange) -> Result<()> {
    let signed = sign_in(&gid, change)?;
    let group = load_group(&PromtuzMlsProvider::shared(), &gid)?;
    let meta = group.meta().ok_or_else(|| anyhow!("no rules"))?;
    if !meta.pair {
        return commit_change(conversation, signed).await;
    }
    let committer = meta.effective().committer;
    if committer == Identity::require_ipk()? {
        return commit_pair(conversation, gid, signed).await;
    }
    let request = AppPayload::GroupRequest(GroupRequest::Change(signed));
    crate::messaging::send_control_wake_to(conversation, request, committer).await
}

/// The other side of a pair asks us, its committer, to seat or remove its own devices.
pub(crate) async fn carry_in_pair(conversation: [u8; 16], signed: SignedChange) -> Result<()> {
    let GroupChange::Devices { list, .. } = &signed.change else {
        bail!("a direct chat carries only device changes");
    };
    ensure!(list.ipk == signed.by, "asks to change someone else's devices");
    ensure!(list.verify() && list.lists(&signed.device), "asked by a device its list doesn't name");
    // Keep it, so its new devices' KeyPackages pass the listed filter.
    crate::devices::store_peer_list(list)?;
    let newest = crate::devices::peer_list(&list.ipk.0);
    ensure!(newest.is_none_or(|n| !n.newer_than(list)), "carries an outdated device list");
    let gid = Conversation::group_of(&conversation).ok_or_else(|| anyhow!("no pair group"))?;
    commit_pair(conversation, gid, signed).await
}

/// Any device of the committer commits; two at once settle on one branch.
async fn commit_pair(conversation: [u8; 16], gid: [u8; 32], signed: SignedChange) -> Result<()> {
    let _one = core().groups.membership.lock().await;
    let (me, signer) = local_signer()?;
    let GroupChange::Devices { list, add, remove } = &signed.change else {
        bail!("not a device change");
    };
    with_mls!(ctx, {
        let joiners = if add.is_empty() {
            Vec::new()
        } else {
            let fetched =
                crate::messaging::session::fetch_verified_keypackages(&ctx, &list.ipk.0).await?;
            seat(list.ipk.0, fetched, Some(add))?
        };
        let copies = {
            let _operation = crate::mls::recovery::operation_lock(&gid).lock();
            let provider = ctx.provider;
            // An old pair has no root; main moves it to a rooted one, which seats everyone anew.
            ensure!(crate::mls::recovery::registered(provider, &gid)?, "this chat awaits its new session");
            let root = load_group(provider, &gid)?;
            let mut operation = crate::mls::recovery::Transaction::open(provider, gid, None)?
                .ok_or_else(|| anyhow!("pair state missing"))?;
            let parent = operation.parent;
            let group = &mut operation.group;
            let mut next = group.meta().filter(|m| m.pair).ok_or_else(|| anyhow!("not a pair"))?;
            let before = next.effective();
            ensure!(before.committer == me, "only the committer changes a direct chat");
            next.state = Some(group.state_after_change(&me, &signed).map_err(|e| anyhow!("{e}"))?);
            let removes = leaves(group, &list.ipk.0, remove);
            ensure!(removes.len() == remove.len(), "removes a device with no leaf");
            let kept = group.member_indices_by_ipk(&list.ipk.0).len() + joiners.len() - removes.len();
            ensure!(kept >= 1, "would leave someone with no device");
            let peer = group.roster().into_iter().find(|r| *r != me).ok_or_else(|| anyhow!("no peer"))?;
            let leaf = leaf_for(&operation.provider, group, &me)?;
            let kps = joiners.iter().map(|(_, kp, _)| kp.clone()).collect();
            let (commit, welcome) = group.commit_meta(&operation.provider, &leaf, &next, kps, removes)?;
            let mut sealed = SealedMessage::from_mls_out(&commit, gid, group.epoch())?;
            sealed.branch = Some(parent);
            group.merge_pending_commit(&operation.provider)?;
            let rank = before.rank(&me, Some(&signed.change));
            let proof = crate::mls::branch_proof::sign(group, Some(parent), rank, &sealed.mls_bytes, &signer)?;
            let bootstrap: Option<common::proto::mls_wire::GroupBranch> = None;
            sealed.proof = Some(crate::mls::branch_proof::seal(
                provider,
                &root,
                crate::mls::branch_proof::COMMIT_LABEL,
                &postcard::to_allocvec(&(bootstrap, &proof))?,
            )?);
            let history = crate::mls::recovery::next_history(provider, &gid, parent, &proof)?;
            let history = crate::mls::branch_proof::seal(
                &operation.provider,
                group,
                crate::mls::branch_proof::INVITATION_LABEL,
                &postcard::to_allocvec(&history)?,
            )?;
            let mut jobs = recovery::addressed(
                &sealed,
                crate::chats::message::next_dispatch_id(),
                &with_siblings(vec![peer], me),
                &signer,
                OpType::Control,
                Wake::Message,
                0,
            )?;
            if let Some(welcome) = welcome {
                for (who, _, kp_ref) in &joiners {
                    jobs.push(welcome_job(&welcome, gid, me, *who, *kp_ref, &signer, &history)?);
                }
            }
            let candidate = crate::mls::recovery::Candidate {
                rank,
                message: sealed.mls_bytes,
                change: Some(signed.clone()),
                proof: Some(proof),
            };
            // Commit and every Welcome become durable together.
            operation.publish(Some(candidate), &jobs, None, None)?;
            recovery::flush_jobs(provider, gid)?
        };
        recovery::dispatch(copies).await;
        info!("DEVICES: committed {:?} in {}", std::mem::discriminant(&signed.change), hex::encode(&conversation[..4]));
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use common::proto::device::DeviceAuth;
    use common::proto::device::DeviceEntry;
    use common::proto::device::DeviceKind;
    use common::types::bytes::Bytes;

    use super::*;
    use crate::test_support::ScopedCore;
    use crate::test_support::mls::*;

    fn list(owner: &Party, version: u64, devices: &[DeviceAuth]) -> DeviceList {
        let entry = |a: &DeviceAuth| DeviceEntry {
            device_id: a.device_id,
            device_pk: a.device_pk,
            tls_pk:    a.tls_pk,
            kind:      DeviceKind::Phone,
            name:      String::new(),
            added_at:  0,
        };
        let mut l = DeviceList {
            ipk: owner.ipk.into(),
            version,
            devices: devices.iter().map(entry).collect(),
            max_id: 9,
            issued_at: 0,
            sig: Bytes([0; 64]),
        };
        l.sig = Bytes(owner.identity.sign(&l.signing_input()).to_bytes());
        l
    }

    /// We seat our own listed devices anywhere, and evict someone else's unlisted device only as
    /// the committer holding a newer list than the chat has seen.
    #[tokio::test]
    async fn reconcile_seats_our_devices_and_the_committer_evicts_unlisted_ones() {
        let _scope = ScopedCore::new();
        let (alice, laptop, bob) = (Party::new(1), Party::device(1, 2), Party::new(2));
        let meta = GroupMeta::founded("g".into(), alice.ipk);
        let (ga, [gb]) = found(&alice, [0xDE; 32], Some(&meta), [&bob]);
        let ours = list(&alice, 2, &[alice.device.auth, laptop.device.auth]);
        let theirs = list(&bob, 2, &[Party::device(2, 9).device.auth]);
        let bobs_view = list(&bob, 2, &[bob.device.auth]);
        crate::devices::store_peer_list(&theirs).unwrap();
        assert_eq!(wanted(&ga, &alice.ipk, &ours, true), [
            GroupChange::Devices { list: ours, add: vec![2], remove: vec![] },
            GroupChange::Devices { list: theirs, add: vec![], remove: vec![1] },
        ]);
        crate::devices::store_peer_list(&list(&alice, 3, &[laptop.device.auth])).unwrap();
        assert!(wanted(&gb, &bob.ipk, &bobs_view, true).is_empty(), "a member leaves eviction to the committer");
    }

    /// Everyone in the chat refuses a removed device, not only who heard it from a relay.
    #[tokio::test]
    async fn a_commit_that_removes_a_device_ends_its_messages() {
        let _scope = ScopedCore::new();
        let (alice, laptop, bob) = (Party::new(1), Party::device(1, 2), Party::new(2));
        crate::test_support::data::identity(&crate::state::core().db.identity().lock(), 2);
        let meta = GroupMeta::founded("g".into(), alice.ipk);
        let (ga, _) = found(&alice, [0xDE; 32], Some(&meta), [&bob]);
        crate::devices::store_peer_list(&list(&alice, 2, &[alice.device.auth, laptop.device.auth])).unwrap();
        assert_eq!(crate::devices::listed(&laptop.device.auth), Some(true));
        let change = GroupChange::Devices { list: list(&alice, 3, &[alice.device.auth]), add: vec![], remove: vec![2] };
        let merged = crate::mls::Changed { signed: alice.sign(&ga, change), before: meta.effective() };
        super::super::changed(Conversation::for_peer(&alice.ipk).unwrap(), &merged, 0).unwrap();
        assert_eq!(crate::devices::listed(&laptop.device.auth), Some(false));
    }
}
