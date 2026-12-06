//! The committer lease (4.3): which of our devices commits for the identity. It lives in the own
//! group's state, so that group's single history settles it.

use anyhow::Result;
use anyhow::anyhow;
use common::proto::device::DeviceId;
use log::info;
use log::warn;

use super::*;

const TAKE_AFTER_SECS: u64 = 6 * 3600;
const LAST_BEAT: &str = "lease_last_beat";

fn this_device() -> Option<DeviceId> {
    crate::data::device::ThisDevice::get().ok().map(|d| d.id())
}

fn own() -> Option<([u8; 16], (DeviceId, u64))> {
    let conversation = Conversation::own()?;
    let gid = Conversation::group_of(&conversation)?;
    let group = MlsGroupHandle::load(&PromtuzMlsProvider::shared(), &gid).ok()??;
    Some((conversation, group.meta().filter(|m| m.own)?.state?.lease?))
}

/// Whether this device commits for the identity. Without an own group, main does.
pub(crate) fn holds() -> bool {
    match own() {
        Some((_, (holder, _))) => this_device() == Some(holder),
        None => crate::data::device::is_main(),
    }
}

fn heard() {
    let _ = crate::data::app_prefs::set(LAST_BEAT, &now_secs().to_string());
}

/// A beat from the holder of the current term.
pub(crate) fn beat(author: [u8; 32], term: u64) {
    if Identity::local_ipk() == Some(author) && own().is_some_and(|(_, (_, t))| t == term) {
        heard();
    }
}

/// A new term starts the clock again.
pub(crate) fn moved() {
    heard();
}

/// Runs after the queue drains and hourly: the holder beats, anyone else takes over a lease
/// whose holder went quiet.
pub(crate) async fn tick() {
    let Some((conversation, (holder, term))) = own() else { return };
    // ponytail: main always takes it back, since nothing gives it away yet; a linked holder may
    // be missing from chats it never got seated in. Drop this once main can hand the lease over.
    if this_device() != Some(holder) && crate::data::device::is_main() {
        if let Err(e) = take().await {
            warn!("DEVICES: main could not take the lease back: {e}");
        }
        return;
    }
    if this_device() == Some(holder) {
        if let Err(e) = crate::messaging::send_control(conversation, AppPayload::LeaseBeat { term }).await {
            warn!("DEVICES: lease beat not sent: {e}");
        }
        return;
    }
    let last = crate::data::app_prefs::get(LAST_BEAT).and_then(|v| v.parse::<u64>().ok());
    let Some(last) = last else { return heard() };
    if now_secs().saturating_sub(last) >= TAKE_AFTER_SECS {
        info!("DEVICES: lease holder {holder} went quiet, taking over");
        if let Err(e) = take().await {
            warn!("DEVICES: lease takeover failed: {e}");
        }
    }
}

/// Makes this device the holder, unless it already is.
pub(crate) async fn take() -> Result<()> {
    let Some((conversation, (holder, term))) = own() else { return Ok(()) };
    let me = this_device().ok_or_else(|| anyhow!("no device"))?;
    if holder == me {
        return Ok(());
    }
    let term = term.checked_add(1).ok_or_else(|| anyhow!("lease term exhausted"))?;
    commit_change(conversation, sign(&conversation, GroupChange::Lease { holder: me, term })?).await
}

/// Main founds the own group once the identity has a second device; reconcile then seats them.
pub(crate) async fn found() -> Result<()> {
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = ONE.lock().await;
    if Conversation::own().and_then(|c| Conversation::group_of(&c)).is_some()
        || !crate::data::device::is_main()
        || crate::data::device::own_list().is_none_or(|l| l.devices.len() < 2)
    {
        return Ok(());
    }
    let (me, signer) = local_signer()?;
    with_mls!(ctx, {
        let gid = crate::messaging::session::mint_group_id(&me);
        let (leaf_kp, cwk) = crate::messaging::session::build_self_credential(&signer)
            .map_err(|e| anyhow!("build credential: {e}"))?;
        leaf_kp.store(ctx.provider.storage()).map_err(|e| anyhow!("store leaf kp: {e:?}"))?;
        let meta = GroupMeta::own(me, signer.id());
        MlsGroupHandle::create(ctx.provider, &leaf_kp, cwk, &gid, Some(&meta))
            .map_err(|e| anyhow!("create own group: {e}"))?;
        let root = load_group(ctx.provider, &gid)?;
        crate::mls::recovery::ensure_root(ctx.provider, &root, &signer)?;
        let history = crate::mls::recovery::history(ctx.provider, &gid, root.branch_id())?;
        member_requests::anchor(&gid, history[0].branch.0)?;
        // Saved Messages already exists, so its history carries on in the group.
        let conversation = Conversation::ensure_own().ok_or_else(|| anyhow::anyhow!("no Saved Messages row"))?;
        Conversation::bind_group(&conversation, &gid)?;
        heard();
        info!("DEVICES: founded our own group");
        Ok(())
    })
}

/// The device that commits for the identity, when the own group names one.
pub(crate) fn holder() -> Option<DeviceId> {
    own().map(|(_, (holder, _))| holder)
}
