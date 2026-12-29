//! This device's key and certificate, our device list, and the lists of everyone we talk to.

use anyhow::Result;
use anyhow::anyhow;
use common::crypto::get_signing_key;
use common::crypto::sign::derive_p2p_tls_key;
use common::proto::Sender as _;
use common::proto::client_rel::CRelayPacket;
use common::proto::client_rel::SRelayPacket;
use common::proto::device::DeviceAuth;
use common::proto::device::DeviceEntry;
use common::proto::device::DeviceId;
use common::proto::device::DeviceKind;
use common::proto::device::DeviceList;
use common::proto::pack::Unpacker as _;
use common::types::bytes::Bytes;
use common::utils::now_ms;
use ed25519_dalek::Signature;
use ed25519_dalek::Signer as _;
use ed25519_dalek::SigningKey;
use parking_lot::Mutex;
use rusqlite::Connection;
use rusqlite::OptionalExtension as _;

use crate::account::identity::Identity;
use crate::account::identity::cached_or_open;
use crate::state::core;

pub mod channel;
pub mod link;

/// Signs everything except device certificates and the device list.
pub struct ThisDevice {
    pub auth: DeviceAuth,
    key:      SigningKey,
}

impl ThisDevice {
    /// Main mints its own device on first use.
    pub fn get() -> Result<Self> {
        let stored = Self::auth_tx(&core().db.identity().lock())?;
        let auth = match stored {
            Some(auth) => auth,
            None => mint_main_device()?,
        };
        let secret = cached_or_open(&core().dsk, auth.device_pk.0, || {
            let store = core().secure_store.get().ok_or(anyhow!("API is not initialized"))?;
            let sealed: Vec<u8> = core().db.identity().lock().query_row(
                "SELECT enc_dsk FROM identity WHERE id = 0",
                [],
                |r| r.get(0),
            )?;
            let secret = store.open(sealed).map_err(|e| anyhow!("open failed: {e}"))?;
            secret.try_into().map_err(|_| anyhow!("device secret has the wrong length"))
        })?;
        let key = SigningKey::from_bytes(&secret);
        anyhow::ensure!(key.verifying_key().to_bytes() == auth.device_pk.0, "device secret mismatch");
        Ok(Self { auth, key })
    }

    /// This device, refusing when local state belongs to another identity.
    pub(crate) fn for_ipk(expected: &[u8; 32]) -> Result<Self> {
        let device = Self::get()?;
        anyhow::ensure!(device.ipk() == *expected, "device belongs to another identity");
        Ok(device)
    }

    #[cfg(test)]
    pub(crate) fn from_parts(auth: DeviceAuth, key: SigningKey) -> Self {
        Self { auth, key }
    }

    pub(crate) fn auth_tx(conn: &Connection) -> Result<Option<DeviceAuth>> {
        let bytes: Option<Vec<u8>> = conn
            .query_row("SELECT device_auth FROM identity WHERE id = 0", [], |r| r.get(0))
            .optional()?
            .flatten();
        Ok(bytes.and_then(|b| DeviceAuth::from_bytes(&b)))
    }

    pub fn ipk(&self) -> [u8; 32] {
        self.auth.ipk.0
    }

    pub fn id(&self) -> DeviceId {
        self.auth.device_id
    }


    /// For sends that sign many times; drop it promptly.
    pub fn key(&self) -> &SigningKey {
        &self.key
    }

    /// TLS-only, so rustls never signs with the device key.
    pub fn tls_key(&self) -> SigningKey {
        derive_p2p_tls_key(self.key.as_bytes(), &self.auth.device_pk.0)
    }
}

pub(crate) fn tls_public(device: &SigningKey) -> [u8; 32] {
    derive_p2p_tls_key(device.as_bytes(), device.verifying_key().as_bytes()).verifying_key().to_bytes()
}

/// A certificate for `device` under the identity key, which only main holds.
pub(crate) fn certify(id: DeviceId, device_pk: [u8; 32], tls_pk: [u8; 32]) -> Result<DeviceAuth> {
    let secret = Identity::secret_key_with_manager()?;
    Ok(DeviceAuth::certify(&SigningKey::from_bytes(&secret), id, device_pk, tls_pk))
}

/// `list` with its signature, by the identity key.
pub(crate) fn sign_list(mut list: DeviceList) -> Result<DeviceList> {
    let secret = Identity::secret_key_with_manager()?;
    let isk = SigningKey::from_bytes(&secret);
    list.sig = Bytes(isk.sign(&list.signing_input()).to_bytes());
    Ok(list)
}

