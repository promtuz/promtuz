//! Local private history. Only the HPKE public key survives locking, allowing new arrivals to
//! be sealed without keeping a key capable of reading old history.
use crate::state::core;
use anyhow::{Result, anyhow, ensure};
use chacha20poly1305::{
    XChaCha20Poly1305, XNonce,
    aead::{Aead, KeyInit, Payload},
};
use hpke_rs::{HpkePrivateKey, HpkePublicKey};
use rusqlite::{Connection, OptionalExtension};
use zeroize::Zeroizing;

pub(crate) mod files;
pub(crate) mod hidden;
pub(crate) mod sync;
pub(crate) mod transport;
const PREFIX: &str = "pz-private-v1:";
const DOMAIN: &[u8] = b"promtuz-private-history-v1";
const SALT_PREF: &str = "private_salt";

fn random<const N: usize>() -> [u8; N] {
    rand::random()
}
fn derive(code: &str, salt: &[u8]) -> Result<Zeroizing<[u8; 32]>> {
    let mut key = Zeroizing::new([0; 32]);
    let params =
        argon2::Params::new(64 * 1024, 3, 1, Some(32)).map_err(|_| anyhow!("key parameters"))?;
    argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
        .hash_password_into(code.as_bytes(), salt, key.as_mut())
        .map_err(|_| anyhow!("key derivation failed"))?;
    Ok(key)
}
pub(crate) fn is_private_tx(conn: &Connection, conv: &[u8; 16]) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM private_conversations WHERE conversation_id=?1)",
        [conv],
        |r| r.get(0),
    )?)
}
pub(crate) fn is_private(conv: &[u8; 16]) -> bool {
    is_private_tx(&core().db.messages().lock(), conv).unwrap_or(true)
}
pub(crate) fn require_access(conv: &[u8; 16]) -> Result<crate::locked::sync::GateRead> {
    if !is_private(conv) {
        return Ok(crate::locked::sync::GateRead::idle());
    }
    let gate = crate::locked::sync::gate_read();
    ensure!(core().private_sessions.read().contains_key(conv), "Chat is locked");
    Ok(gate)
}
pub(crate) fn seal_bytes_tx(conn: &Connection, conv: &[u8; 16], bytes: &[u8]) -> Result<Vec<u8>> {
    let public: Option<Vec<u8>> = conn
        .query_row(
            "SELECT public_key FROM private_conversations WHERE conversation_id=?1",
            [conv],
            |r| r.get(0),
        )
        .optional()?;
    let Some(public) = public else { return Ok(bytes.to_vec()) };
    seal_with_public(conv, &public, bytes)
}
pub(crate) fn seal_with_public(conv: &[u8; 16], public: &[u8], bytes: &[u8]) -> Result<Vec<u8>> {
    let (enc, cipher) = crate::people::card::hpke()
        .seal(&HpkePublicKey::new(public.to_vec()), DOMAIN, conv, bytes, None, None, None)
        .map_err(|_| anyhow!("private encryption failed"))?;
    Ok([PREFIX.as_bytes(), &postcard::to_allocvec(&(enc, cipher))?].concat())
}
pub(crate) fn open_bytes(conv: &[u8; 16], bytes: &[u8]) -> Result<Vec<u8>> {
    let cipher = bytes
        .strip_prefix(PREFIX.as_bytes())
        .ok_or_else(|| anyhow!("invalid private ciphertext"))?;
    let sessions = core().private_sessions.read();
    let key = sessions.get(conv).ok_or_else(|| anyhow!("Chat is locked"))?;
    let (enc, cipher): (Vec<u8>, Vec<u8>) = postcard::from_bytes(cipher)?;
    crate::people::card::hpke()
        .open(&enc, &HpkePrivateKey::new(key.to_vec()), DOMAIN, conv, &cipher, None, None, None)
        .map_err(|_| anyhow!("private decryption failed"))
}
pub(crate) fn open_if_sealed(conv: &[u8; 16], bytes: &[u8]) -> Result<Vec<u8>> {
    if bytes.starts_with(PREFIX.as_bytes()) { open_bytes(conv, bytes) } else { Ok(bytes.to_vec()) }
}
pub(crate) fn seal_tx(conn: &Connection, conv: &[u8; 16], content: &str) -> Result<String> {
    if !is_private_tx(conn, conv)? {
        return Ok(content.into());
    }
    Ok(format!("{PREFIX}{}", hex::encode(seal_bytes_tx(conn, conv, content.as_bytes())?)))
}
pub(crate) fn open_content(conv: &[u8; 16], content: &str) -> Result<String> {
    let cipher = content
        .strip_prefix(PREFIX)
        .ok_or_else(|| anyhow!("invalid private message ciphertext"))?;
    Ok(String::from_utf8(open_bytes(conv, &hex::decode(cipher)?)?)?)
}
pub(crate) fn open_text_if_sealed(conv: &[u8; 16], text: String) -> Result<String> {
    if text.starts_with(PREFIX) { open_content(conv, &text) } else { Ok(text) }
}
pub(crate) fn ids_tx(conn: &Connection) -> Result<Vec<[u8; 16]>> {
    Ok(crate::db::all(conn, "SELECT conversation_id FROM private_conversations", [], |r| r.get(0))?)
}
pub(crate) fn lock(conv: &[u8; 16], code: &str) -> Result<()> {
    lock_with(conv, code, false)
}
/// Locks and leaves the chat open as if its code had just been entered.
pub(crate) fn lock_open(conv: &[u8; 16], code: &str) -> Result<()> {
    lock_with(conv, code, true)
}
fn lock_with(conv: &[u8; 16], code: &str, open: bool) -> Result<()> {
    let _apply = crate::locked::sync::apply_lock();
    let _configuration = core().private_configuration.lock();
    let group = crate::chats::conversation::Conversation::group_of(conv);
    let _operation = group.as_ref().map(|gid| crate::mls::recovery::operation_lock(gid).lock());
    ensure!(valid(code), "Use a code with at least 6 characters");
    // One exact trigger identifies one chat. Trying the code against every wrapped key, rather
    // than storing a fast verifier, keeps Argon2's resistance to offline guessing.
    let mut keys = Derived::new();
    ensure!(search(code, &mut keys)?.is_none(), "That code already opens another chat");
    let pair = crate::people::card::hpke()
        .generate_key_pair()
        .map_err(|_| anyhow!("private key generation failed"))?;
    let salt = shared_salt()?;
    let key = keys.get(code, &salt)?;
    let me = crate::account::identity::Identity::local_ipk();
    let hidden = crate::account::identity::hidden_key().ok();
    let sync_key = {
        let conn = core().db.messages().lock();
        crate::locked::sync::key_for_conversation_tx_with(&conn, conv, me, hidden.as_deref())
    };
    let wrap_aad: Vec<u8> = sync_key.map_or_else(|| conv.to_vec(), |k| k.to_vec());
    let wrapped = wrap(&key, &wrap_aad, pair.private_key().as_slice())?;
    store_lock(conv, &LockSpec {
        wrap_aad: &wrap_aad,
        salt: &salt,
        public: pair.public_key().as_slice(),
        wrapped: &wrapped,
        pin: is_pin(code),
        locked_at: common::utils::now_secs(),
        hidden: false,
        tag: None,
        marker: None,
        sync_key: sync_key.as_ref(),
    })?;
    if open {
        core().private_sessions.write().insert(*conv, Zeroizing::new(pair.private_key().as_slice().to_vec()));
        sessions_changed();
    }
    if let Some(gid) = group {
        crate::locked::transport::install(
            &gid,
            conv,
            pair.public_key().as_slice(),
            &salt,
            &wrapped,
        )?;
    }
    Ok(())
}

