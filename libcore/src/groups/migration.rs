//! Re-founds group chats from before protocol 13 (spec 11) or the X-Wing suite. The lowest-keyed
//! active owner founds a new group naming the old one, and every member moves its existing chat
//! onto it. History stays where it is.

use anyhow::Result;
use log::info;

use super::*;

/// The old group a chat is still bound to, when its rules no longer read or its suite is classical.
fn stale(conversation: &[u8; 16]) -> Option<[u8; 32]> {
    let gid = Conversation::group_of(conversation)?;
    let group = MlsGroupHandle::load(&PromtuzMlsProvider::shared(), &gid).ok()??;
    (group.is_group_chat() && (group.group_meta().is_none() || !group.is_current())).then_some(gid)
}

/// Who re-founds `conversation`: every member computes the same answer from its own copy.
fn refounder(conversation: &[u8; 16]) -> Option<[u8; 32]> {
    Conversation::members(conversation)
        .into_iter()
        .filter(|m| m.active && m.role == policy::ROLE_OWNER)
        .map(|m| m.member_ipk)
        .min()
}

pub(crate) async fn refound(conversation: [u8; 16]) -> Result<()> {
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = ONE.lock().await;
    let Some(old) = stale(&conversation) else { return Ok(()) };
    let me = Identity::require_ipk()?;
    // A new group id has no rival branch to lose to, so only main re-founds.
    if refounder(&conversation) != Some(me) || !crate::data::device::is_main() {
        return Ok(());
    }
    let row = Conversation::get(&conversation).ok_or_else(|| anyhow!("no such conversation"))?;
    let before = Conversation::members(&conversation);
    let others: Vec<_> =
        before.iter().filter(|m| m.active && m.member_ipk != me).map(|m| m.member_ipk).collect();
    let meta = GroupMeta { replaces: Some(old), ..GroupMeta::founded(row.title.clone(), me) };
    let (gid, seated) = found_group(&meta, &others, true).await?;
    bind_founded(conversation, gid).await?;
    crate::api::messaging::purge_mls_group(&old);
    // Whoever had no keys yet and the old roles come back through the usual follow-up, one Add
    // each so one member who never upgrades holds up nobody else.
    for w in others.iter().filter(|w| !seated.contains(w)) {
        remember(&conversation, GroupChange::Add { who: vec![(*w).into()] })?;
    }
    // ponytail: a member seated later comes back without their old role; carry roles with the
    // late Add if that matters before everyone has upgraded.
    for m in before.iter().filter(|m| seated.contains(&m.member_ipk) && m.role != policy::ROLE_MEMBER) {
        remember(&conversation, GroupChange::Role { who: m.member_ipk.into(), role: m.role })?;
    }
    info!("GROUP: re-founded {}", hex::encode(&conversation[..4]));
    Ok(())
}

/// Whether `who` should re-found one of our chats, so its Welcome isn't a stranger's.
pub(crate) fn awaited_from(who: &[u8; 32]) -> bool {
    Conversation::list().iter().any(|c| {
        c.kind == crate::data::conversation::KIND_GROUP
            && refounder(&c.id) == Some(*who)
            && stale(&c.id).is_some()
    })
}

/// A group `from` founded to re-found `meta.replaces`: the chat it moves, when that is a stale
/// group chat of ours and `from` is who we expect to re-found it.
pub(crate) fn moving(group: &MlsGroupHandle, meta: &GroupMeta, from: &[u8; 32]) -> Option<[u8; 16]> {
    let old = meta.replaces?;
    let conversation = Conversation::for_group(&old)?;
    let ok = meta.founder == *from
        && group.roster().contains(from)
        && Conversation::get(&conversation).is_some_and(|c| c.kind == crate::data::conversation::KIND_GROUP)
        && stale(&conversation) == Some(old)
        && refounder(&conversation) == Some(*from);
    ok.then_some(conversation)
}

/// Saved Messages no longer has an MLS group: our devices sync on the device channel.
pub(crate) fn retire_own_group() {
    let Some(own) = Conversation::own() else { return };
    let Some(gid) = Conversation::group_of(&own) else { return };
    crate::api::messaging::purge_mls_group(&gid);
    if let Err(e) = Conversation::unbind_group(&own) {
        warn!("DEVICES: couldn't unbind our old own group: {e}");
    } else {
        info!("DEVICES: retired our own group");
    }
}

/// Main moves every classical pair to X-Wing up front, so a linked device that mostly writes isn't
/// left waiting on main to message each contact first.
pub(crate) async fn repair_pairs() {
    if !crate::data::device::is_main() {
        return;
    }
    let Ok((me, signer)) = local_signer() else { return };
    let provider = PromtuzMlsProvider::shared();
    let stale = Conversation::list().into_iter().filter(|c| {
        c.kind == KIND_DIRECT
            && Conversation::group_of(&c.id).is_some_and(|gid| {
                // Unrooted pairs predate the branch election; their new session gets one.
                MlsGroupHandle::load(&provider, &gid).ok().flatten().is_some_and(|g| {
                    !g.is_current() || crate::mls::recovery::registered(&provider, &gid).is_ok_and(|r| !r)
                })
            })
    });
    for c in stale {
        let repaired: Result<()> = async {
            with_mls!(ctx, {
                crate::messaging::session::group_for_conversation(&ctx, &c.id, &me, &signer).await?;
            });
            Ok(())
        }
        .await;
        if let Err(e) = repaired {
            warn!("MESSAGE: could not move {} to a new session: {e}", hex::encode(&c.id[..4]));
        }
    }
}
