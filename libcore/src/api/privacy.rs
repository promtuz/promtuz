//! Privacy commands are enforced in core; a route or external intent cannot unlock history.
use crate::{platform::CoreError, state::core};
use common::types::bytes::fixed;
use zeroize::Zeroizing;
fn lockable(conv: &[u8; 16]) -> anyhow::Result<()> {
    let record = crate::data::conversation::Conversation::get(conv)
        .ok_or_else(|| anyhow::anyhow!("Chat not found"))?;
    anyhow::ensure!(
        record.mls_group_id.is_some()
            && record.kind != crate::data::conversation::KIND_SELF
            && !crate::requests::is_request_chat(conv),
        "Only established chats can be locked"
    );
    anyhow::ensure!(
        !crate::call::current().is_some_and(|call| call.conversation == *conv),
        "End the call before locking this chat"
    );
    Ok(())
}
#[uniffi::export]
pub fn lock_conversation(conversation_id: Vec<u8>, code: String) -> Result<(), CoreError> {
    let _apply = crate::sync::private_chat::apply_lock();
    let code = Zeroizing::new(code);
    let conv = fixed::<16>(&conversation_id, "conversation id")?;
    lockable(&conv)?;
    crate::privacy::lock(&conv, &code)?;
    if let Err(err) = crate::sync::private_chat::changed_explicit(&conv) {
        log::warn!("SYNC: new private lock was not shared: {err}");
    }
    settings_changed();
    Ok(())
}
#[derive(Clone, PartialEq, uniffi::Record)]
pub struct HiddenTag {
    pub code: String,
    /// An index into the client's tag palette.
    pub color: u8,
}
impl From<crate::hidden::Tag> for HiddenTag {
    fn from(t: crate::hidden::Tag) -> Self {
        Self { code: t.code, color: t.color }
    }
}
/// Locks the chat first when `code` is given; otherwise it must be locked and open.
#[uniffi::export]
pub fn hide_conversation(conversation_id: Vec<u8>, code: Option<String>) -> Result<HiddenTag, CoreError> {
    let _apply = crate::sync::private_chat::apply_lock();
    let conv = fixed::<16>(&conversation_id, "conversation id")?;
    let direct = crate::data::conversation::Conversation::get(&conv)
        .is_some_and(|c| c.kind == crate::data::conversation::KIND_DIRECT);
    if !direct {
        return Err(anyhow::anyhow!("Only a chat with one person can be hidden").into());
    }
    let mut locked = false;
    match code {
        Some(code) => {
            let code = Zeroizing::new(code);
            lockable(&conv)?;
            // The person just chose the code, so the chat stays open as if they had entered it.
            crate::privacy::lock_open(&conv, &code)?;
            locked = true;
        },
        None if !core().private_sessions.read().contains_key(&conv) => {
            return Err(anyhow::anyhow!("Chat is locked").into());
        },
        None => {},
    }
    let tag = match crate::hidden::hide(&conv) {
        Ok(tag) => tag,
        Err(error) => {
            if locked
                && let Err(undo) = crate::privacy::remove_lock(&conv)
            {
                log::warn!("PRIVATE: hiding failed and the new lock stays: {undo:#}");
            }
            return Err(error.into());
        },
    };
    if let Err(err) = crate::sync::private_chat::changed_explicit(&conv) {
        log::warn!("SYNC: hidden chat state was not shared: {err}");
    }
    settings_changed();
    Ok(tag.into())
}
#[uniffi::export]
pub fn unhide_conversation(conversation_id: Vec<u8>) -> Result<(), CoreError> {
    let _apply = crate::sync::private_chat::apply_lock();
    let conv = fixed::<16>(&conversation_id, "conversation id")?;
    crate::hidden::unhide(&conv)?;
    if let Err(err) = crate::sync::private_chat::changed_explicit(&conv) {
        log::warn!("SYNC: hidden chat state was not shared: {err}");
    }
    settings_changed();
    Ok(())
}
/// Shown only while the chat is open.
#[uniffi::export]
pub fn hidden_tag(conversation_id: Vec<u8>) -> Option<HiddenTag> {
    let conv = fixed::<16>(&conversation_id, "conversation id").ok()?;
    if !core().private_sessions.read().contains_key(&conv) {
        return None;
    }
    crate::hidden::tag(&conv).map(Into::into)
}
#[uniffi::export]
pub fn unlock_private_conversation(code: String, generation: u64) -> Result<Option<Vec<u8>>, CoreError> {
    let _apply = crate::sync::private_chat::apply_lock();
    let code = Zeroizing::new(code);
    let conversation = crate::privacy::unlock_at(&code, generation)?;
    if let Some(conv) = conversation {
        core().spawn(async move {
            if let Err(error) = crate::mls::privacy::drain(conv).await {
                log::warn!("PRIVATE: buffered inbox remains pending: {error:#}");
            }
        });
    }
    Ok(conversation.map(|c| c.to_vec()))
}
#[uniffi::export]
pub fn unlock_private_conversation_for(
    conversation_id: Vec<u8>, code: String, generation: u64,
) -> Result<Option<Vec<u8>>, CoreError> {
    let _apply = crate::sync::private_chat::apply_lock();
    let conv = fixed::<16>(&conversation_id, "conversation id")?;
    let code = Zeroizing::new(code);
    let conversation = crate::privacy::unlock_conv_at(&conv, &code, generation)?;
    if let Some(conv) = conversation {
        core().spawn(async move {
            if let Err(error) = crate::mls::privacy::drain(conv).await {
                log::warn!("PRIVATE: buffered inbox remains pending: {error:#}");
            }
        });
    }
    Ok(conversation.map(|c| c.to_vec()))
}
/// Read before deciding to unlock; any lock or cancel since then refuses the unlock.
#[uniffi::export]
pub fn private_generation() -> u64 {
    core().private_generation.load(std::sync::atomic::Ordering::SeqCst)
}
/// Refuses unlocks already in flight without closing an open chat.
#[uniffi::export]
pub fn cancel_private_unlocks() {
    let _sessions = core().private_sessions.write();
    core().private_generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}