pub(crate) struct LockSpec<'a> {
    pub(crate) wrap_aad: &'a [u8],
    pub(crate) salt: &'a [u8],
    pub(crate) public: &'a [u8],
    pub(crate) wrapped: &'a [u8],
    pub(crate) pin: bool,
    pub(crate) locked_at: u64,
    pub(crate) hidden: bool,
    pub(crate) tag: Option<&'a str>,
    pub(crate) marker: Option<&'a [u8]>,
    pub(crate) sync_key: Option<&'a [u8; 32]>,
}

/// Inserts the lock row and seals everything the chat already holds under `spec.public`.
fn store_lock(conv: &[u8; 16], spec: &LockSpec<'_>) -> Result<()> {
    ensure!(spec.public.len() == 32, "invalid private key record");
    ensure!((16..=64).contains(&spec.wrap_aad.len()), "invalid private key record");
    ensure!((40..=256).contains(&spec.wrapped.len()), "invalid private key record");
    ensure!(spec.salt.len() <= 64, "invalid private key record");
    ensure!(spec.marker.is_none_or(|m| m.len() == 32), "invalid private key record");
    let mut conn = core().db.messages().lock();
    ensure!(!is_private_tx(&conn, conv)?, "Chat is already locked");
    ensure!(
        conn.query_row("SELECT EXISTS(SELECT 1 FROM conversations WHERE id=?1)", [conv], |r| r
            .get::<_, bool>(
            0
        ))?,
        "Chat not found"
    );
    let tx = conn.transaction()?;
    tx.execute(
        "INSERT INTO private_conversations(conversation_id,salt,public_key,wrapped_key,pin,locked_at,hidden,tag,marker,sync_key,wrap_aad)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
        rusqlite::params![
            conv,
            spec.salt,
            spec.public,
            spec.wrapped,
            spec.pin,
            spec.locked_at,
            spec.hidden,
            spec.tag,
            spec.marker,
            spec.sync_key.map(|k| k.as_slice()),
            spec.wrap_aad,
        ],
    )?;
    let messages: Vec<(String, String, Option<String>)> = crate::db::all(
        &tx,
        "SELECT id,content,forwarded_from FROM messages WHERE conversation_id=?1",
        [conv],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    for (id, plain, from) in messages {
        let from = from.map(|f| seal_tx(&tx, conv, &f)).transpose()?;
        tx.execute(
            "UPDATE messages SET content=?2,forwarded_from=?3 WHERE id=?1",
            (&id, seal_tx(&tx, conv, &plain)?, from),
        )?;
    }
    crate::chats::draft::remove_tx(&tx, conv)?;
    crate::chats::media::privatize_tx(&tx, conv)?;
    crate::transfer::sharing::privatize_tx(&tx, conv)?;
    crate::groups::picture::privatize_tx(&tx, conv)?;
    if let Some(pending) = crate::db::app_prefs::get_tx(&tx, &format!("group_pending:{}", hex::encode(conv))) {
        crate::db::app_prefs::set_tx(&tx, &format!("group_pending:{}", hex::encode(conv)), &seal_tx(&tx, conv, &pending)?)?;
    }
    let reactions = crate::db::all(
        &tx,
        "SELECT * FROM reactions WHERE conversation_id=?1",
        [conv],
        crate::db::messages::ReactionRow::from_row,
    )?;
    for r in reactions {
        crate::chats::reaction::private_apply_tx(
            &tx,
            conv,
            &r.dispatch_id,
            &r.reactor,
            &r.emoji,
            true,
            r.timestamp,
        )?;
    }
    tx.execute("DELETE FROM reactions WHERE conversation_id=?1", [conv])?;
    tx.execute("UPDATE conversations SET pinned=0 WHERE id=?1", [conv])?;
    tx.commit()?;
    crate::locked::files::cleanup_plaintext_tx(&conn)?;
    // secure_delete clears freed cells; checkpoint + VACUUM rewrites old live database pages.
    conn.execute_batch(
        "PRAGMA wal_checkpoint(TRUNCATE); VACUUM; PRAGMA wal_checkpoint(TRUNCATE);",
    )?;
    drop(conn);
    crate::people::avatar::notify_changed();
    Ok(())
}

/// Applies a lock made on another of our devices: our copy of the chat is sealed under the same
/// public key, so the code opens it here too.
pub(crate) fn lock_from_record(conv: &[u8; 16], spec: &LockSpec<'_>) -> Result<()> {
    let _configuration = core().private_configuration.lock();
    let group = crate::chats::conversation::Conversation::group_of(conv);
    let _operation = group.as_ref().map(|gid| crate::mls::recovery::operation_lock(gid).lock());
    store_lock(conv, spec)?;
    if spec.hidden {
        crate::locked::hidden::seal_held(conv)?;
    }
    if let Some(gid) = group {
        crate::locked::transport::install(&gid, conv, spec.public, spec.salt, spec.wrapped)?;
    }
    Ok(())
}

/// Rewraps or relabels a lock whose public key is already ours (the code moved on another device).
pub(crate) fn update_lock_meta(conv: &[u8; 16], spec: &LockSpec<'_>) -> Result<()> {
    let &LockSpec { wrap_aad, salt, public, wrapped, pin, locked_at, sync_key, .. } = spec;
    let _configuration = core().private_configuration.lock();
    let group = crate::chats::conversation::Conversation::group_of(conv);
    let _operation = group.as_ref().map(|g| crate::mls::recovery::operation_lock(g).lock());
    ensure!(public.len() == 32, "invalid private key record");
    ensure!((16..=64).contains(&wrap_aad.len()), "invalid private key record");
    ensure!((40..=256).contains(&wrapped.len()), "invalid private key record");
    ensure!(salt.len() <= 64, "invalid private key record");
    let conn = core().db.messages().lock();
    let stored: Option<(Vec<u8>, Vec<u8>)> = conn
        .query_row(
            "SELECT public_key,wrapped_key FROM private_conversations WHERE conversation_id=?1",
            [conv],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((stored_public, stored_wrapped)) = stored else { return Err(anyhow!("Chat is not locked")) };
    ensure!(stored_public == public, "private key differs");
    let sql = if stored_wrapped == wrapped {
        "UPDATE private_conversations SET salt=?2,wrapped_key=?3,pin=?4,locked_at=?5,sync_key=?6,wrap_aad=?7 WHERE conversation_id=?1"
    } else {
        "UPDATE private_conversations SET salt=?2,wrapped_key=?3,pin=?4,locked_at=?5,sync_key=?6,wrap_aad=?7,unlock_key=NULL WHERE conversation_id=?1"
    };
    let changed = conn.execute(sql, rusqlite::params![conv, salt, wrapped, pin, locked_at, sync_key.map(|k| k.as_slice()), wrap_aad])?;
    ensure!(changed == 1, "Chat is not locked");
    drop(conn);
    core().db.mls().lock().execute(
        "UPDATE mls_private_conversations SET salt=?2,wrapped_key=?3 WHERE conversation_id=?1",
        rusqlite::params![conv, salt, wrapped],
    )?;
    Ok(())
}

pub(crate) fn remove_lock_precheck(conv: &[u8; 16]) -> Result<()> {
    ensure!(is_private(conv), "Chat is not locked");
    ensure!(core().private_sessions.read().contains_key(conv), "Chat is locked");
    let conn = core().db.messages().lock();
    ensure!(
        !conn.query_row(
            "SELECT hidden=1 AND vault IS NOT NULL FROM private_conversations WHERE conversation_id=?1",
            [conv],
            |r| r.get::<_, bool>(0),
        )?,
        "Chat is locked"
    );
    ensure!(
        !conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM private_files WHERE conversation_id=?1 AND complete=0)",
            [conv],
            |r| r.get::<_, bool>(0),
        )?,
        "Wait for downloads in this chat to finish"
    );
    Ok(())
}

