//! Latest encrypted fields on one explicitly pinned relay. No profile messages enter the outbox.
use super::crypto;
use crate::people::contact::Contact;
use crate::people::contact::PAIR_STATUS_PAIRED;
use crate::account::identity::Identity;
use store::one;
use crate::state::core;
use anyhow::{Result, anyhow, bail, ensure};
use common::{
    contracts::services,
    crypto::get_nonce,
    proto::{
        Sender,
        client_rel::{CRelayPacket, SRelayPacket},
        pack::{Packer, Unpacker},
        profile::*,
    },
    utils::now_ms,
};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, time::Duration};

#[derive(Clone, Copy, uniffi::Enum)]
pub enum ProfileField {
    Name,
    Bio,
    Avatar,
}
impl From<ProfileField> for Field {
    fn from(f: ProfileField) -> Self {
        match f {
            ProfileField::Name => Self::Name,
            ProfileField::Bio => Self::Bio,
            ProfileField::Avatar => Self::Avatar,
        }
    }
}
#[derive(Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ProfileSharing {
    pub accepted_contacts: bool,
    pub excluded: Vec<Vec<u8>>,
}
fn policy_key(field: Field) -> String {
    format!("profile-sharing:{}", field.id())
}
fn policy(field: Field) -> Result<ProfileSharing> {
    policy_tx(&core().db.messages().lock(), field)
}
fn policy_tx(conn: &Connection, field: Field) -> Result<ProfileSharing> {
    let stored: Option<String> = one(
        conn,
        "SELECT value FROM app_prefs WHERE key=?1",
        [policy_key(field)],
        |r| r.get(0),
    )?;
    stored
        .map(|s| -> Result<_> { Ok(ProfileSharing::deser(&hex::decode(s)?)?) })
        .unwrap_or_else(|| Ok(ProfileSharing { accepted_contacts: true, excluded: vec![] }))
}
#[uniffi::export]
pub fn profile_sharing(field: ProfileField) -> Result<ProfileSharing, crate::platform::CoreError> {
    Ok(policy(field.into())?)
}
#[uniffi::export]
pub fn set_profile_sharing(
    field: ProfileField, sharing: ProfileSharing,
) -> Result<(), crate::platform::CoreError> {
    update_profile_sharing(field, None, sharing)
}
pub fn update_profile_sharing(
    field: ProfileField, expected: Option<ProfileSharing>, mut sharing: ProfileSharing,
) -> Result<(), crate::platform::CoreError> {
    if sharing.excluded.iter().any(|p| p.len() != 32) {
        return Err(anyhow!("invalid profile exclusions").into());
    }
    sharing.excluded.sort();
    sharing.excluded.dedup();
    let key = policy_key(field.into());
    let value = hex::encode(sharing.ser().map_err(anyhow::Error::from)?);
    let apply = |conn: &Connection| {
        if let Some(expected) = expected && policy_tx(conn, field.into())? != expected {
            bail!(crate::platform::Refused("Privacy changed. Review the latest settings and try again.".into()));
        }
        crate::sync::app_prefs::set_tx(conn, &key, &value)
    };
    if let Some(origin) = crate::sync::this_device() {
        let collection = common::proto::sync::Collection::Settings;
        crate::sync::write_with(origin, collection, key.as_bytes().to_vec(), Some(value.as_bytes().to_vec()), apply)?;
    } else {
        apply(&core().db.messages().lock())?;
    }
    wake();
    Ok(())
}
pub(crate) fn wake() {
    core().profile_publish.store(true, std::sync::atomic::Ordering::Release);
    core().profile_changed.notify_one();
}
const MAX_PENDING: usize = 1024;
pub(crate) fn invalidate(owner: [u8; 32]) {
    let mut pending = core().profile_refresh.lock();
    if pending.len() < MAX_PENDING {
        pending.insert(owner);
    }
    core().profile_changed.notify_one();
}

fn host(owner: &[u8; 32]) -> Result<Option<String>> {
    Ok(one(
        &core().db.messages().lock(),
        "SELECT value FROM app_prefs WHERE key=?1",
        [format!("profile-host:{}", hex::encode(owner))],
        |r| r.get(0),
    )?)
}
/// The primary connection is borrowed; a temporary connection to the pinned host is always
/// closed, including on cancellation. It never becomes the messaging/presence session.
struct ProfileSession {
    session: std::sync::Arc<crate::net::server::Session>,
    temporary: bool,
}
impl std::ops::Deref for ProfileSession {
    type Target = std::sync::Arc<crate::net::server::Session>;
    fn deref(&self) -> &Self::Target {
        &self.session
    }
}
impl Drop for ProfileSession {
    fn drop(&mut self) {
        if self.temporary {
            self.session.conn.close(0u32.into(), b"profile-pass-complete");
            self.session.cancel.cancel();
        }
    }
}

/// Call only while holding profile_update, also held by primary authentication/publication.
async fn session(owner: &[u8; 32], pinned: Option<&str>) -> Result<Option<ProfileSession>> {
    if let Some(session) = core().session()
        && session.conn.close_reason().is_none()
        && pinned.is_none_or(|id| id == session.relay.id.as_ref())
    {
        return Ok(Some(ProfileSession { session, temporary: false }));
    }
    let Some(id) = pinned else { return Ok(None) };
    let relay = crate::net::relays::Relay::fetch_by_id(id)?;
    let session = crate::net::server::Session::connect_profile(
        relay,
        ed25519_dalek::VerifyingKey::from_bytes(owner)?,
    )
    .await?;
    Ok(Some(ProfileSession { session: std::sync::Arc::new(session), temporary: true }))
}