#[uniffi::export]
pub fn lock_private_conversations() {
    let _apply = crate::sync::private_chat::apply_unsealed();
    let closed = {
        let _operations = core().mls_operations.iter().map(|lock| lock.lock()).collect::<Vec<_>>();
        let mut sessions = core().private_sessions.write();
        core().private_generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        core().private_lock_epoch.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let open = !sessions.is_empty();
        sessions.clear();
        open
    };
    if closed {
        crate::privacy::sessions_changed();
    }
    crate::staging::lock_private();
    // After the operation locks: sealing takes the configuration lock, which ranks before them.
    // Off the caller's thread, since Android locks on every pause. An unlock meanwhile is safe:
    // sealing skips open chats, and `open` skips chats a later lock closed.
    static QUEUED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if cfg!(test) {
        crate::hidden::seal_all();
    } else if !QUEUED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        core().spawn_blocking(|| {
            QUEUED.store(false, std::sync::atomic::Ordering::SeqCst);
            crate::hidden::seal_all();
        });
    }
}
fn undo_tombstone(conv: &[u8; 16], key: Option<[u8; 32]>, previous: Option<Vec<u8>>) {
    if !crate::privacy::is_private(conv) {
        return;
    }
    let Some(key) = key else { return };
    match crate::sync::private_chat::restore_live(&key, previous) {
        Ok(true) => return,
        Ok(false) => {},
        Err(error) => log::warn!("SYNC: failed removal could not restore the saved lock record: {error}"),
    }
    if let Err(error) = crate::sync::private_chat::changed_explicit(conv) {
        log::warn!("SYNC: failed removal could not restore the shared lock: {error}");
    }
}