/// Turns a lock off for good: unseals everything `lock` sealed, using the open session's key.
pub(crate) fn remove_lock(conv: &[u8; 16]) -> Result<()> {
    let _apply = crate::locked::sync::apply_lock();
    let _configuration = core().private_configuration.lock();
    let group = crate::chats::conversation::Conversation::group_of(conv);
    let _operation = group.as_ref().map(|gid| crate::mls::recovery::operation_lock(gid).lock());
    remove_lock_precheck(conv)?;
    // Transport first: a vault row left behind on failure still opens it, and startup repair
    // reseals it. The reverse order could strand sealed transport with no row able to open it.
    if let Some(gid) = &group {
        crate::locked::transport::uninstall(gid)?;
    }
    let encrypted = crate::locked::files::publish_conversation(conv)?;
    let mut conn = core().db.messages().lock();
    let tx = conn.transaction()?;
    let open = |v: String| if v.starts_with(PREFIX) { open_content(conv, &v) } else { Ok(v) };
    let messages = crate::db::all(&tx, "SELECT id,content,forwarded_from FROM messages WHERE conversation_id=?1", [conv],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?)))?
        .into_iter()
        .map(|(id, content, from)| Ok((id, open(content)?, from.map(open).transpose()?)))
        .collect::<Result<Vec<_>>>()?;
    let media = crate::chats::media::snapshot_tx(&tx, conv)?;
    let grants = crate::transfer::sharing::snapshot_tx(&tx, conv)?;
    let reactions = crate::chats::reaction::private_rows_tx(&tx, conv)?;
    let picture: Option<Vec<u8>> = tx
        .query_row("SELECT avif FROM group_pictures WHERE conversation_id=?1", [conv], |r| r.get::<_, Option<Vec<u8>>>(0))
        .optional()?
        .flatten()
        .map(|photo| open_if_sealed(conv, &photo))
        .transpose()?;
    let pending_key = format!("group_pending:{}", hex::encode(conv));
    let pending = crate::db::app_prefs::get_tx(&tx, &pending_key)
        .map(|value| if value.starts_with(PREFIX) { open_content(conv, &value) } else { Ok(value) })
        .transpose()?;
    tx.execute("DELETE FROM private_conversations WHERE conversation_id=?1", [conv])?;
    for (id, content, from) in messages {
        tx.execute("UPDATE messages SET content=?2,forwarded_from=?3 WHERE id=?1", (&id, &content, from))?;
    }
    crate::chats::media::restore_tx(&tx, conv, media)?;
    crate::transfer::sharing::restore_tx(&tx, &grants)?;
    if let Some(photo) = picture {
        tx.execute("UPDATE group_pictures SET avif=?2 WHERE conversation_id=?1", rusqlite::params![conv, photo])?;
    }
    if let Some(pending) = pending {
        crate::db::app_prefs::set_tx(&tx, &pending_key, &pending)?;
    }
    for r in reactions {
        tx.execute(
            "INSERT OR REPLACE INTO reactions (conversation_id, dispatch_id, reactor, emoji, timestamp) VALUES (?1, ?2, ?3, ?4, ?5)",
            (conv.as_slice(), &r.dispatch_id, r.reactor.as_slice(), &r.emoji, r.timestamp),
        )?;
    }
    tx.execute("DELETE FROM private_reactions WHERE conversation_id=?1", [conv])?;
    crate::locked::files::clear_conversation_tx(&tx, conv)?;
    tx.commit()?;
    drop(conn);
    for path in encrypted {
        let _ = std::fs::remove_file(path);
    }
    let closed = core().private_sessions.write().remove(conv).is_some();
    if closed {
        core().private_generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        sessions_changed();
    }
    crate::people::avatar::notify_changed();
    Ok(())
}

