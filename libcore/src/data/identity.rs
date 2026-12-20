use anyhow::Result;
use anyhow::anyhow;
use common::crypto::PublicKey;
use common::crypto::SecretKey;
use common::crypto::get_signing_key;
use common::crypto::verify_ed25519;
use common::proto::mls_wire::Invite;
use common::proto::mls_wire::MLS_WIRE_VERSION;
use common::proto::mls_wire::WELCOME_LIFETIME_MS;
use common::proto::mls_wire::invite_signing_input;
use common::utils::now_ms;
use ed25519_dalek::Signer;
use ed25519_dalek::SigningKey;
use parking_lot::RwLock;
use unicode_normalization::UnicodeNormalization;
use zeroize::Zeroizing;

use crate::db::identity::IdentityRow;
use crate::state::core;

/// Covers async Welcome delivery and a reconnect while bounding a shoulder-surfed QR.
const INVITE_TTL_MS: u64 = 10 * 60 * 1000;

/// Keyed by IPK, so a restore misses; the ~1s StrongBox open runs once per launch. Accepted
/// exposure: the isk already exists raw in platform escrow and as a phrase.
pub(crate) struct CachedIsk {
    ipk:    [u8; 32],
    secret: Zeroizing<[u8; 32]>,
}

pub(super) fn cached_or_open(
    cache: &RwLock<Option<CachedIsk>>,
    current_ipk: [u8; 32],
    open: impl FnOnce() -> Result<[u8; 32]>,
) -> Result<Zeroizing<SecretKey>> {
    if let Some(c) = cache.read().as_ref()
        && c.ipk == current_ipk
    {
        return Ok(Zeroizing::new(SecretKey::from(*c.secret)));
    }
    let mut guard = cache.write();
    if let Some(c) = guard.as_ref()
        && c.ipk == current_ipk
    {
        return Ok(Zeroizing::new(SecretKey::from(*c.secret)));
    }
    let secret = open()?;
    *guard = Some(CachedIsk { ipk: current_ipk, secret: Zeroizing::new(secret) });
    Ok(Zeroizing::new(SecretKey::from(secret)))
}

pub(super) fn cached_bytes(
    cache: &RwLock<Option<CachedIsk>>,
    current_ipk: [u8; 32],
    open: impl FnOnce() -> Result<[u8; 32]>,
) -> Result<Zeroizing<[u8; 32]>> {
    if let Some(c) = cache.read().as_ref()
        && c.ipk == current_ipk
    {
        return Ok(Zeroizing::new(*c.secret));
    }
    let mut guard = cache.write();
    if let Some(c) = guard.as_ref()
        && c.ipk == current_ipk
    {
        return Ok(Zeroizing::new(*c.secret));
    }
    let secret = open()?;
    *guard = Some(CachedIsk { ipk: current_ipk, secret: Zeroizing::new(secret) });
    Ok(Zeroizing::new(secret))
}

pub struct Identity {
    inner: IdentityRow,
}

impl Identity {
    pub fn ipk(&self) -> [u8; 32] {
        self.inner.ipk
    }

    pub fn name(&self) -> String {
        self.inner.name.clone()
    }

    pub fn get() -> Option<Self> {
        let conn = core().db.identity().lock();
        conn.query_row("SELECT * FROM identity WHERE id = 0", [], IdentityRow::from_row)
            .ok()
            .map(|ir| Self { inner: ir })
    }

    pub fn local_ipk() -> Option<[u8; 32]> {
        Self::local_ipk_tx(&core().db.identity().lock())
    }

    pub(crate) fn local_ipk_tx(conn: &rusqlite::Connection) -> Option<[u8; 32]> {
        conn.query_row("SELECT ipk FROM identity WHERE id = 0", [], |r| r.get(0)).ok()
    }

    pub fn save(identity: IdentityRow) -> rusqlite::Result<Self> {
        let conn = core().db.identity().lock();

        conn.execute(
            "INSERT INTO identity (
                    id, ipk, enc_isk, created_at, name, avatar, bio
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7);",
            (
                identity.id,
                identity.ipk,
                identity.enc_isk.clone(),
                identity.created_at,
                identity.name.clone(),
                identity.avatar.clone(),
                identity.bio.clone(),
            ),
        )?;