#[uniffi::export]
pub fn remove_conversation_lock(conversation_id: Vec<u8>) -> Result<(), CoreError> {
    let _apply = crate::sync::private_chat::apply_lock();
    let conv = fixed::<16>(&conversation_id, "conversation id")?;
    crate::privacy::remove_lock_precheck(&conv)?;
    let key = crate::sync::private_chat::key_of(&conv);
    let previous = key.and_then(|key| crate::sync::private_chat::live_value(&key));
    if let Some(key) = key {
        // The removal is recorded first so a crash cannot leave the live record able to relock.
        crate::sync::private_chat::tombstone(&key)?;
    }
    if let Err(err) = crate::privacy::remove_lock(&conv) {
        undo_tombstone(&conv, key, previous);
        return Err(err.into());
    }
    settings_changed();
    Ok(())
}
#[uniffi::export]
pub fn private_conversation_ids() -> Result<Vec<Vec<u8>>, CoreError> {
    Ok(crate::privacy::ids_tx(&core().db.messages().lock())?
        .into_iter()
        .map(|c| c.to_vec())
        .collect())
}
/// Whether the chat's code is a 6-digit PIN, so the code screen can show a keypad while locked.
#[uniffi::export]
pub fn private_code_is_pin(conversation_id: Vec<u8>) -> bool {
    fixed::<16>(&conversation_id, "conversation id").is_ok_and(|conv| crate::privacy::uses_pin(&conv))
}
#[uniffi::export]
pub fn is_private_conversation_unlocked(conversation_id: Vec<u8>) -> bool {
    fixed::<16>(&conversation_id, "conversation id")
        .ok()
        .is_some_and(|c| core().private_sessions.read().contains_key(&c))
}
/// Scoped unread metadata for a code-unlocked chat. Global counts keep private chats excluded.
#[uniffi::export]
pub fn private_conversation_unread_count(conversation_id: Vec<u8>) -> Result<u32, CoreError> {
    let conv = fixed::<16>(&conversation_id, "conversation id")?;
    let conn = core().db.messages().lock();
    let sessions = core().private_sessions.read();
    if !crate::privacy::is_private_tx(&conn, &conv)? || !sessions.contains_key(&conv) {
        return Err(anyhow::anyhow!("Chat is locked").into());
    }
    let count = conn.query_row(
        "SELECT COUNT(*) FROM incoming_receipts r JOIN messages m ON m.id=r.message_id
         WHERE m.conversation_id=?1 AND r.is_read=0 AND m.deleted=0 AND m.system=0",
        [conv],
        |row| row.get::<_, u32>(0),
    ).map_err(anyhow::Error::from)?;
    Ok(count)
}
/// Deliberate privacy-settings entry for destructive reset. This exposes only current contact
/// identities, never a preview, historical metadata, or an unlocked history capability.
#[derive(Clone, PartialEq, uniffi::Record)]
pub struct PrivateResetOption {
    pub conversation_id: Vec<u8>,
    pub name: String,
    pub is_group: bool,
    /// A hidden chat is listed by its tag, never by name.
    pub tag: Option<HiddenTag>,
    /// Unix seconds; 0 for a lock made before this was recorded.
    pub locked_at: u64,
    /// Ask for the device's screen lock before resetting.
    pub needs_screen_lock: bool,
}
#[uniffi::export]
pub fn locked_conversation_reset_options() -> Result<Vec<PrivateResetOption>, CoreError> {
    use crate::data::conversation::{Conversation, KIND_GROUP};
    let ids = crate::privacy::ids_tx(&core().db.messages().lock())?;
    let row = |id: &[u8; 16]| -> Option<(u64, bool, bool)> {
        core().db.messages().lock()
            .query_row("SELECT locked_at,reset,reset_auth FROM private_conversations WHERE conversation_id=?1", [id],
                |r| Ok((r.get::<_, Option<u64>>(0)?.unwrap_or(0), r.get(1)?, r.get(2)?)))
            .ok()
    };
    Ok(ids.into_iter().filter_map(|id| {
        // A chat set to never reset is not offered at all.
        let (locked_at, allowed, needs_screen_lock) = row(&id)?;
        if !allowed { return None }
        if let Some(tag) = crate::hidden::tag(&id) {
            return Some(PrivateResetOption { conversation_id: id.to_vec(), name: String::new(), is_group: false, tag: Some(tag.into()), locked_at, needs_screen_lock });
        }
        let record = Conversation::get(&id)?;
        let is_group = record.kind == KIND_GROUP;
        let name = if is_group && !record.title.is_empty() {
            record.title
        } else {
            let mut names = Conversation::recipients(&id).iter()
                .map(crate::data::peer_name::resolve).collect::<Vec<_>>();
            names.sort();
            if names.is_empty() { if is_group { "Group".into() } else { "Contact".into() } }
            else { names.join(", ") }
        };
        Some(PrivateResetOption { conversation_id: id.to_vec(), name, is_group, tag: None, locked_at, needs_screen_lock })
    }).collect())
}
#[uniffi::export]
pub fn reset_private_conversation(conversation_id: Vec<u8>) -> Result<(), CoreError> {
    reset(conversation_id, None)
}