/// Rewraps the open chat's key under a new code. A biometric copy of the old code is dropped.
pub(crate) fn change_code(conv: &[u8; 16], code: &str) -> Result<()> {
    let _apply = crate::locked::sync::apply_lock();
    let _configuration = core().private_configuration.lock();
    ensure!(valid(code), "Use a code with at least 6 characters");
    let private = core().private_sessions.read().get(conv).cloned().ok_or_else(|| anyhow!("Chat is locked"))?;
    let mut keys = Derived::new();
    if let Some((other, _, _)) = search(code, &mut keys)? {
        ensure!(other == *conv, "That code already opens another chat");
    }
    let salt = shared_salt()?;
    let key = keys.get(code, &salt)?;
    let aad: Vec<u8> = {
        let conn = core().db.messages().lock();
        conn.query_row("SELECT sync_key,wrap_aad FROM private_conversations WHERE conversation_id=?1", [conv], |r| {
            Ok((r.get::<_, Option<Vec<u8>>>(0)?, r.get::<_, Option<Vec<u8>>>(1)?))
        })
        .optional()?
        .map_or_else(
            || conv.to_vec(),
            |(sync_key, stored)| sync_key.filter(|k| k.len() == 32).or(stored).unwrap_or_else(|| conv.to_vec()),
        )
    };
    let wrapped = wrap(&key, &aad, &private)?;
    let changed = core().db.messages().lock().execute(
        "UPDATE private_conversations SET salt=?2,wrapped_key=?3,pin=?4,unlock_key=NULL,wrap_aad=?5 WHERE conversation_id=?1",
        rusqlite::params![conv, salt, wrapped, is_pin(code), &aad],
    )?;
    ensure!(changed == 1, "Chat is not locked");
    core().db.mls().lock().execute(
        "UPDATE mls_private_conversations SET salt=?2,wrapped_key=?3 WHERE conversation_id=?1",
        rusqlite::params![conv, salt, wrapped],
    )?;
    Ok(())
}
/// Whether `code` is this chat's code, without opening anything.
pub(crate) fn code_opens(conv: &[u8; 16], code: &str) -> Result<bool> {
    if !valid(code) {
        return Ok(false);
    }
    let row = core().db.messages().lock()
        .query_row("SELECT salt,wrapped_key,wrap_aad FROM private_conversations WHERE conversation_id=?1", [conv], |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?, r.get::<_, Option<Vec<u8>>>(2)?)))
        .optional()?;
    let Some((salt, wrapped, aad)) = row else { return Ok(false) };
    ensure!(wrapped.len() >= 40, "invalid private key record");
    let key = derive(code, &salt)?;
    Ok(aes_for(aad.as_deref(), conv).into_iter().any(|aad| {
        XChaCha20Poly1305::new((&*key).into())
            .decrypt(&XNonce::try_from(&wrapped[..24]).expect("24-byte nonce"), Payload { msg: &wrapped[24..], aad: &aad })
            .is_ok()
    }))
}