        Ok(Identity { inner: identity })
    }

    pub fn create(name: &str) -> Result<()> {
        let name = validate_nickname(name).map_err(|e| anyhow!(e))?;
        let store = core().secure_store.get().ok_or(anyhow!("API is not initialized"))?;

        let isk = get_signing_key();
        let ipk = isk.verifying_key();
        let enc_isk =
            store.seal(isk.as_bytes().to_vec()).map_err(|e| anyhow!("seal failed: {e}"))?;

        Identity::save(IdentityRow {
            id: 0,
            ipk: ipk.to_bytes(),
            enc_isk,
            created_at: now_ms(),
            name,
            avatar: None,
            bio: String::new(),
        })?;
        Ok(())
    }

    pub fn details(&self) -> crate::data::peer_profile::Profile {
        crate::data::peer_profile::Profile {
            name: self.name(), bio: self.inner.bio.clone(),
            card: super::device::ThisDevice::for_ipk(&self.ipk())
                .and_then(|d| crate::contact_card::make_card(&d, self.name()))
                .unwrap_or_default(),
        }
    }

    pub fn set_details(name: &str, bio: &str) -> Result<()> {
        set_details_tx(&core().db.identity().lock(), name, bio)?;
        crate::profile_sync::store::wake();
        crate::data::peer_avatar::notify_changed();
        Ok(())
    }

    pub fn avatar(&self) -> Option<Vec<u8>> {
        self.inner.avatar.clone()
    }

    pub fn set_avatar(avif: Option<&[u8]>) -> Result<()> {
        set_avatar_tx(&core().db.identity().lock(), avif)?;
        crate::data::peer_avatar::notify_changed();
        crate::profile_sync::store::wake();
        Ok(())
    }

    pub(super) fn restore(isk: &[u8; 32], name: &str) -> Result<()> {
        if Identity::get().is_some() {
            return Err(anyhow!("an identity already exists; restore requires a fresh install"));
        }
        let name = validate_nickname(name).map_err(|e| anyhow!(e))?;
        let store = core().secure_store.get().ok_or(anyhow!("API is not initialized"))?;

        let ipk = SigningKey::from_bytes(isk).verifying_key();
        let enc_isk = store.seal(isk.to_vec()).map_err(|e| anyhow!("seal failed: {e}"))?;

        Identity::save(IdentityRow {
            id: 0,
            ipk: ipk.to_bytes(),
            enc_isk,
            created_at: now_ms(),
            name,
            avatar: None,
            bio: String::new(),
        })?;
        core().db.identity().lock().execute("UPDATE identity SET restored = 1 WHERE id = 0", [])?;
        Ok(())
    }

    /// A bearer invite: whoever holds it may add us until it expires.
    pub fn mint_invite() -> Result<Invite> {
        let id: [u8; 16] = rand::random();
        let expiry_ms = now_ms() + INVITE_TTL_MS;

        let msg = invite_signing_input(MLS_WIRE_VERSION, &id, expiry_ms);
        let sig = super::device::ThisDevice::get()?.sign(&msg);

        Ok(Invite { id: id.into(), expiry_ms, sig: sig.to_bytes().into() })
    }

    /// The whole anti-spam gate for pairing; no server is trusted. Callers spend the invite only on
    /// success, so a failed accept does not burn it.
    pub fn verify_invite(invite: &Invite) -> bool {
        let Some(our_ipk) = Identity::local_ipk() else {
            return false;
        };
        // `expiry_ms` is scan-time freshness. Accepting also allows for a pairing Welcome that sat
        // in the home stash for up to WELCOME_LIFETIME_MS.
        if now_ms() >= Self::invite_unusable_at(invite) {
            return false;
        }
        if Self::invite_is_spent(&invite.id.0) {
            return false;
        }
        // Only our own devices read an invite, so the QR carries no certificate.
        let msg = invite_signing_input(MLS_WIRE_VERSION, &invite.id.0, invite.expiry_ms);
        super::device::own_list().is_some_and(|l| {
            l.ipk.0 == our_ipk
                && l.devices.iter().any(|d| verify_ed25519(&d.device_pk.0, &msg, &invite.sig.0).is_ok())
        })
    }

    fn invite_unusable_at(invite: &Invite) -> u64 {
        invite.expiry_ms.saturating_add(WELCOME_LIFETIME_MS)
    }

    fn invite_is_spent(id: &[u8; 16]) -> bool {
        let conn = core().db.identity().lock();
        conn.query_row("SELECT 1 FROM spent_invite WHERE id = ?1", [&id[..]], |_| Ok(()))
            .is_ok()
    }

    pub fn spend_invite(invite: &Invite) {
        let conn = core().db.identity().lock();
        let now = now_ms();
        let _ = conn.execute("DELETE FROM spent_invite WHERE unusable_at_ms <= ?1", [now]);
        let _ = conn.execute(
            "INSERT OR IGNORE INTO spent_invite(id, unusable_at_ms) VALUES (?1, ?2)",
            rusqlite::params![&invite.id.0[..], Self::invite_unusable_at(invite)],
        );
        drop(conn);
        crate::sync::invites::spent(&invite.id.0, Self::invite_unusable_at(invite));
    }

    pub fn public_key() -> rusqlite::Result<PublicKey> {
        let conn = core().db.identity().lock();
        conn.query_one("SELECT ipk FROM identity WHERE id = 0", [], |row| {
            row.get("ipk")
                .map(|k: [u8; 32]| PublicKey::from_bytes(&k).expect("not a ed25519 public key"))
        })
    }

    /// `pub(super)`, so the raw secret bytes never leave `data`.
    pub(super) fn secret_key_with_manager() -> Result<Zeroizing<SecretKey>> {
        let current_ipk = Identity::public_key()?.to_bytes();
        cached_or_open(&core().isk, current_ipk, || {
            let store = core().secure_store.get().ok_or(anyhow!("API is not initialized"))?;
            let eisk: Vec<u8> =
                core().db.identity().lock().query_one("SELECT enc_isk FROM identity WHERE id = 0", [], |r| r.get(0))?;
            anyhow::ensure!(!eisk.is_empty(), "only the main device holds the identity key");
            let secret = store.open(eisk).map_err(|e| anyhow!("identity key unreadable: {e}"))?;
            secret.try_into().map_err(|_| anyhow!("identity key is malformed"))
        })
    }
}