async fn rpc(session: &crate::net::server::Session, request: Request) -> Result<Response> {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (mut tx, mut rx) = session.conn.open_bi().await?;
        CRelayPacket::Profile(request).send(&mut tx).await?;
        tx.finish()?;
        let SRelayPacket::Profile(reply) = SRelayPacket::unpack(&mut rx).await? else {
            bail!("unexpected profile response")
        };
        Ok(reply)
    })
    .await?
}

/// At most eight RPCs in flight; results keep request order. The caller bounds each batch.
async fn batch(
    session: &std::sync::Arc<crate::net::server::Session>, requests: Vec<Request>,
) -> Result<Vec<Response>> {
    let mut pending = Vec::new();
    for request in requests {
        let session = session.clone();
        pending.push(tokio_util::task::AbortOnDropHandle::new(tokio::spawn(async move {
            rpc(&session, request).await
        })));
    }
    let mut responses = Vec::new();
    // Await all tasks even if one fails, so an error doesn't leave detached network work.
    let mut error = None;
    for task in pending {
        match task.await {
            Ok(Ok(reply)) => responses.push(reply),
            Ok(Err(e)) => error = Some(e),
            Err(e) => error = Some(e.into()),
        }
    }
    if let Some(error) = error {
        return Err(error);
    }
    Ok(responses)
}