#[cfg(test)]
pub(crate) fn unlock(code: &str) -> Result<Option<[u8; 16]>> {
    unlock_at(code, core().private_generation.load(std::sync::atomic::Ordering::SeqCst))
}
/// `generation` is read by the caller before it decides to unlock, so a lock in between cancels.
pub(crate) fn unlock_at(code: &str, generation: u64) -> Result<Option<[u8; 16]>> {
    unlock_target(code, None, generation)
}
/// Unlocks only `conv`, so a code another locked chat shares cannot open the wrong one.
pub(crate) fn unlock_conv_at(conv: &[u8; 16], code: &str, generation: u64) -> Result<Option<[u8; 16]>> {
    unlock_target(code, Some(*conv), generation)
}
fn unlock_target(code: &str, target: Option<[u8; 16]>, generation: u64) -> Result<Option<[u8; 16]>> {
    let _apply = crate::locked::sync::apply_lock();
    repair_transport()?;
    if !valid(code) {
        return Ok(None);
    }
    let mut keys = Derived::new();
    let Some((conv, private, salt)) = search_target(code, target, &mut keys)? else { return Ok(None) };
    {
        let mut sessions = core().private_sessions.write();
        ensure!(
            generation == core().private_generation.load(std::sync::atomic::Ordering::SeqCst),
            "Unlock cancelled"
        );
        sessions.insert(conv, Zeroizing::new(private.to_vec()));
    }
    sessions_changed();
    if let Err(error) = crate::locked::hidden::open(&conv) {
        core().private_sessions.write().remove(&conv);
        core().private_generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Err(cleanup) = crate::locked::hidden::seal_held_forced(&conv) {
            log::warn!("HIDDEN: could not reseal after a failed unlock: {cleanup:#}");
        }
        sessions_changed();
        return Err(error);
    }
    let key = crate::locked::sync::key_of(&conv);
    let aad: Vec<u8> = key.map_or_else(|| conv.to_vec(), |key| key.to_vec());
    // A synced record owns the wrapped key; reconciling pending changes comes first. Rewrapping
    // locally is only an unshared lock moving onto this device's shared salt.
    let known = key.is_some_and(|key| crate::locked::sync::has_entry(&key));
    if !known
        && let Err(error) = rewrap(&conv, &private, &salt, code, &mut keys, &aad)
    {
        log::warn!("PRIVATE: key stays under its own salt: {error:#}");
    }
    crate::locked::sync::after_unlock(&conv);
    // A lock that lost a code race is rekeyed from this open session, which then has no key for
    // the winning code; report it locked so the gate asks for that code.
    let open = core().private_sessions.read().contains_key(&conv);
    if !open && is_private(&conv) {
        return Err(anyhow!("Chat code changed"));
    }
    Ok(Some(conv))
}
/// Lists showing what an open chat reveals reload when one opens or closes.
pub(crate) fn sessions_changed() {
    if let Some(events) = core().events.get() {
        events.on_db_changed(vec!["private_sessions".into()]);
    }
}
fn valid(code: &str) -> bool {
    code.chars().count() >= 6 && code.len() <= 256
}
pub(crate) fn is_pin(code: &str) -> bool {
    code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit())
}
pub(crate) fn uses_pin(conv: &[u8; 16]) -> bool {
    core()
        .db
        .messages()
        .lock()
        .query_row("SELECT pin FROM private_conversations WHERE conversation_id=?1", [conv], |r| r.get(0))
        .unwrap_or(false)
}
/// One Argon2 run per distinct salt per attempt. New locks share the device salt, so an attempt
/// costs one derivation however many chats are locked.
struct Derived(Vec<(Vec<u8>, Zeroizing<[u8; 32]>)>);
impl Derived {
    fn new() -> Self {
        Self(Vec::new())
    }
    fn get(&mut self, code: &str, salt: &[u8]) -> Result<Zeroizing<[u8; 32]>> {
        if let Some((_, key)) = self.0.iter().find(|(s, _)| s == salt) {
            return Ok(key.clone());
        }
        let key = derive(code, salt)?;
        self.0.push((salt.to_vec(), key.clone()));
        Ok(key)
    }
}
fn shared_salt() -> Result<Vec<u8>> {
    let conn = core().db.messages().lock();
    if let Some(salt) = crate::db::app_prefs::get_tx(&conn, SALT_PREF).and_then(|h| hex::decode(h).ok())
        && salt.len() == 16
    {
        return Ok(salt);
    }
    let salt = random::<16>();
    crate::db::app_prefs::set_tx(&conn, SALT_PREF, &hex::encode(salt))?;
    Ok(salt.to_vec())
}
fn aes_for(row_aad: Option<&[u8]>, conv: &[u8; 16]) -> Vec<Vec<u8>> {
    match row_aad {
        Some(aad) => vec![aad.to_vec()],
        None => vec![conv.to_vec()],
    }
}