/// Main's own device and the first list, naming only it. Ids continue above any list we hold.
fn mint_main_device() -> Result<DeviceAuth> {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock();
    if let Some(auth) = ThisDevice::auth_tx(&core().db.identity().lock())? {
        return Ok(auth);
    }
    let store = core().secure_store.get().ok_or(anyhow!("API is not initialized"))?;
    let previous = own_list();
    let id = previous.as_ref().map_or(1, |l| l.max_id + 1);
    let device = get_signing_key();
    let auth = certify(id, device.verifying_key().to_bytes(), tls_public(&device))?;
    let sealed = store.seal(device.as_bytes().to_vec()).map_err(|e| anyhow!("seal failed: {e}"))?;
    let list = sign_list(DeviceList {
        ipk:       auth.ipk,
        // A restore's first list is older than any the relays may have, so theirs is adopted first.
        version:   previous.as_ref().map_or(!restoring() as u64, |l| l.version + 1),
        devices:   vec![DeviceEntry {
            device_id: id,
            device_pk: auth.device_pk,
            tls_pk:    auth.tls_pk,
            kind:      if cfg!(any(target_os = "android", target_os = "ios")) { DeviceKind::Phone } else { DeviceKind::Desktop },
            name:      String::new(),
            added_at:  now_ms(),
        }],
        max_id:    id,
        issued_at: now_ms(),
        sig:       Bytes([0; 64]),
    })?;
    core().db.identity().lock().execute(
        "UPDATE identity SET device_auth = ?1, enc_dsk = ?2, device_list = ?3 WHERE id = 0",
        rusqlite::params![&auth.to_bytes()[..], sealed, postcard::to_allocvec(&list)?],
    )?;
    Ok(auth)
}

/// What a linked device needs that main derives from the identity key, which never leaves main.
#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub struct AccountSecrets {
    pub backup_key: [u8; 32],
    pub generation: u32,
    pub hidden_key: [u8; 32],
}

impl Drop for AccountSecrets {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.backup_key);
        zeroize::Zeroize::zeroize(&mut self.hidden_key);
    }
}

#[derive(serde::Deserialize)]
struct LegacySecrets {
    backup_key: [u8; 32],
    generation: u32,
}

impl Drop for LegacySecrets {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.backup_key);
    }
}

pub(crate) fn account_secrets() -> Result<AccountSecrets> {
    let store = core().secure_store.get().ok_or(anyhow!("API is not initialized"))?;
    let sealed: Option<Vec<u8>> = core().db.identity().lock().query_row(
        "SELECT enc_secrets FROM identity WHERE id = 0",
        [],
        |r| r.get(0),
    )?;
    let sealed = sealed.ok_or(anyhow!("this device was not given the account secrets"))?;
    let plain = zeroize::Zeroizing::new(store.open(sealed).map_err(|e| anyhow!("open failed: {e}"))?);
    // Older links carry only the backup key, or the key and generation before the hidden-chat
    // key joined them. They work without it until linked again.
    if let Ok(secrets) = postcard::from_bytes(&plain) {
        return Ok(secrets);
    }
    if let Ok(old) = postcard::from_bytes::<LegacySecrets>(&plain) {
        return Ok(AccountSecrets { backup_key: old.backup_key, generation: old.generation, hidden_key: [0; 32] });
    }
    let key: zeroize::Zeroizing<[u8; 32]> = zeroize::Zeroizing::new(postcard::from_bytes(&plain)?);
    Ok(AccountSecrets { backup_key: *key, generation: 0, hidden_key: [0; 32] })
}

pub(crate) fn store_account_secrets(secrets: &AccountSecrets) -> Result<()> {
    let store = core().secure_store.get().ok_or(anyhow!("API is not initialized"))?;
    let plain = zeroize::Zeroizing::new(postcard::to_allocvec(secrets)?);
    let sealed = store.seal(plain.to_vec()).map_err(|e| anyhow!("seal failed: {e}"))?;
    core().db.identity().lock().execute("UPDATE identity SET enc_secrets = ?1 WHERE id = 0", [sealed])?;
    *core().hidden.write() = None;
    Ok(())
}

/// Main holds the identity key; a linked device stores none.
pub fn is_main() -> bool {
    core()
        .db
        .identity()
        .lock()
        .query_row("SELECT length(enc_isk) > 0 FROM identity WHERE id = 0", [], |r| r.get(0))
        .unwrap_or(false)
}

pub fn own_list() -> Option<DeviceList> {
    own_list_tx(&core().db.identity().lock())
}

fn own_list_tx(conn: &Connection) -> Option<DeviceList> {
    let bytes: Vec<u8> = conn
        .query_row("SELECT device_list FROM identity WHERE id = 0", [], |r| r.get(0))
        .ok()
        .flatten()?;
    postcard::from_bytes(&bytes).ok()
}