/// Hashed from the identity seed, which a quantum attacker can't recover from the public key.
/// Main derives it; a linked device was handed it in its account secrets when linked.
pub(crate) fn hidden_key() -> Result<Zeroizing<[u8; 32]>> {
    if crate::data::device::is_main() {
        let secret = Identity::secret_key_with_manager()?;
        return Ok(Zeroizing::new(blake3::derive_key("promtuz 2026-12 hidden chat key", &*secret)));
    }
    let ipk = Identity::local_ipk().ok_or_else(|| anyhow!("no identity"))?;
    cached_bytes(&core().hidden, ipk, || {
        let secrets = crate::data::device::account_secrets()?;
        if secrets.hidden_key == [0; 32] {
            return Err(anyhow!("Link this device again to open hidden chats"));
        }
        Ok(secrets.hidden_key)
    })
}

/// X25519 between our identity and `peer`, so both sides derive the same value and nobody else can.
pub(crate) fn shared_with(peer: &[u8; 32]) -> Result<Zeroizing<[u8; 32]>> {
    let secret = Identity::secret_key_with_manager()?;
    let ours = SigningKey::from_bytes(&secret).to_scalar_bytes();
    let theirs = ed25519_dalek::VerifyingKey::from_bytes(peer)?.to_montgomery();
    Ok(Zeroizing::new(theirs.mul_clamped(ours).to_bytes()))
}

pub(crate) struct LegacyHiddenMarker(Zeroizing<[u8; 32]>);
impl LegacyHiddenMarker {
    pub(crate) fn load() -> Option<Self> {
        crate::data::device::is_main()
            .then(|| Identity::secret_key_with_manager().ok().map(Self))
            .flatten()
    }
    pub(crate) fn matches(&self, peer: &[u8; 32], marker: &[u8]) -> bool {
        let Ok(theirs) = ed25519_dalek::VerifyingKey::from_bytes(peer) else { return false };
        let ours = SigningKey::from_bytes(&self.0).to_scalar_bytes();
        let shared = theirs.to_montgomery().mul_clamped(ours).to_bytes();
        blake3::derive_key("promtuz 2026-11 hidden chat marker", &shared).as_slice() == marker
    }
}

fn validate_nickname(name: &str) -> std::result::Result<String, String> {
    let normalized: String = name.nfc().collect();
    let trimmed = normalized.trim();

    if trimmed.is_empty() {
        return Err("Nickname cannot be empty".into());
    }
    if trimmed.chars().count() > 32 {
        return Err("Nickname too long (max 32 characters)".into());
    }
    if trimmed.chars().any(|c| c.is_control() || matches!(c, '\u{200B}'..='\u{200D}' | '\u{FEFF}')) {
        return Err("Nickname contains invalid characters".into());
    }

    Ok(trimmed.to_string())
}

pub(crate) fn set_details_tx(conn: &rusqlite::Connection, name: &str, bio: &str) -> Result<()> {
    let name = validate_nickname(name).map_err(|e| anyhow!(e))?;
    anyhow::ensure!(bio.chars().count() <= 160, "Bio is limited to 160 characters");
    conn.execute("UPDATE identity SET name = ?1, bio = ?2 WHERE id = 0", (&name, bio.trim()))?;
    Ok(())
}

pub(crate) fn set_avatar_tx(conn: &rusqlite::Connection, avif: Option<&[u8]>) -> Result<()> {
    if let Some(bytes) = avif {
        crate::data::peer_avatar::check_avif(bytes)?;
    }
    conn.execute("UPDATE identity SET avatar = ?1 WHERE id = 0", [avif])?;
    Ok(())
}