type WrappedRow = ([u8; 16], Vec<u8>, Vec<u8>, Option<Vec<u8>>);
type Opened = ([u8; 16], Zeroizing<Vec<u8>>, Vec<u8>);
fn search(code: &str, keys: &mut Derived) -> Result<Option<Opened>> {
    search_target(code, None, keys)
}
fn search_target(
    code: &str, target: Option<[u8; 16]>, keys: &mut Derived,
) -> Result<Option<Opened>> {
    let rows: Vec<WrappedRow> = match target {
        Some(conv) => crate::db::all(
            &core().db.messages().lock(),
            "SELECT conversation_id,salt,wrapped_key,wrap_aad FROM private_conversations WHERE conversation_id=?1",
            [conv.as_slice()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?,
        None => crate::db::all(
            &core().db.messages().lock(),
            "SELECT conversation_id,salt,wrapped_key,wrap_aad FROM private_conversations",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?,
    };
    for (conv, salt, wrapped, aad) in rows {
        ensure!(wrapped.len() >= 40, "invalid private key record");
        let key = keys.get(code, &salt)?;
        for aad in aes_for(aad.as_deref(), &conv) {
            if let Ok(private) = XChaCha20Poly1305::new((&*key).into()).decrypt(
                &XNonce::try_from(&wrapped[..24]).expect("24-byte nonce"),
                Payload { msg: &wrapped[24..], aad: &aad },
            ) {
                return Ok(Some((conv, Zeroizing::new(private), salt)));
            }
        }
    }
    Ok(None)
}
fn wrap(key: &[u8; 32], aad: &[u8], private: &[u8]) -> Result<Vec<u8>> {
    let nonce = random::<24>();
    let wrapped = XChaCha20Poly1305::new(key.into())
        .encrypt(&XNonce::from(nonce), Payload { msg: private, aad })
        .map_err(|_| anyhow!("key encryption failed"))?;
    Ok([nonce.as_slice(), &wrapped].concat())
}
/// Moves a key locked before the shared salt onto it, so later attempts skip its derivation.
fn rewrap(conv: &[u8; 16], private: &[u8], salt: &[u8], code: &str, keys: &mut Derived, aad: &[u8]) -> Result<bool> {
    let _configuration = core().private_configuration.lock();
    let group = crate::chats::conversation::Conversation::group_of(conv);
    let _operation = group.as_ref().map(|g| crate::mls::recovery::operation_lock(g).lock());
    let shared = shared_salt()?;
    let current: Option<Option<Vec<u8>>> = core().db.messages().lock()
        .query_row("SELECT wrap_aad FROM private_conversations WHERE conversation_id=?1", [conv], |r| r.get(0))
        .optional()?;
    if shared == salt && current.flatten().as_deref() == Some(aad) {
        return Ok(false);
    }
    let key = keys.get(code, &shared)?;
    let wrapped = wrap(&key, aad, private)?;
    let changed = core().db.messages().lock().execute(
        "UPDATE private_conversations SET salt=?2,wrapped_key=?3,wrap_aad=?5 WHERE conversation_id=?1 AND salt=?4",
        rusqlite::params![conv, shared, wrapped, salt, aad],
    )?;
    if changed == 1 {
        core().db.mls().lock().execute(
            "UPDATE mls_private_conversations SET salt=?2,wrapped_key=?3 WHERE conversation_id=?1",
            rusqlite::params![conv, shared, wrapped],
        )?;
    }
    Ok(changed == 1)
}

type TransportRow = ([u8; 16], Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>);

/// Finishes an interrupted conversion before networking or an unlock can expose a private chat.
/// Public-key sealing needs no code. The wrapped private key is durable in messages.db first.
pub(crate) fn repair_transport() -> Result<()> {
    // Reset deletes the mirrored transport and the code record under this mutex. Taking the
    // same configuration→operation order keeps a stale repair from reinstalling that mirror.
    let _configuration = core().private_configuration.lock();
    let rows: Vec<TransportRow> = crate::db::all(
        &core().db.messages().lock(),
        "SELECT p.conversation_id,c.mls_group_id,p.public_key,p.salt,p.wrapped_key FROM private_conversations p JOIN conversations c ON c.id=p.conversation_id WHERE c.mls_group_id IS NOT NULL",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )?;
    for (conv, gid, public, salt, wrapped) in rows {
        let gid: [u8; 32] = gid.try_into().map_err(|_| anyhow!("invalid private group id"))?;
        let _operation = crate::mls::recovery::operation_lock(&gid).lock();
        crate::locked::transport::install(&gid, &conv, &public, &salt, &wrapped)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::privacy::*;
    use crate::chats::message::Message;
    use crate::chats::reaction::Reaction;
    #[tokio::test]
    async fn a_changed_code_replaces_the_old_one_and_a_reset_can_be_refused() {
        let scope = crate::test_support::ScopedCore::new();
        let conv = [83; 16];
        scope.core.db.messages().lock().execute("INSERT INTO conversations(id) VALUES(?1)", [conv]).unwrap();
        Message::save_incoming(conv, [84; 32], &[1; 16], "kept", 1, None).unwrap();
        lock(&conv, "first code").unwrap();
        assert!(change_code(&conv, "123456").is_err());
        assert_eq!(unlock("first code").unwrap(), Some(conv));
        change_code(&conv, "123456").unwrap();
        assert!(uses_pin(&conv));
        lock_private_conversations();
        assert_eq!(unlock("first code").unwrap(), None);
        assert!(code_opens(&conv, "123456").unwrap());
        assert_eq!(unlock("123456").unwrap(), Some(conv));
        assert_eq!(Message::get_messages(&conv, 100, "")[0].content, "kept");
        set_lock_policy(conv.to_vec(), LockPolicy {
            auto_lock_secs: 0, notify: false, ring: false, screenshots: false, reset_allowed: false, reset_auth: false,
        }).unwrap();
        lock_private_conversations();
        assert!(set_lock_policy(conv.to_vec(), LockPolicy {
            auto_lock_secs: 0, notify: false, ring: false, screenshots: false, reset_allowed: true, reset_auth: false,
        }).is_err());
        assert!(locked_conversation_reset_options().unwrap().is_empty());
        assert!(reset_private_conversation(conv.to_vec()).is_err());
        assert!(is_private(&conv));
    }
    #[tokio::test]
    async fn reset_rechecks_the_selected_lock_and_verification_policy() {
        let scope = crate::test_support::ScopedCore::new();
        let conv = [87; 16];
        scope.core.db.messages().lock().execute("INSERT INTO conversations(id) VALUES(?1)", [conv]).unwrap();
        lock_open(&conv, "first code").unwrap();
        let policy = |reset_auth| LockPolicy {
            auto_lock_secs: 0, notify: false, ring: false, screenshots: false, reset_allowed: true, reset_auth,
        };
        set_lock_policy(conv.to_vec(), policy(false)).unwrap();
        let previous = locked_conversation_reset_options().unwrap().pop().unwrap();
        set_lock_policy(conv.to_vec(), policy(true)).unwrap();
        let current = locked_conversation_reset_options().unwrap().pop().unwrap();
        lock_private_conversations();
        assert!(reset_private_conversation_checked(previous, false).is_err());
        assert!(reset_private_conversation_checked(current.clone(), false).is_err());
        assert!(is_private(&conv));
        reset_private_conversation_checked(current, true).unwrap();
        assert!(!is_private(&conv));
    }

    #[tokio::test]
    async fn history_arriving_while_locked_requires_code_and_reactions_survive() {
        let scope = crate::test_support::ScopedCore::new();
        let conv = [81; 16];
        scope
            .core
            .db
            .messages()
            .lock()
            .execute("INSERT INTO conversations(id) VALUES(?1)", [conv])
            .unwrap();
        Message::save_incoming(conv, [82; 32], &[1; 16], "old secret", 1, None).unwrap();
        Reaction::apply(&conv, &[1; 16], &[82; 32], "heart", true, 2);
        lock(&conv, "a secret code").unwrap();
        assert!(crate::api::messaging::get_messages(conv.to_vec(), 100, "".into()).is_err());
        let raw: String = scope
            .core
            .db
            .messages()
            .lock()
            .query_row("SELECT content FROM messages", [], |r| r.get(0))
            .unwrap();
        assert!(!raw.contains("old secret"));
        Message::save_incoming(conv, [82; 32], &[2; 16], "new secret", 3, None).unwrap();
        assert_eq!(unlock("wrong code").unwrap(), None);
        assert_eq!(unlock("a secret code").unwrap(), Some(conv));
        let rows = Message::get_messages(&conv, 100, "");
        assert_eq!(
            rows.iter().map(|r| r.content.as_str()).collect::<Vec<_>>(),
            ["old secret", "new secret"]
        );
        assert_eq!(Reaction::for_conversation(&conv)[0].emoji, "heart");
        lock_private_conversations();
        Reaction::apply(&conv, &[1; 16], &[82; 32], "heart", false, 4);
        assert!(Reaction::for_conversation(&conv).is_empty());
        assert!(Message::unread_counts().is_empty());
        assert!(Message::pending_notification_ids(&conv).unwrap().is_empty());
        unlock("a secret code").unwrap();
        assert!(Reaction::for_conversation(&conv).is_empty());
        assert_eq!(Message::pack_all_tx(&scope.core.db.messages().lock()).unwrap(), [0]);
        let other = [91; 16];
        Message::save_incoming(
            other,
            [82; 32],
            &[9; 16],
            "pz-private-v1:literal ordinary text",
            5,
            None,
        )
        .unwrap();
        assert_eq!(
            Message::get_messages(&other, 100, "")[0].content,
            "pz-private-v1:literal ordinary text"
        );
        reset_private_conversation(conv.to_vec()).unwrap();
        assert!(!is_private(&conv));
        assert!(Message::get_messages(&conv, 100, "").is_empty());
        assert!(crate::chats::conversation::Conversation::get(&conv).is_some());
    }

    #[tokio::test]
    async fn stale_unlock_and_duplicate_code_never_install_a_capability() {
        let scope = crate::test_support::ScopedCore::new();
        let first = [71u8; 16];
        let second = [72u8; 16];
        for conv in [first, second] {
            scope
                .core
                .db
                .messages()
                .lock()
                .execute("INSERT INTO conversations(id) VALUES(?1)", [conv])
                .unwrap();
        }
        lock(&first, "unique-code").unwrap();
        assert!(lock(&second, "unique-code").is_err());
        assert!(core().private_sessions.read().is_empty());
        assert!(!is_private(&second));
        let old = core().private_generation.load(std::sync::atomic::Ordering::SeqCst);
        lock_private_conversations();
        assert!(unlock_at("unique-code", old).is_err());
        assert!(core().private_sessions.read().is_empty());
    }

    #[tokio::test]
    async fn a_key_under_its_own_salt_still_opens_and_moves_to_the_shared_salt() {
        let scope = crate::test_support::ScopedCore::new();
        let conv = [77u8; 16];
        let db = scope.core.db.messages();
        db.lock().execute("INSERT INTO conversations(id) VALUES(?1)", [conv]).unwrap();
        Message::save_incoming(conv, [78; 32], &[6; 16], "before the move", 1, None).unwrap();
        lock(&conv, "legacy-code").unwrap();
        let salt = || db.lock().query_row("SELECT salt FROM private_conversations", [], |r| r.get::<_, Vec<u8>>(0)).unwrap();
        let legacy = salt();
        crate::db::app_prefs::set_tx(&db.lock(), SALT_PREF, &hex::encode([9u8; 16])).unwrap();
        assert_eq!(unlock("legacy-code").unwrap(), Some(conv));
        assert_ne!(salt(), legacy);
        assert_eq!(salt(), [9u8; 16]);
        lock_private_conversations();
        assert_eq!(unlock("legacy-code").unwrap(), Some(conv));
        assert_eq!(Message::get_messages(&conv, 100, "")[0].content, "before the move");
    }

    #[tokio::test]
    async fn removing_a_lock_restores_history_reactions_media_and_transport_in_the_clear() {
        let scope = crate::test_support::ScopedCore::new();
        let (conv, gid, peer, did) = ([79u8; 16], [80u8; 32], [81u8; 32], [7u8; 16]);
        let db = scope.core.db.messages();
        db.lock().execute("INSERT INTO conversations(id,mls_group_id) VALUES(?1,?2)", rusqlite::params![conv, gid]).unwrap();
        let mut key = Vec::new();
        ciborium::ser::into_writer(&openmls::prelude::GroupId::from_slice(&gid), &mut key).unwrap();
        let mls = scope.core.db.mls();
        mls.lock().execute("INSERT INTO mls_storage VALUES(?1,10,X'',?2)", rusqlite::params![key, b"ratchet secret".as_slice()]).unwrap();
        Message::save_incoming(conv, peer, &did, "kept history", 1, None).unwrap();
        Reaction::apply(&conv, &did, &peer, "heart", true, 2);
        db.lock().execute("INSERT INTO message_media(conversation_id,dispatch_id,kind,mime,name,file_id) VALUES(?1,?2,2,'text/plain','notes.txt',?3)", rusqlite::params![conv, did, [8u8; 32]]).unwrap();
        lock(&conv, "remove-me-code").unwrap();
        assert!(remove_lock(&conv).is_err(), "removing needs the open session");
        assert_eq!(unlock("remove-me-code").unwrap(), Some(conv));
        Reaction::apply(&conv, &did, &peer, "fire", true, 3);
        remove_lock(&conv).unwrap();

        assert!(!is_private(&conv));
        let raw: String = db.lock().query_row("SELECT content FROM messages", [], |r| r.get(0)).unwrap();
        assert_eq!(raw, "kept history");
        assert_eq!(Reaction::for_conversation(&conv).len(), 2);
        let (mime, name): (String, String) = db.lock().query_row("SELECT mime,name FROM message_media", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!((mime.as_str(), name.as_str()), ("text/plain", "notes.txt"));
        let value: Vec<u8> = mls.lock().query_row("SELECT value FROM mls_storage WHERE group_id=?1", [&key], |r| r.get(0)).unwrap();
        assert_eq!(value, b"ratchet secret");
        assert_eq!(mls.lock().query_row("SELECT count(*) FROM mls_private_conversations", [], |r| r.get::<_, u32>(0)).unwrap(), 0);
        lock_private_conversations();
        assert_eq!(Message::get_messages(&conv, 100, "")[0].content, "kept history");
        assert_eq!(unlock("remove-me-code").unwrap(), None);
    }

    #[tokio::test]
    async fn resetting_an_ordinary_chat_cannot_discard_its_transport() {
        let scope = crate::test_support::ScopedCore::new();
        let conv = [73u8; 16];
        let gid = [74u8; 32];
        scope
            .core
            .db
            .messages()
            .lock()
            .execute(
                "INSERT INTO conversations(id,mls_group_id) VALUES(?1,?2)",
                rusqlite::params![conv, gid],
            )
            .unwrap();
        assert!(reset_private_conversation(conv.to_vec()).is_err());
        assert_eq!(crate::chats::conversation::Conversation::group_of(&conv), Some(gid));
    }

    #[tokio::test]
    async fn transport_repair_serializes_its_snapshot_with_reset() {
        use std::sync::mpsc;
        use std::time::{Duration, Instant};
        let scope = crate::test_support::ScopedCore::new();
        let state = scope.core;
        let (conv, gid) = ([75u8;16], [76u8;32]);
        state.db.messages().lock().execute(
            "INSERT INTO conversations(id,mls_group_id) VALUES(?1,?2)",
            rusqlite::params![conv,gid],
        ).unwrap();
        lock(&conv,"repair-race-code").unwrap();
        // Hold the operation after the repair snapshots metadata. Its configuration mutex
        // must remain held across that wait, otherwise reset could erase the code first.
        let operation = crate::mls::recovery::operation_lock(&gid).lock();
        let (started, ready) = mpsc::channel();
        let repair = std::thread::spawn(move || {
            crate::state::SCOPED.set(Some(state));
            started.send(()).unwrap();
            repair_transport()
        });
        ready.recv_timeout(Duration::from_secs(1)).unwrap();
        let deadline = Instant::now()+Duration::from_secs(1);
        let serialized = loop {
            if state.private_configuration.try_lock().is_none() { break true; }
            if Instant::now()>=deadline { break false; }
            std::thread::yield_now();
        };
        let reset = std::thread::spawn(move || {
            crate::state::SCOPED.set(Some(state));
            reset_private_conversation(conv.to_vec())
        });
        drop(operation);
        repair.join().unwrap().unwrap();
        reset.join().unwrap().unwrap();
        assert!(serialized,"repair must own configuration before taking its private snapshot");
        assert!(!is_private(&conv));
        assert_eq!(state.db.mls().lock().query_row(
            "SELECT count(*) FROM mls_private_conversations WHERE conversation_id=?1",
            [conv],|r|r.get::<_,u32>(0),
        ).unwrap(),0,"a stale repair must not reinstall the discarded code mirror");
    }

    // Resetting must never reinterpret a former group's ciphertext as ordinary state or
    // lose the public identity required for authenticated membership recovery.
    #[tokio::test]
    async fn hidden_group_reset_retains_membership_identity_and_discards_every_old_key() {
        let scope = crate::test_support::ScopedCore::new();
        let signer = crate::test_support::data::identity(&scope.core.db.identity().lock(), 87);
        let me = signer.verifying_key().to_bytes();
        let peer = [88u8; 32];
        let gid = [89u8; 32];
        let conv = crate::chats::conversation::Conversation::create_group("Private group", &[peer]).unwrap();
        crate::chats::conversation::Conversation::bind_group(&conv, &gid).unwrap();
        crate::groups::member_requests::anchor(&gid, [90; 32]).unwrap();
        let mut key = Vec::new();
        ciborium::ser::into_writer(&openmls::prelude::GroupId::from_slice(&gid), &mut key).unwrap();
        let mls = scope.core.db.mls();
        mls.lock().execute("INSERT INTO mls_storage VALUES(?1,10,X'',?2)", rusqlite::params![key,b"old group secret".as_slice()]).unwrap();
        Message::save_incoming(conv, peer, &[5; 16], "group history", 1, None).unwrap();
        lock_conversation(conv.to_vec(), "group-reset-code".into()).unwrap();
        assert!(crate::api::messaging::list_conversations().iter().any(|c| c.id == conv && c.locked));
        assert!(crate::api::messaging::get_messages(conv.to_vec(), 100, "".into()).is_err());
        assert_eq!(unlock("group-reset-code").unwrap(), Some(conv));
        assert_eq!(Message::get_messages(&conv, 100, "")[0].content, "group history");
        let backup = crate::account::private_backup::dump(&scope.core.db.messages().lock()).unwrap();
        let options=locked_conversation_reset_options().unwrap();
        assert_eq!(options.len(),1);
        assert!(options[0].is_group);
        assert_eq!(options[0].name,"Private group");
        lock_private_conversations();
        reset_private_conversation(conv.to_vec()).unwrap();
        assert_eq!(crate::chats::conversation::Conversation::group_of(&conv), Some(gid));
        assert!(crate::chats::conversation::Conversation::active_members(&conv).contains(&me));
        assert!(crate::chats::conversation::Conversation::active_members(&conv).contains(&peer));
        assert_eq!(crate::groups::member_requests::known_anchor(&gid), Some([90;32]));
        assert!(crate::groups::member_requests::refresh_request(&gid).is_some());
        assert!(Message::get_messages(&conv, 100, "").is_empty());
        assert_eq!(mls.lock().query_row("SELECT count(*) FROM mls_storage WHERE group_id=?1", [&key], |r|r.get::<_,u32>(0)).unwrap(),0);
        assert_eq!(mls.lock().query_row("SELECT count(*) FROM mls_private_conversations WHERE group_id=?1", [gid], |r|r.get::<_,u32>(0)).unwrap(),0);
        assert!(unlock("group-reset-code").unwrap().is_none());
        // Importing an old account backup must not restore the discarded code/history on top
        // of the surviving group identity, including after the reset device has restarted.
        crate::account::private_backup::restore(&scope.core.db.messages().lock(),&backup).unwrap();
        assert!(!is_private(&conv));
        assert!(Message::get_messages(&conv,100,"").is_empty());
        assert!(unlock("group-reset-code").unwrap().is_none());
    }

    #[tokio::test]
    async fn conversion_rolls_back_when_media_cannot_be_protected() {
        let scope = crate::test_support::ScopedCore::new();
        let conv = [83; 16];
        let conn = scope.core.db.messages().lock();
        conn.execute("INSERT INTO conversations(id) VALUES(?1)", [conv]).unwrap();
        drop(conn);
        Message::save_incoming(conv, [84; 32], &[3; 16], "keep readable", 1, None).unwrap();
        scope.core.db.messages().lock().execute("INSERT INTO message_media(conversation_id,dispatch_id,kind,mime,name,file_id) VALUES(?1,?2,2,'text/plain','secret.txt',?3)",rusqlite::params![conv,[3u8;16],[4u8;32]]).unwrap();
        scope.core.db.messages().lock().execute_batch("CREATE TRIGGER refuse_media_conversion BEFORE INSERT ON message_media BEGIN SELECT RAISE(ABORT,'injected media storage failure'); END").unwrap();
        assert!(lock(&conv, "a secret code").is_err());
        assert!(!is_private(&conv));
        assert_eq!(Message::get_messages(&conv, 100, "")[0].content, "keep readable");
    }
}