/// The lock or its reset policy may have changed during the system prompt.
pub fn reset_private_conversation_checked(expected: PrivateResetOption, verified: bool) -> Result<(), CoreError> {
    if expected.needs_screen_lock && !verified {
        return Err(anyhow::anyhow!("Verification required").into());
    }
    reset(expected.conversation_id.clone(), Some(expected))
}

fn reset(conversation_id: Vec<u8>, expected: Option<PrivateResetOption>) -> Result<(), CoreError> {
    let _apply = crate::sync::private_chat::apply_lock();
    let conv = fixed::<16>(&conversation_id, "conversation id")?;
    let _configuration = core().private_configuration.lock();
    // Validate before touching transport state: this command cannot reset an ordinary chat.
    if !crate::privacy::is_private(&conv) {
        return Err(anyhow::anyhow!("Chat is not locked").into());
    }
    if expected.is_some() && !locked_conversation_reset_options()?.iter().any(|it| Some(it) == expected.as_ref()) {
        return Err(CoreError::Refused { msg: "This lock changed. Review it again before resetting.".into() });
    }
    if lock_settings(conversation_id.clone()).is_none_or(|s| !s.policy.reset_allowed) {
        return Err(anyhow::anyhow!("This chat can't be reset").into());
    }
    let sync_key = crate::sync::private_chat::key_of(&conv);
    let origin = crate::sync::this_device();
    let outcome: anyhow::Result<()> = (|| {
    let _operations = core().mls_operations.iter().map(|lock| lock.lock()).collect::<Vec<_>>();
    let closed = {
        let mut sessions = core().private_sessions.write();
        core().private_generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        core().private_lock_epoch.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        sessions.remove(&conv).is_some()
    };
    if closed {
        crate::privacy::sessions_changed();
    }
    // A hidden person goes with the code: seal any restored rows so the reset discards them.
    let hidden = crate::hidden::is_hidden(&conv);
    if hidden {
        crate::hidden::seal_held(&conv)?;
    }
    {
        let mls = core().db.mls();
        let mut mls = mls.lock();
        let groups = crate::db::all(
            &mls,
            "SELECT group_id FROM mls_private_conversations WHERE conversation_id=?1",
            [conv],
            |r| r.get::<_, [u8; 32]>(0),
        )
        .map_err(anyhow::Error::from)?;
        let tx = mls.transaction().map_err(anyhow::Error::from)?;
        for gid in groups {
            crate::mls::privacy::clear_private_group_tx(&tx, &gid)?;
        }
        tx.commit().map_err(anyhow::Error::from)?;
    }
    let mut conn = core().db.messages().lock();
    let tx = conn.transaction().map_err(anyhow::Error::from)?;
    if !crate::privacy::is_private_tx(&tx, &conv)? {
        return Err(anyhow::anyhow!("Chat is not locked"));
    }
    let orphaned = crate::data::conversation::Conversation::clear_history_tx(&tx, &conv)?;
    let private_files = crate::private_files::clear_conversation_tx(&tx, &conv)?;
    let is_group = crate::data::conversation::Conversation::get_tx(&tx, &conv)
        .is_some_and(|c| c.kind == crate::data::conversation::KIND_GROUP);
    // Group identity and roster are the equivalent of keeping a direct contact. They are
    // required to authenticate a fresh member-owned KeyPackage recovery, never old traffic.
    if hidden {
        tx.execute("DELETE FROM conversations WHERE id=?1", [conv]).map_err(anyhow::Error::from)?;
    } else if !is_group {
        tx.execute("UPDATE conversations SET mls_group_id=NULL WHERE id=?1", [conv])
            .map_err(anyhow::Error::from)?;
    }
    tx.execute("DELETE FROM group_pictures WHERE conversation_id=?1", [conv])
        .map_err(anyhow::Error::from)?;
    tx.execute("DELETE FROM app_prefs WHERE key=?1", [format!("group_pending:{}", hex::encode(conv))])
        .map_err(anyhow::Error::from)?;
    tx.execute("DELETE FROM private_conversations WHERE conversation_id=?1", [conv])
        .map_err(anyhow::Error::from)?;
    tx.execute("DELETE FROM app_prefs WHERE key=?1", [crate::hidden::extras_marker(&conv)])
        .map_err(anyhow::Error::from)?;
    let tombstone = match sync_key {
        Some(key) => crate::sync::private_chat::tombstone_tx(&tx, &key, origin)?,
        None => None,
    };
    tx.commit().map_err(anyhow::Error::from)?;
    crate::sync::private_chat::queue_tombstone(tombstone);
    crate::data::media::unlink_orphaned(core(), &conn, &orphaned);
    for path in private_files { let _ = std::fs::remove_file(path); }
    drop(conn);
    crate::data::peer_avatar::notify_changed();
    crate::staging::lock_private();
    // A reset has no decryption fallback. Recovery is available only through another current
    // member carrying our signed refresh onto the same anchored group's authenticated history.
    if is_group && let Some(gid) = crate::data::conversation::Conversation::group_of(&conv) {
        crate::groups::member_requests::refreshed(&gid)?;
        if crate::groups::member_requests::known_anchor(&gid).is_some()
            && crate::data::identity::Identity::local_ipk().is_some()
        {
            crate::groups::member_requests::refresh(conv)?;
        }
    }
    settings_changed();
    Ok(())
    })();
    outcome.map_err(Into::into)
}