/// Replaces our list when `list` is a newer one of ours.
pub fn store_own_list(list: &DeviceList) -> Result<bool> {
    let ours = Identity::local_ipk().ok_or(anyhow!("no identity"))?;
    if list.ipk.0 != ours || !list.verify() || own_list().is_some_and(|l| !list.newer_than(&l)) {
        return Ok(false);
    }
    if note_removal(list) {
        return Ok(false);
    }
    core().db.identity().lock().execute(
        "UPDATE identity SET device_list = ?1 WHERE id = 0",
        [postcard::to_allocvec(list)?],
    )?;
    crate::devices::channel::list_changed();
    Ok(true)
}

/// Why this device left the account. `by` is main's name when main removed it; none means the
/// account was restored on another device.
#[derive(uniffi::Record, Debug, Clone)]
pub struct Removal {
    pub by: Option<String>,
}

/// The `tests` crate plays a modified client that ignores its removal, to prove the relays and
/// peers cut it off anyway. No app build has it.
fn ignores_removal() -> bool {
    cfg!(feature = "host-tests") && std::env::var_os("PROMTUZ_IGNORE_REMOVAL").is_some()
}

pub fn removal() -> Option<Removal> {
    if ignores_removal() {
        return None;
    }
    core()
        .db
        .identity()
        .lock()
        .query_row("SELECT removed_by FROM identity WHERE id = 0 AND removed_at IS NOT NULL", [], |r| {
            Ok(Removal { by: r.get(0)? })
        })
        .ok()
}

/// Records the removal when `list` is a verified, newer list of ours that leaves this device out.
/// True when it does; the connection then stops for good.
pub(crate) fn note_removal(list: &DeviceList) -> bool {
    if ignores_removal() {
        return false;
    }
    let Ok(device) = ThisDevice::get() else { return false };
    if list.ipk.0 == device.ipk() && !list.lists(&device.auth) && list.verify() && adopt_after_restore(list) {
        return false;
    }
    let known = own_list();
    if list.ipk.0 != device.ipk()
        || list.lists(&device.auth)
        || !list.verify()
        || known.as_ref().is_some_and(|l| !list.newer_than(l))
    {
        return false;
    }
    // Main still heads the list only when it removed us; anything else is a restore elsewhere.
    let main = known.as_ref().and_then(|l| l.devices.first()).map(|e| e.device_pk);
    let by = list
        .devices
        .first()
        .filter(|e| !is_main() && Some(e.device_pk) == main)
        .map(|e| e.name.clone());
    log::warn!("DEVICES: this device is no longer on the account ({})", if by.is_some() { "removed" } else { "restored elsewhere" });
    let _ = core().db.identity().lock().execute(
        "UPDATE identity SET removed_at = ?1, removed_by = ?2 WHERE id = 0",
        rusqlite::params![now_ms() as i64, by],
    );
    if let Some(session) = core().session() {
        session.conn.close(quinn::VarInt::from_u32(0), b"device removed");
    }
    crate::events::Emittable::emit(crate::events::connection::ConnectionState::Removed);
    true
}

/// A phrase restore minted a first list the relays don't know. Starting over above theirs gives this
/// device a new id and key, and the next handshake carries the newer list. True when it did.
fn adopt_after_restore(list: &DeviceList) -> bool {
    let db = core().db.identity().lock();
    let restored: bool = db.query_row("SELECT restored FROM identity WHERE id = 0", [], |r| r.get(0)).unwrap_or(false);
    if !restored || own_list_tx(&db).is_some_and(|own| own.newer_than(list)) {
        return false;
    }
    log::info!("DEVICES: restored; starting above the relays' list v{}", list.version);
    let Ok(bytes) = postcard::to_allocvec(list) else { return false };
    db.execute(
        "UPDATE identity SET device_list = ?1, device_auth = NULL, enc_dsk = NULL WHERE id = 0",
        [bytes],
    )
    .is_ok()
}

fn restoring() -> bool {
    core().db.identity().lock().query_row("SELECT restored FROM identity WHERE id = 0", [], |r| r.get(0)).unwrap_or(false)
}

fn restore_settled() {
    let _ = core().db.identity().lock().execute("UPDATE identity SET restored = 0 WHERE id = 0", []);
}

pub fn peer_list(ipk: &[u8; 32]) -> Option<DeviceList> {
    peer_list_tx(&core().db.identity().lock(), ipk)
}