#[derive(Serialize, Deserialize)]
enum Content {
    Name { name: String, card: Vec<u8> },
    Bio(String),
    Avatar(Option<Vec<u8>>),
}
fn own_content(identity: &Identity, field: Field) -> Content {
    match field {
        Field::Name => {
            let d = identity.details();
            Content::Name { name: d.name, card: d.card }
        },
        Field::Bio => Content::Bio(identity.details().bio),
        Field::Avatar => Content::Avatar(identity.avatar()),
    }
}
/// A row from before the v2 store doesn't decode and is sealed again.
fn staged(conn: &Connection, owner: &[u8; 32], field: Field) -> Result<Option<(Vec<u8>, Value)>> {
    let row: Option<(Vec<u8>, Vec<u8>)> = one(
        conn,
        "SELECT fingerprint, publication FROM profile_publication WHERE owner=?1 AND field=?2",
        (owner.as_slice(), field.id()),
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok(row.and_then(|(fingerprint, bytes)| Some((fingerprint, Value::deser(&bytes).ok()?))))
}

fn key_hex(hex: &str) -> Option<[u8; 32]> {
    hex::decode(hex).ok()?.try_into().ok()
}
/// Ours, per field, on every device of ours (synced as a setting). A linked device has none
/// until the main device's syncs, and those fields wait rather than race it with another key.
fn own_key(field: Field) -> Result<Option<[u8; 32]>> {
    let pref = format!("profile-key:{}", field.id());
    if let Some(key) = crate::sync::app_prefs::get(&pref).as_deref().and_then(key_hex) {
        return Ok(Some(key));
    }
    if !crate::devices::is_main() {
        return Ok(None);
    }
    rotate(field).map(Some)
}
/// What this device holds for a field, apart from any key. Read under the caller's lock.
fn local_fingerprint(conn: &Connection, field: Field) -> Result<Vec<u8>> {
    let column = match field {
        Field::Name => "name",
        Field::Bio => "bio",
        Field::Avatar => "avatar",
    };
    let held: Option<Vec<u8>> =
        conn.query_row(&format!("SELECT CAST({column} AS BLOB) FROM identity WHERE id = 0"), [], |r| r.get(0))?;
    Ok(blake3::hash(&(field.id(), held).ser()?).as_bytes().to_vec())
}
fn stage(owner: &[u8; 32], field: Field, fingerprint: &[u8], value: &Value) -> Result<()> {
    core().db.network().lock().execute(
        "INSERT INTO profile_publication(owner,field,fingerprint,publication) VALUES (?1,?2,?3,?4)
        ON CONFLICT(owner,field) DO UPDATE SET fingerprint=excluded.fingerprint,publication=excluded.publication",
        (owner.as_slice(), field.id(), fingerprint, value.ser()?),
    )?;
    crate::sync::app_prefs::remove(&edited_pref(field))
}
fn edited_pref(field: Field) -> String {
    format!("profile-edited:{}", field.id())
}
/// Runs `write` on our profile and marks what it changed, so a first fetch can't replace the edit.
pub(crate) fn edit(write: impl FnOnce(&Connection) -> Result<()>) -> Result<()> {
    let conn = core().db.identity().lock();
    let before = Field::ALL.map(|f| local_fingerprint(&conn, f).ok());
    write(&conn)?;
    let after = Field::ALL.map(|f| local_fingerprint(&conn, f).ok());
    drop(conn);
    for (_, field) in Field::ALL.into_iter().enumerate().filter(|(i, _)| before[*i] != after[*i]) {
        crate::sync::app_prefs::set(&edited_pref(field), "1")?;
    }
    wake();
    crate::people::avatar::notify_changed();
    Ok(())
}
fn rotate(field: Field) -> Result<[u8; 32]> {
    let key = get_nonce::<32>();
    crate::sync::app_prefs::set(&format!("profile-key:{}", field.id()), &hex::encode(key))?;
    Ok(key)
}
fn peer_pref(peer: &[u8; 32], field: Field) -> String {
    format!("profile-peer:{}:{}", hex::encode(peer), field.id())
}
/// A contact's keys for one field, newest first, so a fetch still matches across a rotation race.
fn peer_keys(peer: &[u8; 32], field: Field) -> Vec<[u8; 32]> {
    crate::sync::app_prefs::get(&peer_pref(peer, field))
        .map(|v| v.split(',').filter_map(key_hex).collect())
        .unwrap_or_default()
}
fn sent_pref(peer: &[u8; 32], field: Field) -> String {
    format!("profile-sent:{}:{}", hex::encode(peer), field.id())
}

/// Keys a contact sent in our pair chat. `None` takes the field away.
pub(crate) fn keys_received(conversation: [u8; 16], author: [u8; 32], keys: Vec<common::proto::mls_wire::ProfileKeyP>) {
    let direct = crate::chats::conversation::Conversation::get(&conversation)
        .is_some_and(|c| c.kind == crate::chats::conversation::KIND_DIRECT);
    if !direct || crate::chats::conversation::Conversation::peer_of(&conversation) != Some(author) {
        return log::warn!("PROFILE: ignored keys from outside their pair chat");
    }
    let result = keys.into_iter().try_for_each(|k| -> Result<()> {
        let pref = peer_pref(&author, k.field);
        match k.key {
            Some(key) => {
                let mut held = peer_keys(&author, k.field);
                held.retain(|h| *h != key.0);
                held.insert(0, key.0);
                held.truncate(MAX_ACCESS);
                crate::sync::app_prefs::set(&pref, &held.iter().map(hex::encode).collect::<Vec<_>>().join(","))
            },
            None => {
                crate::sync::app_prefs::remove(&pref)?;
                withdraw(&core().db.messages().lock(), &author, k.field)
            },
        }
    });
    if let Err(e) = result {
        log::warn!("PROFILE: couldn't keep a contact's profile keys: {e}");
    }
    crate::people::avatar::notify_changed();
    crate::people::profile::notify_changed();
    invalidate(author);
}

fn audience(field: Field, peers: &[[u8; 32]]) -> Result<Vec<[u8; 32]>> {
    let sharing = policy(field)?;
    Ok(peers.iter().filter(|p| !left(&sharing, p)).copied().collect())
}
/// Taken out by a synced choice. A contact this device hasn't heard of yet hasn't left.
fn left(sharing: &ProfileSharing, peer: &[u8; 32]) -> bool {
    !sharing.accepted_contacts
        || sharing.excluded.iter().any(|e| e.as_slice() == peer.as_slice())
        || crate::people::requests::is_blocked(peer)
}
/// Who any device of ours sent this field's key to, and that key's access tag.
fn holders(field: Field) -> Vec<([u8; 32], String)> {
    let suffix = format!(":{}", field.id());
    crate::sync::app_prefs::with_prefix("profile-sent:")
        .into_iter()
        .filter_map(|(k, v)| Some((key_hex(k.strip_prefix("profile-sent:")?.strip_suffix(&suffix)?)?, v)))
        .collect()
}
/// A key held by someone who left is replaced before anything is sealed with it.
fn rotate_leaked() -> Result<()> {
    for field in Field::ALL {
        let sharing = policy(field)?;
        let Some(key) = own_key(field)? else { continue };
        let tag = hex::encode(super::crypto::access(&key));
        if let Some((p, _)) = holders(field).iter().find(|(p, v)| *v == tag && left(&sharing, p)) {
            log::info!("PROFILE: {} left field {}; new key", hex::encode(&p[..4]), field.id());
            rotate(field)?;
        }
    }
    Ok(())
}
/// Forgetting someone here replaces every key they hold; the chat to tell them is gone.
pub(crate) fn forgotten(peer: &[u8; 32]) -> Result<()> {
    for field in Field::ALL {
        let pref = sent_pref(peer, field);
        let Some(held) = crate::sync::app_prefs::get(&pref) else { continue };
        if crate::sync::app_prefs::get(&format!("profile-key:{}", field.id())).as_deref().and_then(key_hex)
            .is_some_and(|k| hex::encode(super::crypto::access(&k)) == held)
        {
            rotate(field)?;
        }
        crate::sync::app_prefs::remove(&pref)?;
    }
    wake();
    Ok(())
}

/// Our keys to the audience, `None` to whoever left it, after the values under them are up.
/// Any device of ours may do this; repeats are harmless.
async fn share_keys(peers: &[[u8; 32]]) -> Result<()> {
    let mut out: BTreeMap<[u8; 32], Vec<common::proto::mls_wire::ProfileKeyP>> = BTreeMap::new();
    let mut marks = Vec::new();
    for field in Field::ALL {
        let sharing = policy(field)?;
        let audience = audience(field, peers)?;
        let Some(key) = own_key(field)? else { continue };
        let tag = hex::encode(super::crypto::access(&key));
        for (peer, _) in holders(field) {
            if left(&sharing, &peer) {
                out.entry(peer).or_default().push(common::proto::mls_wire::ProfileKeyP { field, key: None });
                marks.push((peer, field, None));
            }
        }
        for peer in &audience {
            if crate::sync::app_prefs::get(&sent_pref(peer, field)).as_deref() != Some(tag.as_str()) {
                out.entry(*peer).or_default().push(common::proto::mls_wire::ProfileKeyP { field, key: Some(key.into()) });
                marks.push((*peer, field, Some(tag.clone())));
            }
        }
    }
    for (peer, keys) in out {
        let conversation = crate::chats::conversation::Conversation::find_direct(&core().db.messages().lock(), &peer)?;
        // An unpaired contact can't be told; it lost the chat the key rode in.
        let sent = match conversation {
            Some(c) => crate::messaging::send_control(c, common::proto::mls_wire::AppPayload::ProfileKeys(keys)).await,
            None => Ok(()),
        };
        if let Err(e) = sent {
            log::warn!("PROFILE: keys for {} wait: {e}", hex::encode(&peer[..4]));
            continue;
        }
        for (_, field, tag) in marks.iter().filter(|(p, _, _)| *p == peer) {
            match tag {
                Some(tag) => crate::sync::app_prefs::set(&sent_pref(&peer, *field), tag)?,
                None => crate::sync::app_prefs::remove(&sent_pref(&peer, *field))?,
            }
        }
    }
    Ok(())
}

/// The profile store is the only publication path; unsupported hosts leave local work pending.
pub(super) async fn reconcile() -> Result<()> {
    let Some(identity) = Identity::get() else { return Ok(()) };
    let owner = identity.ipk();
    let pinned = host(&owner)?;
    let Some(session) = session(&owner, pinned.as_deref()).await? else { return Ok(()) };
    ensure!(
        session.services().await.supports(services::PROFILE_STORE, services::PROFILE_STORE_VERSION),
        "relay does not support profile storage"
    );
    // Pin before any upload. A lost ACK or connection switch must not create an unmanaged copy.
    // The pin syncs, and a linked device uses the main device's so they share one store.
    if pinned.is_none() {
        if !crate::devices::is_main() {
            return Ok(());
        }
        crate::sync::app_prefs::set(
            &format!("profile-host:{}", hex::encode(owner)),
            &session.relay.id,
        )?;
    }
    let device = crate::devices::ThisDevice::for_ipk(&owner)?;
    let peers: Vec<_> = Contact::list()
        .into_iter()
        .filter(|p| p.status == PAIR_STATUS_PAIRED)
        .filter(|p| !crate::people::requests::is_blocked(&p.ipk))
        .map(|p| p.ipk)
        .collect();
    rotate_leaked()?;
    let mut failure = fetch_own(&session, owner).await.err();
    for field in Field::ALL {
        let result = async {
        let Some(key) = own_key(field)? else { return Ok(()) };
        let identity = Identity::get().ok_or_else(|| anyhow!("identity unavailable"))?;
        ensure!(identity.ipk() == owner, "identity changed during profile reconciliation");
        let plain = own_content(&identity, field).ser()?;
        let fingerprint = local_fingerprint(&core().db.identity().lock(), field)?;
        let Response::Head(remote) = rpc(&session, Request::Head { field }).await? else {
            bail!("profile head fetch failed")
        };
        let old = staged(&core().db.network().lock(), &owner, field)?;
        let value = match old {
            // Already ours. A newer copy at the store is another device's, so it stays.
            Some((hash, value)) if hash == fingerprint && value.access.0 == crypto::access(&key) => {
                if remote.is_some_and(|(object, version)| object != value.object || version >= value.version) {
                    return Ok(());
                }
                value
            },
            // Only the key changed. Whoever published since sealed it, or will reseal it.
            Some((hash, value))
                if hash == fingerprint && remote.is_some_and(|r| r != (value.object, value.version)) =>
            {
                return Ok(());
            },
            old => {
                let previous = old.as_ref().map(|(_, v)| v);
                let object = remote
                    .as_ref()
                    .map(|(o, _)| o.0)
                    .or_else(|| previous.map(|p| p.object.0))
                    .unwrap_or_else(get_nonce);
                let version = remote
                    .as_ref()
                    .map_or(0, |(_, v)| *v)
                    .max(previous.map_or(0, |p| p.version))
                    .max(now_ms())
                    .checked_add(1)
                    .ok_or_else(|| anyhow!("profile version exhausted"))?;
                ensure!(version <= i64::MAX as u64, "profile version exhausted");
                let value = crypto::seal(&device.auth, device.key(), field, object, version, &plain, &key)?;
                stage(&owner, field, &fingerprint, &value)?;
                value
            },
        };
        if remote != Some((value.object, value.version)) {
            ensure!(
                rpc(&session, Request::Publish(value)).await? == Response::Accepted,
                "profile publication rejected"
            );
        }
        Ok::<_, anyhow::Error>(())
        }.await;
        if let Err(error) = result {
            failure = Some(error);
        }
    }
    if let Err(e) = share_keys(&peers).await {
        failure.get_or_insert(e);
    }
    let fetched = fetch(&session, &peers).await;
    if let Some(error) = failure {
        return Err(error);
    }
    fetched?;
    Ok(())
}

pub(super) async fn refresh_pending() -> Result<()> {
    let _update = core().profile_update.lock().await;
    let owner = Identity::local_ipk().ok_or_else(|| anyhow!("identity unavailable"))?;
    let mut ours = false;
    let peers = std::mem::take(&mut *core().profile_refresh.lock())
        .into_iter()
        .filter(|p| {
            ours |= *p == owner;
            Contact::is_paired(p) && !crate::people::requests::is_blocked(p)
        })
        .collect::<Vec<_>>();
    if peers.is_empty() && !ours {
        return Ok(());
    }
    let pinned = host(&owner)?.ok_or_else(|| anyhow!("profile host not selected"))?;
    let session = session(&owner, Some(&pinned))
        .await?
        .ok_or_else(|| anyhow!("profile relay unavailable"))?;
    if ours {
        fetch_own(&session, owner).await?;
    }
    fetch(&session, &peers).await
}

async fn fetch(session: &std::sync::Arc<crate::net::server::Session>, peers: &[[u8; 32]]) -> Result<()> {
    for field in Field::ALL {
        let readable: Vec<_> = peers.iter().map(|p| (*p, peer_keys(p, field))).filter(|(_, k)| !k.is_empty()).collect();
        for chunk in readable.chunks(8) {
            let requests = chunk
                .iter()
                .map(|(peer, keys)| -> Result<_> {
                    let known = cached(&core().db.messages().lock(), peer, field)?;
                    Ok(Request::Fetch {
                        owner: (*peer).into(),
                        field,
                        known_version: known.filter(|(_, _, withdrawn)| !withdrawn).map(|(_, v, _)| v),
                        access: keys.iter().map(|k| crypto::access(k).into()).collect(),
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            for ((peer, keys), reply) in chunk.iter().zip(batch(session, requests).await?) {
                let received = (|| -> Result<bool> {
                    let Response::Value(value) = reply else {
                        return match reply {
                            Response::Unchanged | Response::Missing | Response::Rotated => Ok(false),
                            _ => bail!("profile fetch failed"),
                        };
                    };
                    crypto::verify(&value, peer, field)?;
                    let key = keys
                        .iter()
                        .find(|k| crypto::access(k) == value.access.0)
                        .ok_or_else(|| anyhow!("sealed under a key we don't hold"))?;
                    let content = Content::deser(&crypto::open(&value, key)?)?;
                    apply(&core().db.messages().lock(), &value, Some(content))
                })();
                match received {
                    Ok(true) => {
                        crate::people::avatar::notify_changed();
                        crate::people::profile::notify_changed();
                    },
                    Ok(false) => {},
                    Err(error) => log::warn!("PROFILE: rejected a field response: {error}"),
                }
            }
        }
    }
    Ok(())
}

/// Another device of ours published a newer value: it becomes ours here, staged as already up.
async fn fetch_own(session: &std::sync::Arc<crate::net::server::Session>, owner: [u8; 32]) -> Result<()> {
    let mut failure = None;
    for field in Field::ALL {
        let result = async {
            let Some(key) = own_key(field)? else { return Ok(()) };
            let staged = staged(&core().db.network().lock(), &owner, field)?;
            let current = local_fingerprint(&core().db.identity().lock(), field)?;
            // An edit made here and not yet up goes first; publishing it settles the order.
            if staged.as_ref().is_some_and(|(hash, _)| *hash != current) {
                return Ok(());
            }
            let known = staged.map(|(_, v)| v.version);
            let access = vec![crypto::access(&key).into()];
            let request = Request::Fetch { owner: owner.into(), field, known_version: known, access };
            let Response::Value(value) = rpc(session, request).await? else { return Ok(()) };
            if known.map_or_else(|| crate::sync::app_prefs::get(&edited_pref(field)).is_some(), |k| value.version <= k) {
                return Ok(());
            }
            crypto::verify(&value, &owner, field)?;
            let content = Content::deser(&crypto::open(&value, &key)?)?;
            let conn = core().db.identity().lock();
            ensure!(Identity::local_ipk_tx(&conn) == Some(owner), "identity changed during profile fetch");
            if local_fingerprint(&conn, field)? != current {
                return Ok(());
            }
            let (name, bio): (String, String) =
                conn.query_row("SELECT name, bio FROM identity WHERE id = 0", [], |r| Ok((r.get(0)?, r.get(1)?)))?;
            match content {
                Content::Name { name, .. } => crate::account::identity::set_details_tx(&conn, &name, &bio)?,
                Content::Bio(bio) => crate::account::identity::set_details_tx(&conn, &name, &bio)?,
                Content::Avatar(avif) => crate::account::identity::set_avatar_tx(&conn, avif.as_deref())?,
            }
            let fingerprint = local_fingerprint(&conn, field)?;
            drop(conn);
            stage(&owner, field, &fingerprint, &value)?;
            crate::people::avatar::notify_changed();
            crate::people::profile::notify_changed();
            Ok::<_, anyhow::Error>(())
        }
        .await;
        if let Err(error) = result {
            failure = Some(error);
        }
    }
    failure.map_or(Ok(()), Err)
}

fn cached(
    conn: &Connection, owner: &[u8; 32], field: Field,
) -> Result<Option<([u8; 32], u64, bool)>> {
    Ok(one(
        conn,
        "SELECT object,version,withdrawn FROM profile_fields WHERE owner=?1 AND field=?2",
        (owner.as_slice(), field.id()),
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?)
}
fn apply(conn: &Connection, value: &Value, content: Option<Content>) -> Result<bool> {
    let owner = &value.owner.0;
    let tx = conn.unchecked_transaction()?;
    if let Some((object, version, withdrawn)) = cached(&tx, owner, value.field)? {
        ensure!(object == value.object.0, "profile object changed without migration");
        // The same version comes back after a key arrives for a field we lost.
        if value.version < version || (value.version == version && !(withdrawn && content.is_some())) {
            return Ok(false);
        }
    }
    let withdrawn = content.is_none();
    let content = content.unwrap_or_else(|| match value.field {
        Field::Name => Content::Name { name: String::new(), card: vec![] },
        Field::Bio => Content::Bio(String::new()),
        Field::Avatar => Content::Avatar(None),
    });
    match (value.field, content) {
        (Field::Name, Content::Name { name, card }) => {
            ensure!(
                (withdrawn || !name.trim().is_empty()) && name.chars().count() <= 32,
                "invalid profile name"
            );
            if !card.is_empty() {
                let c = crate::people::card::verify_card(&card)?;
                ensure!(c.ipk == *owner && c.name == name, "profile card mismatch");
            }
            tx.execute(
                "INSERT INTO peer_profiles(ipk,name,bio,card) VALUES (?1,?2,'',?3)
                ON CONFLICT(ipk) DO UPDATE SET name=excluded.name,card=excluded.card",
                (owner.as_slice(), name, card),
            )?;
            tx.execute("DELETE FROM peer_names WHERE ipk=?1", [owner.as_slice()])?;
        },
        (Field::Bio, Content::Bio(bio)) => {
            ensure!(bio.chars().count() <= 160, "invalid profile bio");
            tx.execute(
                "INSERT INTO peer_profiles(ipk,name,bio,card) VALUES (?1,'',?2,X'')
                ON CONFLICT(ipk) DO UPDATE SET bio=excluded.bio",
                (owner.as_slice(), bio),
            )?;
        },
        (Field::Avatar, Content::Avatar(avif)) => {
            if let Some(bytes) = &avif {
                crate::people::avatar::check_avif(bytes)?;
            }
            tx.execute(
                "INSERT INTO peer_avatars(ipk,avif,updated_at) VALUES (?1,?2,?3)
                ON CONFLICT(ipk) DO UPDATE SET avif=excluded.avif,updated_at=excluded.updated_at",
                (owner.as_slice(), avif, now_ms() / 1000),
            )?;
        },
        _ => bail!("profile field/content mismatch"),
    }
    tx.execute("INSERT INTO profile_fields(owner,field,object,version,withdrawn) VALUES (?1,?2,?3,?4,?5)
        ON CONFLICT(owner,field) DO UPDATE SET version=excluded.version,withdrawn=excluded.withdrawn",
        (owner.as_slice(),value.field.id(),value.object.0.as_slice(),value.version,withdrawn))?;
    tx.commit()?;
    Ok(true)
}

/// The owner took the field away from us: forget what we showed.
fn withdraw(conn: &Connection, owner: &[u8; 32], field: Field) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    match field {
        Field::Name => tx.execute("UPDATE peer_profiles SET name='',card=X'' WHERE ipk=?1", [owner.as_slice()])?,
        Field::Bio => tx.execute("UPDATE peer_profiles SET bio='' WHERE ipk=?1", [owner.as_slice()])?,
        Field::Avatar => tx.execute("UPDATE peer_avatars SET avif=NULL WHERE ipk=?1", [owner.as_slice()])?,
    };
    tx.execute("UPDATE profile_fields SET withdrawn=1 WHERE owner=?1 AND field=?2", (owner.as_slice(), field.id()))?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::proto::device::DeviceAuth;
    fn value(field: Field, version: u64) -> Value {
        Value {
            owner: [1; 32].into(),
            object: [field.id(); 32].into(),
            field,
            version,
            access: [0; 32].into(),
            ciphertext: vec![].into(),
            device: DeviceAuth::from_bytes(&[0; DeviceAuth::LEN]).unwrap(),
            signature: [0; 64].into(),
        }
    }
    #[test]
    fn fields_withdraw_independently_and_failed_transactions_leave_no_high_watermark() {
        let conn = crate::test_support::data::open(store::messages::migrate);
        let name = || Some(Content::Name { name: "Alice".into(), card: vec![] });
        assert!(apply(&conn, &value(Field::Name, 1), name()).unwrap());
        assert!(apply(&conn, &value(Field::Bio, 20), Some(Content::Bio("hello".into()))).unwrap());
        withdraw(&conn, &[1; 32], Field::Name).unwrap();
        assert!(!apply(&conn, &value(Field::Name, 0), name()).unwrap());
        let (n, b): (String, String) = conn
            .query_row("SELECT name,bio FROM peer_profiles", [], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        assert_eq!((n, b), ("".into(), "hello".into()));
        assert!(cached(&conn, &[1; 32], Field::Name).unwrap().unwrap().2);
        assert!(apply(&conn, &value(Field::Name, 1), name()).unwrap(), "a key back restores the same version");
        assert!(!apply(&conn, &value(Field::Name, 1), name()).unwrap());
        conn.execute_batch("CREATE TABLE parent(id INTEGER PRIMARY KEY);
            CREATE TABLE child(id INTEGER REFERENCES parent(id) DEFERRABLE INITIALLY DEFERRED);
            CREATE TRIGGER fail_commit AFTER UPDATE ON peer_profiles BEGIN INSERT INTO child VALUES(1); END;").unwrap();
        assert!(apply(&conn, &value(Field::Name, 3), name()).is_err());
        assert_eq!(cached(&conn, &[1; 32], Field::Name).unwrap().unwrap().1, 1);
        conn.execute_batch("DROP TRIGGER fail_commit;").unwrap();
        assert!(apply(&conn, &value(Field::Name, 3), name()).unwrap());
        let mut other = value(Field::Name, 4);
        other.object = [99; 32].into();
        assert!(apply(&conn, &other, name()).is_err());
        assert!(apply(&conn, &value(Field::Avatar, 1), Some(Content::Bio("wrong".into()))).is_err());
        assert!(cached(&conn, &[1; 32], Field::Avatar).unwrap().is_none());
    }

    #[tokio::test]
    async fn stale_exceptions_cannot_reopen_a_hidden_field() {
        let _scope = crate::test_support::ScopedCore::new();
        let field = ProfileField::Bio;
        let original = profile_sharing(field).unwrap();
        set_profile_sharing(field, ProfileSharing { accepted_contacts: false, excluded: vec![] }).unwrap();
        let edit = ProfileSharing { accepted_contacts: true, excluded: vec![vec![1; 32]] };
        assert!(update_profile_sharing(field, Some(original), edit).is_err());
        assert!(!profile_sharing(field).unwrap().accepted_contacts);
    }

    /// A contact who leaves the audience while holding the current key forces a new one, is told
    /// they lost the field, and everyone left gets the new key.
    #[tokio::test]
    async fn leaving_the_audience_replaces_the_key() {
        let scope = crate::test_support::ScopedCore::new();
        crate::test_support::data::identity(&scope.core.db.identity().lock(), 71);
        let (stay, leave) = ([72; 32], [73; 32]);
        let old = own_key(Field::Bio).unwrap().unwrap();
        let tag = |k: &[u8; 32]| hex::encode(crypto::access(k));
        share_keys(&[stay, leave]).await.unwrap();
        assert_eq!(crate::sync::app_prefs::get(&sent_pref(&leave, Field::Bio)), Some(tag(&old)));
        assert_eq!(own_key(Field::Bio).unwrap().unwrap(), old, "nothing changed, nothing rotates");
        assert!(crate::sync::prefs::collection(&sent_pref(&leave, Field::Bio)).is_some(), "every device knows who holds it");
        set_profile_sharing(ProfileField::Bio, ProfileSharing { accepted_contacts: true, excluded: vec![leave.to_vec()] }).unwrap();
        rotate_leaked().unwrap();
        share_keys(&[stay, leave]).await.unwrap();
        let new = own_key(Field::Bio).unwrap().unwrap();
        assert_ne!(new, old);
        assert_eq!(crate::sync::app_prefs::get(&sent_pref(&stay, Field::Bio)), Some(tag(&new)));
        assert_eq!(crate::sync::app_prefs::get(&sent_pref(&leave, Field::Bio)), None);
        assert_eq!(own_key(Field::Name).unwrap().unwrap(), own_key(Field::Name).unwrap().unwrap());
        assert_eq!(crate::sync::app_prefs::get(&sent_pref(&leave, Field::Name)), Some(tag(&own_key(Field::Name).unwrap().unwrap())));
        let unknown = [74; 32];
        crate::sync::app_prefs::set(&sent_pref(&unknown, Field::Bio), &tag(&new)).unwrap();
        rotate_leaked().unwrap();
        assert_eq!(own_key(Field::Bio).unwrap().unwrap(), new, "a contact not synced here yet hasn't left");
        forgotten(&stay).unwrap();
        assert_ne!(own_key(Field::Bio).unwrap().unwrap(), new, "forgetting someone replaces their key");
        assert_eq!(crate::sync::app_prefs::get(&sent_pref(&stay, Field::Bio)), None);
    }

    #[tokio::test]
    async fn keys_from_a_contact_open_their_fields_and_none_takes_one_away() {
        let scope = crate::test_support::ScopedCore::new();
        let me = crate::test_support::data::identity(&scope.core.db.identity().lock(), 81);
        let _ = me;
        let peer = ed25519_dalek::SigningKey::from_bytes(&[82; 32]);
        let peer_id = peer.verifying_key().to_bytes();
        Contact::save(peer_id, "Peer".into()).unwrap();
        let conv = crate::chats::conversation::Conversation::for_peer(&peer_id).unwrap();
        let key = |k| common::proto::mls_wire::ProfileKeyP { field: Field::Bio, key: k };
        keys_received(conv, peer_id, vec![key(Some([1; 32].into()))]);
        keys_received(conv, peer_id, vec![key(Some([2; 32].into()))]);
        assert_eq!(peer_keys(&peer_id, Field::Bio), vec![[2; 32], [1; 32]]);
        keys_received(conv, [9; 32], vec![key(Some([3; 32].into()))]);
        assert_eq!(peer_keys(&[9; 32], Field::Bio), Vec::<[u8; 32]>::new(), "only the chat's own person");
        let device = DeviceAuth::certify(&peer, 1, peer_id, peer_id);
        let bio = crypto::seal(&device, &peer, Field::Bio, [5; 32], 7, &Content::Bio("hi".into()).ser().unwrap(), &[1; 32]).unwrap();
        let held = peer_keys(&peer_id, Field::Bio);
        let k = held.iter().find(|k| crypto::access(k) == bio.access.0).unwrap();
        let content = Content::deser(&crypto::open(&bio, k).unwrap()).unwrap();
        assert!(apply(&core().db.messages().lock(), &bio, Some(content)).unwrap());
        assert_eq!(crate::people::profile::get(&peer_id).unwrap().bio, "hi");
        keys_received(conv, peer_id, vec![key(None)]);
        assert!(peer_keys(&peer_id, Field::Bio).is_empty());
        assert_eq!(crate::people::profile::get(&peer_id).unwrap().bio, "");
    }

    #[tokio::test]
        async fn reconciliation_recovers_lost_ack_switches_relays_and_cancels_without_dispatches() {
        use crate::test_support::{ScopedCore, data, net};
        use ed25519_dalek::SigningKey;
        use std::sync::Arc;
        let scope = ScopedCore::new();
        let me = data::identity(&scope.core.db.identity().lock(), 71);
        let peer = SigningKey::from_bytes(&[72; 32]);
        let peer_id = peer.verifying_key().to_bytes();
        Contact::save(peer_id, "Peer".into()).unwrap();
        let their_key = [74; 32];
        crate::sync::app_prefs::set(&peer_pref(&peer_id, Field::Name), &hex::encode(their_key)).unwrap();
        let their_name = crypto::seal(
            &DeviceAuth::certify(&peer, 1, peer_id, peer_id),
            &peer,
            Field::Name,
            [73; 32],
            1,
            &Content::Name { name: "Peer name".into(), card: vec![] }.ser().unwrap(),
            &their_key,
        )
        .unwrap();
        let publications = Arc::new(parking_lot::Mutex::new(BTreeMap::<u8, Value>::new()));
        let sent = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        use common::proto::client_rel::{
            CHandshakePacket, SHandshakePacket, ServerHandshakeResultP,
        };
        use common::quic::protorole::ProtoRole;
        let (endpoint, roots) = net::server(ProtoRole::Client);
        let relay = crate::net::relays::Relay {
            id: "localhost".into(),
            host: "127.0.0.1".into(),
            port: endpoint.local_addr().unwrap().port(),
            pubkey: None,
            assist: false,
        };
        assert!(
            scope
                .core
                .net
                .set(crate::state::Net {
                    endpoint: net::client_endpoint(),
                    dialer: crate::net::dialer::ClientConfigs {
                        quic: net::client_config(ProtoRole::Client, &roots),
                        roots
                    },
                    seeds: vec![],
                })
                .is_ok()
        );
        scope.core.db.network().lock().execute(
            "INSERT INTO relays(id,host,port,protocol_version,window_start,last_seen) VALUES ('localhost','127.0.0.1',?1,?2,0,0)",
            (relay.port, common::PROTOCOL_VERSION),
        ).unwrap();
        let task = tokio::spawn({
            let publications = publications.clone();
            let sent = sent.clone();
            async move {
                let mut lose_ack = true;
                while let Some(incoming) = endpoint.accept().await {
                    let theirs = incoming.await.unwrap();
                    let (mut tx, mut rx) = theirs.accept_bi().await.unwrap();
                    let CHandshakePacket::Hello { device, .. } =
                        CHandshakePacket::unpack(&mut rx).await.unwrap()
                    else {
                        panic!("hello")
                    };
                    let nonce = [8; 32];
                    SHandshakePacket::Challenge { nonce: nonce.into() }
                        .send(&mut tx)
                        .await
                        .unwrap();
                    let CHandshakePacket::Proof { sig } =
                        CHandshakePacket::unpack(&mut rx).await.unwrap()
                    else {
                        panic!("proof")
                    };
                    common::crypto::verify_ed25519(
                        &device.device_pk.0,
                        &common::proto::client_rel::client_auth_message(
                            &nonce,
                            &common::quic::client_auth_binding(&theirs).unwrap(),
                        ),
                        &sig.0,
                    )
                    .unwrap();
                    SHandshakePacket::HandshakeResult(ServerHandshakeResultP::Accept {
                        timestamp: common::utils::now_secs(),
                        relay_node_id: None,
                        assist: false,
                        turn_port: None,
                    })
                    .send(&mut tx)
                    .await
                    .unwrap();
                    tx.finish().unwrap();
                    while let Ok((mut tx, mut rx)) = theirs.accept_bi().await {
                        let packet = CRelayPacket::unpack(&mut rx).await.unwrap();
                        let response = match packet {
                            CRelayPacket::ServiceCapabilities => {
                                let support = common::contracts::Support::new([(
                                    services::PROFILE_STORE,
                                    vec![services::PROFILE_STORE_VERSION],
                                )])
                                .unwrap();
                                SRelayPacket::ServiceCapabilities {
                                    supported: support.encode().into(),
                                }
                            },
                            CRelayPacket::Profile(request) => {
                                SRelayPacket::Profile(match request {
                                    Request::Head { field } => Response::Head(
                                        publications
                                            .lock()
                                            .get(&field.id())
                                            .map(|p| (p.object, p.version)),
                                    ),
                                    Request::Publish(p) => {
                                        sent.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                        publications.lock().insert(p.field.id(), p);
                                        if lose_ack {
                                            lose_ack = false;
                                            tx.reset(0u32.into()).unwrap();
                                            continue;
                                        }
                                        Response::Accepted
                                    },
                                    Request::Fetch { owner, field, known_version, access } => {
                                        if owner.0 != peer_id {
                                            publications.lock().get(&field.id()).cloned().map_or(Response::Missing, Response::Value)
                                        } else if field != Field::Name {
                                            Response::Missing
                                        } else if !access.contains(&their_name.access) {
                                            Response::Rotated
                                        } else if known_version == Some(1) {
                                            Response::Unchanged
                                        } else {
                                            Response::Value(their_name.clone())
                                        }
                                    },
                                })
                            },
                            other => panic!("profile reconciliation must not dispatch: {other:?}"),
                        };
                        response.send(&mut tx).await.unwrap();
                        tx.finish().unwrap();
                    }
                }
            }
        });
        let primary = Arc::new(
            crate::net::server::Session::connect_profile(relay, me.verifying_key()).await.unwrap(),
        );
        scope.core.publish(primary.clone());
        assert!(reconcile().await.is_err(), "first publication loses its ACK after storage");
        let first = publications.lock()[&Field::Name.id()].clone();
        reconcile().await.unwrap();
        assert_eq!(
            publications.lock()[&Field::Name.id()],
            first,
            "retry preserves accepted bytes and version"
        );
        assert_eq!(sent.load(std::sync::atomic::Ordering::Relaxed), 3);
        assert_eq!(crate::people::profile::get(&peer_id).unwrap().name, "Peer name");
        reconcile().await.unwrap();
        assert_eq!(sent.load(std::sync::atomic::Ordering::Relaxed), 3, "no unchanged uploads");
        Identity::set_details("First edit", "").unwrap();
        Identity::set_details("Latest edit", "").unwrap();
        reconcile().await.unwrap();
        assert_eq!(
            sent.load(std::sync::atomic::Ordering::Relaxed),
            4,
            "only the changed name is published"
        );
        let latest = publications.lock()[&Field::Name.id()].clone();
        let content =
            Content::deser(&crypto::open(&latest, &own_key(Field::Name).unwrap().unwrap()).unwrap()).unwrap();
        assert!(matches!(content,Content::Name { name,.. } if name == "Latest edit"));
        // Messaging reconnects elsewhere. Withdrawals must still reach the original host.
        let (other, _other_relay) = net::connection().await;
        let messaging = Arc::new(net::session(other));
        scope.core.publish(messaging.clone());
        primary.conn.close(0u32.into(), b"switch-relay");
        Identity::set_details("After the switch", "").unwrap();
        reconcile().await.unwrap();
        assert_eq!(sent.load(std::sync::atomic::Ordering::Relaxed), 5, "the original host gets it");
        assert_eq!(host(&me.verifying_key().to_bytes()).unwrap().as_deref(), Some("localhost"));
        assert!(messaging.conn.close_reason().is_none());
        assert_eq!(scope.core.session().unwrap().conn.stable_id(), messaging.conn.stable_id());
        // Cancelling a pass closes its temporary transport, including when another clone exists.
        let (opened, connection) = tokio::sync::oneshot::channel();
        let owner = me.verifying_key().to_bytes();
        let pass = tokio::spawn(async move {
            let _update = core().profile_update.lock().await;
            let service = session(&owner, Some("localhost")).await.unwrap().unwrap();
            opened.send(service.conn.clone()).unwrap();
            std::future::pending::<()>().await;
            drop(service);
        });
        let connection = connection.await.unwrap();
        pass.abort();
        assert!(pass.await.unwrap_err().is_cancelled());
        tokio::time::timeout(Duration::from_secs(5), connection.closed()).await.unwrap();
        assert!(messaging.conn.close_reason().is_none());
        task.abort();
    }
}