#[derive(uniffi::Record)]
pub struct LockPolicy {
    /// 0 locks as soon as the app is left.
    pub auto_lock_secs: u32,
    /// A generic "New message" while locked; the alert never names the chat.
    pub notify: bool,
    /// Calls ring with no name while locked.
    pub ring: bool,
    pub screenshots: bool,
    pub reset_allowed: bool,
    /// The client asks for the device's screen lock before a reset.
    pub reset_auth: bool,
}
#[derive(uniffi::Record)]
pub struct LockSettings {
    pub policy: LockPolicy,
    pub pin: bool,
    pub fingerprint: bool,
    pub hidden: bool,
}
/// Readable while locked: the gate, notifications and calls need it before the code.
#[uniffi::export]
pub fn lock_settings(conversation_id: Vec<u8>) -> Option<LockSettings> {
    let conv = fixed::<16>(&conversation_id, "conversation id").ok()?;
    core().db.messages().lock().query_row(
        "SELECT auto_lock,notify,ring,screenshots,reset,reset_auth,pin,unlock_key IS NOT NULL,hidden
         FROM private_conversations WHERE conversation_id=?1",
        [conv],
        |r| Ok(LockSettings {
            policy: LockPolicy {
                auto_lock_secs: r.get(0)?, notify: r.get(1)?, ring: r.get(2)?, screenshots: r.get(3)?,
                reset_allowed: r.get(4)?, reset_auth: r.get(5)?,
            },
            pin: r.get(6)?, fingerprint: r.get(7)?, hidden: r.get(8)?,
        }),
    ).ok()
}
fn require_open(conv: &[u8; 16]) -> Result<(), CoreError> {
    if !core().private_sessions.read().contains_key(conv) {
        return Err(anyhow::anyhow!("Chat is locked").into());
    }
    Ok(())
}
pub(crate) fn settings_changed() {
    if let Some(events) = core().events.get() {
        events.on_db_changed(vec!["private_conversations".into()]);
    }
}
#[uniffi::export]
pub fn set_lock_policy(conversation_id: Vec<u8>, policy: LockPolicy) -> Result<(), CoreError> {
    let _configuration = core().private_configuration.lock();
    let conv = fixed::<16>(&conversation_id, "conversation id")?;
    require_open(&conv)?;
    core().db.messages().lock().execute(
        "UPDATE private_conversations SET auto_lock=?2,notify=?3,ring=?4,screenshots=?5,reset=?6,reset_auth=?7 WHERE conversation_id=?1",
        rusqlite::params![conv, policy.auto_lock_secs, policy.notify, policy.ring, policy.screenshots, policy.reset_allowed, policy.reset_auth],
    ).map_err(anyhow::Error::from)?;
    settings_changed();
    Ok(())
}
#[uniffi::export]
pub fn change_private_code(conversation_id: Vec<u8>, code: String) -> Result<(), CoreError> {
    let _apply = crate::sync::private_chat::apply_lock();
    let code = Zeroizing::new(code);
    let conv = fixed::<16>(&conversation_id, "conversation id")?;
    crate::privacy::change_code(&conv, &code)?;
    if let Err(err) = crate::sync::private_chat::changed_explicit(&conv) {
        log::warn!("SYNC: changed private code was not shared: {err}");
    }
    settings_changed();
    Ok(())
}
#[uniffi::export]
pub fn private_code_opens(conversation_id: Vec<u8>, code: String) -> Result<bool, CoreError> {
    let code = Zeroizing::new(code);
    let conv = fixed::<16>(&conversation_id, "conversation id")?;
    Ok(crate::privacy::code_opens(&conv, &code)?)
}
/// Turning fingerprint unlock on needs the open chat; turning it off never does.
#[uniffi::export]
pub fn set_private_unlock_key(conversation_id: Vec<u8>, sealed: Option<Vec<u8>>) -> Result<(), CoreError> {
    let conv = fixed::<16>(&conversation_id, "conversation id")?;
    if sealed.is_some() {
        require_open(&conv)?;
    }
    core().db.messages().lock()
        .execute("UPDATE private_conversations SET unlock_key=?2 WHERE conversation_id=?1", rusqlite::params![conv, sealed])
        .map_err(anyhow::Error::from)?;
    settings_changed();
    Ok(())
}
#[uniffi::export]
pub fn private_unlock_key(conversation_id: Vec<u8>) -> Option<Vec<u8>> {
    let conv = fixed::<16>(&conversation_id, "conversation id").ok()?;
    core().db.messages().lock()
        .query_row("SELECT unlock_key FROM private_conversations WHERE conversation_id=?1", [conv], |r| r.get(0))
        .ok().flatten()
}
/// Arrivals waiting behind codes of chats that alert while locked. They are still sealed, so a
/// receipt counts the same as a message.
#[uniffi::export]
pub fn locked_arrivals() -> u32 {
    let convs: Vec<[u8; 16]> = crate::db::all(
        &core().db.messages().lock(),
        "SELECT conversation_id FROM private_conversations WHERE notify=1",
        [],
        |r| r.get(0),
    ).unwrap_or_default();
    let closed: Vec<_> = {
        let open = core().private_sessions.read();
        convs.into_iter().filter(|c| !open.contains_key(c)).collect()
    };
    let mls = core().db.mls();
    let mls = mls.lock();
    closed.iter().map(|c| {
        mls.query_row(
            "SELECT count(*) FROM mls_private_inbox i JOIN mls_private_conversations p ON p.group_id=i.group_id
             WHERE p.conversation_id=?1",
            [c],
            |r| r.get::<_, u32>(0),
        ).unwrap_or(0)
    }).sum()
}