fn peer_list_tx(conn: &Connection, ipk: &[u8; 32]) -> Option<DeviceList> {
    if Identity::local_ipk_tx(conn).as_ref() == Some(ipk) {
        return own_list_tx(conn);
    }
    let bytes: Vec<u8> = conn
        .query_row("SELECT list FROM peer_device_list WHERE ipk = ?1", [ipk], |r| r.get(0))
        .ok()?;
    postcard::from_bytes(&bytes).ok()
}

/// Keeps `list` when it verifies and replaces an older one. True when it was new.
pub fn store_peer_list(list: &DeviceList) -> Result<bool> {
    if Identity::local_ipk() == Some(list.ipk.0) {
        return store_own_list(list);
    }
    if !list.verify() || peer_list(&list.ipk.0).is_some_and(|l| !list.newer_than(&l)) {
        return Ok(false);
    }
    core().db.identity().lock().execute(
        "INSERT INTO peer_device_list(ipk, list, fetched_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(ipk) DO UPDATE SET list = excluded.list, fetched_at = excluded.fetched_at",
        rusqlite::params![&list.ipk.0[..], postcard::to_allocvec(list)?, now_ms()],
    )?;
    Ok(true)
}

/// Whether `auth` may act now: cert-valid and in the newest list we hold for its identity.
/// `None` when we hold no list for it, so the caller can fetch one.
pub fn listed(auth: &DeviceAuth) -> Option<bool> {
    listed_tx(&core().db.identity().lock(), auth)
}

pub(crate) fn listed_tx(conn: &Connection, auth: &DeviceAuth) -> Option<bool> {
    if !auth.cert_valid() {
        return Some(false);
    }
    peer_list_tx(conn, &auth.ipk.0).map(|l| l.lists(auth))
}

/// So the relay can tell when every device has a message and track removals.
pub async fn publish_own_list(session: &crate::net::server::Session) -> Result<bool> {
    let Some(list) = own_list() else { return Ok(false) };
    let version = list.version;
    match request(session, CRelayPacket::PublishDeviceList(list)).await? {
        SRelayPacket::DeviceListAck { accepted } => {
            // Only a relay that took our list ends a restore; an Accept alone may come from one
            // that knows no list at all.
            if accepted {
                if restoring() {
                    crate::account::backup::after_restore(version);
                }
                restore_settled();
            }
            Ok(accepted)
        },
        other => anyhow::bail!("unexpected reply to a device list: {other:?}"),
    }
}

/// The newest list the relays hold for `ipk`, kept when it is newer than ours.
pub async fn refresh_peer_list(ipk: [u8; 32]) -> Result<Option<DeviceList>> {
    let session = core().session().ok_or(anyhow!("offline"))?;
    let SRelayPacket::DeviceList(list) =
        request(&session, CRelayPacket::FetchDeviceList { ipk: Bytes(ipk) }).await?
    else {
        anyhow::bail!("unexpected reply to a device list fetch");
    };
    if let Some(list) = list.as_ref().filter(|l| l.ipk.0 == ipk) {
        store_peer_list(list)?;
    }
    core().db.identity().lock().execute(
        "UPDATE peer_device_list SET fetched_at = ?2 WHERE ipk = ?1",
        rusqlite::params![&ipk[..], now_ms()],
    )?;
    Ok(peer_list(&ipk))
}

/// Lists older than a day, so removals spread even when no chat carries them.
pub async fn refresh_stale_peer_lists() {
    const DAY_MS: u64 = 24 * 60 * 60 * 1000;
    let fresh_since = now_ms().saturating_sub(DAY_MS) as i64;
    for contact in crate::people::contact::Contact::list() {
        let fresh = core()
            .db
            .identity()
            .lock()
            .query_row(
                "SELECT 1 FROM peer_device_list WHERE ipk = ?1 AND fetched_at > ?2",
                rusqlite::params![&contact.ipk[..], fresh_since],
                |_| Ok(()),
            )
            .is_ok();
        if !fresh && let Err(e) = refresh_peer_list(contact.ipk).await {
            log::debug!("DEVICES: refreshing a contact's list failed: {e}");
            return;
        }
    }
}

async fn request(session: &crate::net::server::Session, packet: CRelayPacket) -> Result<SRelayPacket> {
    let exchange = async {
        let (mut tx, mut rx) = session.conn.open_bi().await?;
        packet.send(&mut tx).await?;
        let _ = tx.finish();
        anyhow::Ok(SRelayPacket::unpack(&mut rx).await?)
    };
    tokio::time::timeout(std::time::Duration::from_secs(15), exchange).await?
}

impl ed25519_dalek::Signer<Signature> for ThisDevice {
    fn try_sign(&self, msg: &[u8]) -> std::result::Result<Signature, ed25519_dalek::SignatureError> {
        self.key.try_sign(msg)
    }
}
