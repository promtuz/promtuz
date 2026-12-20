//! Our own devices' channel (misc/specs/DEVICE_CHANNELS.md). Main seals an epoch key to each listed
//! device's X-Wing key; every device derives one hash chain per sender from it and signs what it
//! writes, since all of them hold every chain.

use std::collections::BTreeMap;

use anyhow::{Result, anyhow, bail, ensure};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use common::proto::device::{DeviceAuth, DeviceId, DeviceList};
use common::proto::device_channel::{DeviceEnvelope, DeviceKem, Grant, Grants};
use common::types::bytes::{ByteVec, Bytes};
use ed25519_dalek::{Signer, SigningKey};
use hpke_rs::{Hpke, HpkePrivateKey, HpkePublicKey, Mode};
use hpke_rs_crypto::types::{AeadAlgorithm, KdfAlgorithm, KemAlgorithm};
use hpke_rs_libcrux::HpkeLibcrux;
use serde::{Deserialize, Serialize};
use common::proto::client_rel::Wake;
use common::proto::mls_wire::MlsEnvelopeP;
use common::proto::pack::Packer as _;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::data::device::ThisDevice;
use crate::db::outbox::OpType;

/// Keys kept per sender for messages that arrive out of order.
const MAX_SKIPPED: u32 = 256;
const GRANT_INFO: &[u8] = b"promtuz-device-grant-v1";

fn hpke() -> Hpke<HpkeLibcrux> {
    Hpke::new(Mode::Base, KemAlgorithm::XWingDraft06, KdfAlgorithm::HkdfSha256, AeadAlgorithm::ChaCha20Poly1305)
}

fn expand(prk: &[u8; 32], info: &[&[u8]]) -> [u8; 32] {
    let mut out = [0u8; 32];
    hkdf::Hkdf::<sha2::Sha256>::from_prk(prk)
        .expect("a 32-byte key is a valid PRK")
        .expand_multi_info(info, &mut out)
        .expect("32 bytes is a valid HKDF length");
    out
}

/// This device's X-Wing keypair: the secret half, then the public half.
pub fn kem_keypair() -> Result<(Zeroizing<Vec<u8>>, Vec<u8>)> {
    let pair = hpke().generate_key_pair().map_err(|e| anyhow!("device KEM key: {e:?}"))?;
    let (sk, pk) = pair.into_keys();
    Ok((Zeroizing::new(sk.as_slice().to_vec()), pk.as_slice().to_vec()))
}

pub fn announce(auth: DeviceAuth, key: &SigningKey, pk: Vec<u8>) -> DeviceKem {
    let sig = key.sign(&DeviceKem::input(&auth, &pk)).to_bytes().into();
    DeviceKem { auth, pk: ByteVec(pk), sig }
}

#[derive(Clone, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct EpochKey {
    pub epoch:        u64,
    pub list_version: u64,
    key:              [u8; 32],
}

impl EpochKey {
    pub fn fresh(epoch: u64, list_version: u64) -> Self {
        Self { epoch, list_version, key: rand::random() }
    }

    fn chain(&self, from: DeviceId) -> [u8; 32] {
        expand(&self.key, &[b"promtuz-device-chain-v1", &from.to_le_bytes()])
    }

    /// One key per bulk blob, so a snapshot needs no chain step. Each blob id is sealed once.
    pub fn blob_key(&self, blob: &[u8; 16]) -> [u8; 32] {
        expand(&self.key, &[b"promtuz-device-blob-v1", blob])
    }
}

/// Main seals `key` to every device in `to` that `list` names. Main saves `key` before sending,
/// so a crash can't leave two keys under one epoch.
pub fn grant(
    main: &SigningKey,
    auth: DeviceAuth,
    key: &EpochKey,
    list: &DeviceList,
    to: &[DeviceKem],
) -> Result<Grants> {
    extend(main, auth, key, list, Vec::new(), to)
}

/// `grants` plus `key` sealed to every device in `to` that `list` names, signed again.
fn extend(
    main: &SigningKey,
    auth: DeviceAuth,
    key: &EpochKey,
    list: &DeviceList,
    mut grants: Vec<Grant>,
    to: &[DeviceKem],
) -> Result<Grants> {
    let ipk = auth.ipk.0;
    for kem in to {
        grants.retain(|g| g.to != kem.auth.device_id);
        if let Err(e) = listed_kem(kem, list) {
            log::warn!("DEVICES: skipped a device KEM key: {e}");
            continue;
        }
        let aad = Grants::context(&ipk, key.epoch, key.list_version, kem.auth.device_id);
        let (enc, ct) = hpke()
            .seal(&HpkePublicKey::new(kem.pk.0.clone()), GRANT_INFO, &aad, &key.key, None, None, None)
            .map_err(|e| anyhow!("grant seal: {e:?}"))?;
        grants.push(Grant { to: kem.auth.device_id, enc: ByteVec(enc), ct: ByteVec(ct) });
    }
    let mut out = Grants {
        epoch: key.epoch,
        list_version: key.list_version,
        from: auth,
        grants,
        sig: [0; 64].into(),
    };
    out.sig = main.sign(&out.input()).to_bytes().into();
    Ok(out)
}

/// The epoch key in `grants` for `me`, if main of `list` signed it for exactly that list.
pub fn open_grant(grants: &Grants, list: &DeviceList, me: DeviceId, sk: &[u8]) -> Result<EpochKey> {
    ensure!(list.verify(), "device list doesn't verify");
    ensure!(grants.list_version == list.version, "grant is for another device list");
    ensure!(list.entry(me).is_some(), "this device isn't on the list");
    let main = list.devices.first().ok_or_else(|| anyhow!("empty device list"))?;
    let from = &grants.from;
    ensure!(
        from.ipk == list.ipk && from.device_id == main.device_id && from.device_pk == main.device_pk,
        "grant isn't from main"
    );
    ensure!(from.verify(&grants.input(), &grants.sig.0), "grant signature invalid");
    let grant = grants.grants.iter().find(|g| g.to == me).ok_or_else(|| anyhow!("no grant for this device"))?;
    let aad = Grants::context(&list.ipk.0, grants.epoch, grants.list_version, me);
    let key = Zeroizing::new(
        hpke()
            .open(&grant.enc.0, &HpkePrivateKey::new(sk.to_vec()), GRANT_INFO, &aad, &grant.ct.0, None, None, None)
            .map_err(|e| anyhow!("grant open: {e:?}"))?,
    );
    let key: [u8; 32] = key.as_slice().try_into().map_err(|_| anyhow!("grant key has the wrong length"))?;
    Ok(EpochKey { epoch: grants.epoch, list_version: grants.list_version, key })
}

#[derive(Clone, Serialize, Deserialize)]
struct Chain {
    next:    u32,
    key:     [u8; 32],
    skipped: BTreeMap<u32, [u8; 32]>,
}

impl Drop for Chain {
    fn drop(&mut self) {
        self.key.zeroize();
        self.skipped.values_mut().for_each(Zeroize::zeroize);
    }
}

impl Chain {
    /// The message key at `next`, moving the chain past it.
    fn step(&mut self) -> [u8; 32] {
        let message = expand(&self.key, &[b"promtuz-device-message-v1"]);
        self.key = expand(&self.key, &[b"promtuz-device-next-v1"]);
        self.next += 1;
        message
    }
}

/// One device's channel state: the current and previous epoch keys, its own chain and every other
/// device's. Saved whole after each use.
#[derive(Default, Serialize, Deserialize)]
pub struct Channel {
    keys:   Vec<EpochKey>,
    chains: BTreeMap<(u64, DeviceId), Chain>,
}

fn cipher(key: &[u8; 32]) -> ChaCha20Poly1305 {
    ChaCha20Poly1305::new(key.into())
}

impl Channel {
    pub fn current(&self) -> Option<&EpochKey> {
        self.keys.last()
    }

    /// Keeps the newest two epochs, whatever order their keys arrive in; a repeated key or one
    /// older than both changes nothing.
    pub fn install(&mut self, key: EpochKey) -> bool {
        let epoch = key.epoch;
        if self.keys.iter().any(|k| k.epoch == epoch) {
            return false;
        }
        self.keys.push(key);
        self.keys.sort_by_key(|k| k.epoch);
        while self.keys.len() > 2 {
            self.keys.remove(0);
        }
        let oldest = self.keys[0].epoch;
        self.chains.retain(|(epoch, _), _| *epoch >= oldest);
        self.holds(epoch)
    }

    /// Fails unless a device on `list` other than us signed `env`.
    pub fn verify(me: DeviceId, list: &DeviceList, env: &DeviceEnvelope) -> Result<()> {
        ensure!(env.from != me, "an echo of our own message");
        let entry = list.entry(env.from).ok_or_else(|| anyhow!("sender isn't on our device list"))?;
        let signed = [env.header(&list.ipk.0).as_slice(), &env.ciphertext.0].concat();
        common::crypto::verify_ed25519(&entry.device_pk.0, &signed, &env.sig.0)
            .map_err(|_| anyhow!("device envelope signature invalid"))
    }

    fn key(&self, epoch: u64) -> Option<&EpochKey> {
        self.keys.iter().find(|k| k.epoch == epoch)
    }

    fn chain(&self, epoch: u64, from: DeviceId) -> Option<Chain> {
        self.chains.get(&(epoch, from)).cloned().or_else(|| {
            self.key(epoch).map(|k| Chain { next: 0, key: k.chain(from), skipped: BTreeMap::new() })
        })
    }

    pub fn seal(&mut self, me: &SigningKey, auth: &DeviceAuth, plaintext: &[u8]) -> Result<DeviceEnvelope> {
        let epoch = self.current().ok_or_else(|| anyhow!("no device channel key yet"))?.epoch;
        let from = auth.device_id;
        let mut chain = self.chain(epoch, from).expect("the current epoch has a key");
        ensure!(chain.next < u32::MAX, "device chain exhausted");
        let mut env = DeviceEnvelope {
            epoch,
            from,
            counter: chain.next,
            // Random, so a counter reused after a crash or a rebuilt state never repeats a nonce.
            nonce: Bytes(rand::random()),
            ciphertext: ByteVec(Vec::new()),
            sig: Bytes([0; 64]),
        };
        let message = Zeroizing::new(chain.step());
        let header = env.header(&auth.ipk.0);
        env.ciphertext.0 = cipher(&message)
            .encrypt(&Nonce::from(env.nonce.0), Payload { msg: plaintext, aad: &header })
            .map_err(|_| anyhow!("device channel encryption failed"))?;
        env.sig = Bytes(me.sign(&[header, env.ciphertext.0.clone()].concat()).to_bytes());
        self.chains.insert((epoch, from), chain);
        Ok(env)
    }

    /// `list` is the newest device list we hold: a device it no longer names can't write, in any
    /// epoch, even with a valid certificate.
    pub fn open(&mut self, me: DeviceId, list: &DeviceList, env: &DeviceEnvelope) -> Result<Vec<u8>> {
        Self::verify(me, list, env)?;
        ensure!(env.counter < u32::MAX, "device chain exhausted");
        let header = env.header(&list.ipk.0);
        let mut chain = self.chain(env.epoch, env.from).ok_or_else(|| anyhow!("no key for epoch {}", env.epoch))?;
        let message = Zeroizing::new(if env.counter < chain.next {
            chain.skipped.remove(&env.counter).ok_or_else(|| anyhow!("a used or expired message counter"))?
        } else {
            ensure!(env.counter - chain.next <= MAX_SKIPPED, "too far ahead on its chain");
            while chain.next < env.counter {
                let n = chain.next;
                let skipped = chain.step();
                chain.skipped.insert(n, skipped);
            }
            while chain.skipped.len() > MAX_SKIPPED as usize {
                chain.skipped.pop_first().map(|(_, mut k)| k.zeroize());
            }
            chain.step()
        });
        let plaintext = cipher(&message)
            .decrypt(&Nonce::from(env.nonce.0), Payload { msg: &env.ciphertext.0, aad: &header })
            .map_err(|_| anyhow!("device envelope doesn't decrypt"))?;
        self.chains.insert((env.epoch, env.from), chain);
        Ok(plaintext)
    }

    /// Whether a message in `epoch` could be read, so the caller asks main for a grant if not.
    pub fn holds(&self, epoch: u64) -> bool {
        self.key(epoch).is_some()
    }

    /// Whether `install` would still keep a key for `epoch`, so a message in it is worth holding.
    pub fn may_hold(&self, epoch: u64) -> bool {
        self.keys.len() < 2 || epoch > self.keys[0].epoch
    }
}

/// Fails unless `kem` may receive our grants: one of our listed devices, signed by itself.
pub fn listed_kem(kem: &DeviceKem, list: &DeviceList) -> Result<()> {
    if !kem.valid() {
        bail!("device KEM key doesn't verify");
    }
    ensure!(kem.auth.ipk == list.ipk && list.lists(&kem.auth), "device KEM key from an unlisted device");
    Ok(())
}

const WEEK_MS: u64 = 7 * 24 * 3600 * 1000;
/// A device that hasn't had a grant this long asks again, in case one went missing.
const ASK_AFTER_MS: u64 = 8 * 24 * 3600 * 1000;
const RESEND_EVERY_MS: u64 = 60 * 1000;

/// What this device keeps, sealed in `identity.enc_channel`.
#[derive(Serialize, Deserialize)]
pub(crate) struct State {
    kem_sk:     Vec<u8>,
    kem_pk:     Vec<u8>,
    channel:    Channel,
    /// Main only: every device's KEM key, and the grants it sent last.
    kems:       BTreeMap<DeviceId, DeviceKem>,
    last:       Option<Grants>,
    rotated_ms: u64,
    granted_ms: u64,
    /// Envelopes from an epoch whose grant hasn't arrived: dispatch id, accepted time.
    held:       Vec<(DeviceEnvelope, [u8; 16], u64)>,
}

impl Drop for State {
    fn drop(&mut self) {
        self.kem_sk.zeroize();
    }
}

impl State {
    fn new() -> Result<Self> {
        let (sk, pk) = kem_keypair()?;
        Ok(Self {
            kem_sk: sk.to_vec(),
            kem_pk: pk,
            channel: Channel::default(),
            kems: BTreeMap::new(),
            last: None,
            rotated_ms: 0,
            granted_ms: 0,
            held: Vec::new(),
        })
    }
}

fn load_state(core: &crate::state::Core, store: &dyn crate::platform::SecureStore) -> Result<(State, bool)> {
    let sealed: Option<Vec<u8>> =
        core.db.identity().lock().query_row("SELECT enc_channel FROM identity WHERE id = 0", [], |r| r.get(0))?;
    Ok(match sealed {
        Some(sealed) => {
            let plain = Zeroizing::new(store.open(sealed).map_err(|e| retry_later(&format!("open failed: {e}")))?);
            match postcard::from_bytes(&plain) {
                Ok(state) => (state, false),
                // Main grants a fresh KEM key again; held envelopes are lost.
                Err(e) => {
                    log::warn!("DEVICES: unreadable channel state, starting over: {e}");
                    (State::new()?, true)
                },
            }
        },
        None => (State::new()?, true),
    })
}

fn with_state<T>(f: impl FnOnce(&mut State) -> Result<T>) -> Result<T> {
    let core = crate::state::core();
    let store = core.secure_store.get().ok_or_else(|| retry_later("API is not initialized"))?;
    let mut slot = core.channel_state.lock();
    let (mut state, fresh) = match slot.take() {
        Some(state) => (state, false),
        None => load_state(core, store.as_ref())?,
    };
    let before = postcard::to_allocvec(&state)?;
    let out = f(&mut state)?;
    let after = postcard::to_allocvec(&state)?;
    if fresh || after != before {
        let sealed = store.seal(after).map_err(|e| retry_later(&format!("seal failed: {e}")))?;
        let written = core.db.identity().lock().execute("UPDATE identity SET enc_channel = ?1 WHERE id = 0", [sealed])?;
        if written == 0 {
            return Err(retry_later("identity disappeared while saving the device channel"));
        }
    }
    *slot = Some(state);
    Ok(out)
}

/// A storage error, so the inbox keeps the envelope and the relay delivers it again.
fn retry_later(why: &str) -> anyhow::Error {
    rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY), Some(why.into())).into()
}

async fn send_own(envelope: MlsEnvelopeP) -> Result<()> {
    dispatch(envelope, Wake::No, 0, OpType::Control, None).await
}

/// To our other devices. `ttl_ms` 0 is durable and retried from the outbox; otherwise it is sent
/// once and expires.
async fn dispatch(envelope: MlsEnvelopeP, wake: Wake, ttl_ms: u64, op: OpType, id: Option<[u8; 16]>) -> Result<()> {
    let device = ThisDevice::get()?;
    let ipk = device.ipk();
    let bytes = envelope.ser().map_err(|e| anyhow!("encode device channel message: {e}"))?;
    let session = crate::state::core().session();
    let outbox = (ttl_ms == 0).then_some(op);
    crate::delivery::dispatch_envelope(session.as_deref(), ipk, ipk, &device, bytes, wake, outbox, ttl_ms, id).await
}

const MAX_HELD: usize = 512;

/// `payload` to every other device of ours, sealed on this device's chain. Waits for a key made for
/// the newest list, so a device just removed can't read it.
pub(crate) async fn send(payload: Vec<u8>, wake: Wake, ttl_ms: u64) -> Result<()> {
    if let Some(env) = seal(&payload)? {
        dispatch(MlsEnvelopeP::Device(env), wake, ttl_ms, OpType::Control, None).await?;
    }
    Ok(())
}

/// A Saved Messages post under its own dispatch id, so a retry is the same message to the others.
/// Once sealed it belongs to the outbox, which marks it sent.
pub(crate) async fn send_message(payload: Vec<u8>, id: [u8; 16]) -> Result<()> {
    if let Some(env) = seal(&payload)? {
        if dispatch(MlsEnvelopeP::Device(env), Wake::Message, 0, OpType::Message, Some(id)).await.is_ok() {
            let me = crate::data::identity::Identity::local_ipk();
            crate::data::receipts::send_result(&id, me, crate::data::message::STATUS_SENT, Some(common::utils::now_secs()))?;
        }
    }
    Ok(())
}

/// None when no other device is listed.
fn seal(payload: &[u8]) -> Result<Option<DeviceEnvelope>> {
    let list = crate::data::device::own_list().ok_or_else(|| anyhow!("no device list"))?;
    if list.devices.len() < 2 {
        return Ok(None);
    }
    let device = ThisDevice::get()?;
    let env = with_state(|s| {
        ensure!(
            s.channel.current().is_some_and(|k| k.list_version >= list.version),
            "waiting for this device's sync key"
        );
        s.channel.seal(device.key(), &device.auth, payload)
    })?;
    Ok(Some(env))
}

/// An envelope from another device of ours, handled like the own group's messages were. True once
/// it is stored; one from an epoch we have no key for yet waits for its grant. The chain moves only
/// when the message is stored, so a failed store is retried rather than lost.
pub(crate) fn received(sender: &DeviceAuth, env: DeviceEnvelope, dispatch_id: [u8; 16], accepted_at_ms: u64) -> Result<bool> {
    if !ours(sender) || sender.device_id != env.from {
        log::warn!("DEVICES: dropped a device envelope from someone else");
        return Ok(true);
    }
    let me = ThisDevice::get()?.id();
    let list = crate::data::device::own_list().ok_or_else(|| anyhow!("no device list"))?;
    Channel::verify(me, &list, &env)?;
    crate::link::seen(sender.device_id, accepted_at_ms);
    let delivered = with_state(|s| {
        if s.channel.holds(env.epoch) {
            let plaintext = s.channel.open(me, &list, &env)?;
            deliver(&plaintext, dispatch_id, accepted_at_ms)?;
            return Ok(true);
        }
        if !s.channel.may_hold(env.epoch) || env.epoch > common::utils::now_secs() + MAX_EPOCH_AHEAD_SECS {
            log::warn!("DEVICES: dropped an envelope from epoch {}", env.epoch);
            return Ok(true);
        }
        if !s.held.iter().any(|(_, id, _)| *id == dispatch_id) {
            if s.held.len() >= MAX_HELD {
                return Err(retry_later("too many envelopes wait for a sync key"));
            }
            s.held.push((env.clone(), dispatch_id, accepted_at_ms));
        }
        Ok(false)
    })?;
    if !delivered {
        ask_soon();
    }
    Ok(delivered)
}

/// Epochs are numbered from main's clock, so one far past ours is not worth holding.
const MAX_EPOCH_AHEAD_SECS: u64 = 24 * 3600;

/// One announce a minute however many envelopes wait, so main answers once.
fn ask_soon() {
    static LAST: parking_lot::Mutex<Option<std::time::Instant>> = parking_lot::Mutex::new(None);
    {
        let mut last = LAST.lock();
        if last.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(60)) {
            return;
        }
        *last = Some(std::time::Instant::now());
    }
    crate::state::core().spawn(async {
        if let Err(e) = ask(true).await {
            log::warn!("DEVICES: couldn't ask for the sync key: {e}");
        }
    });
}

fn deliver(plaintext: &[u8], dispatch_id: [u8; 16], accepted_at_ms: u64) -> Result<()> {
    let own = crate::data::conversation::Conversation::ensure_own().ok_or_else(|| anyhow!("no Saved Messages"))?;
    let me = crate::data::identity::Identity::local_ipk().ok_or_else(|| anyhow!("no identity"))?;
    crate::messaging::receive::receive_application_content(own, me, dispatch_id, accepted_at_ms, plaintext)?;
    crate::data::seen::Seen::record(&me, &dispatch_id, common::utils::now_secs());
    Ok(())
}

/// Opens what waited for a key that has now arrived, one at a time, so a failed store keeps the
/// rest and the failed one waiting. Run on every grant and tick, so a failed one is tried again.
fn replay_held() {
    let Ok(me) = ThisDevice::get().map(|d| d.id()) else { return };
    let Some(list) = crate::data::device::own_list() else { return };
    loop {
        let more = with_state(|s| {
            let Some(at) = s.held.iter().position(|(env, _, _)| s.channel.holds(env.epoch)) else {
                s.held.retain(|(env, _, _)| s.channel.may_hold(env.epoch));
                return Ok(false);
            };
            let (env, id, accepted) = s.held.remove(at);
            match s.channel.open(me, &list, &env).and_then(|plaintext| deliver(&plaintext, id, accepted)) {
                Err(e) if crate::utils::is_storage_error(&e) => return Err(e),
                Err(e) => log::warn!("DEVICES: dropped a held envelope: {e}"),
                Ok(()) => {},
            }
            Ok(true)
        });
        match more {
            Ok(true) => continue,
            Ok(false) => return,
            Err(e) => return log::warn!("DEVICES: a held envelope waits for the next grant: {e}"),
        }
    }
}

/// Run on connect and hourly. Main rotates when the list moved on or a week passed; another
/// device announces its KEM key when it has no grant for the newest list or none for a while.
pub(crate) async fn tick() {
    replay_held();
    let result = if crate::data::device::is_main() { rotate(false).await } else { ask(false).await };
    if let Err(e) = result {
        log::warn!("DEVICES: device channel: {e}");
    }
}

/// After our device list changes.
pub(crate) fn list_changed() {
    crate::state::core().spawn(tick());
}

async fn rotate(force: bool) -> Result<()> {
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = ONE.lock().await;
    let device = ThisDevice::get()?;
    let list = crate::data::device::own_list().ok_or_else(|| anyhow!("no device list"))?;
    if list.devices.first().map(|d| d.device_id) != Some(device.id()) {
        return Ok(());
    }
    let now = common::utils::now_ms();
    let grants = with_state(|s| {
        let due = s.channel.current().is_none_or(|k| k.list_version != list.version)
            || now.saturating_sub(s.rotated_ms) > WEEK_MS;
        if !force && !due {
            return Ok(None);
        }
        // Seconds, so a main that lost its state still starts above every epoch the others hold.
        let epoch = s.channel.current().map_or(0, |k| k.epoch + 1).max(now / 1000);
        let key = EpochKey::fresh(epoch, list.version);
        s.kems.retain(|_, kem| listed_kem(kem, &list).is_ok());
        let to: Vec<_> = s.kems.values().filter(|k| k.auth.device_id != device.id()).cloned().collect();
        let grants = grant(device.key(), device.auth, &key, &list, &to)?;
        s.channel.install(key);
        s.last = Some(grants.clone());
        s.rotated_ms = now;
        Ok(Some(grants))
    })?;
    // Sent even when empty and more devices are listed: a device with no grant in it asks.
    if let Some(grants) = grants.filter(|g| !g.grants.is_empty() || list.devices.len() > 1) {
        log::info!("DEVICES: sync key epoch {} for {} devices", grants.epoch, grants.grants.len());
        send_own(MlsEnvelopeP::DeviceGrants(grants)).await?;
    }
    Ok(())
}

async fn ask(force: bool) -> Result<()> {
    let device = ThisDevice::get()?;
    let list = crate::data::device::own_list().ok_or_else(|| anyhow!("no device list"))?;
    let now = common::utils::now_ms();
    let pk = with_state(|s| {
        let due = s.channel.current().is_none_or(|k| k.list_version < list.version)
            || now.saturating_sub(s.granted_ms) > ASK_AFTER_MS;
        Ok((force || due).then(|| s.kem_pk.clone()))
    })?;
    if let Some(pk) = pk {
        log::info!("DEVICES: announcing this device's KEM key");
        send_own(MlsEnvelopeP::DeviceKem(announce(device.auth, device.key(), pk))).await?;
    }
    Ok(())
}

fn ours(sender: &DeviceAuth) -> bool {
    crate::data::identity::Identity::local_ipk() == Some(sender.ipk.0)
}

/// Main learns a KEM key: a listed device gets the current key sealed to it, and the current grants
/// go out again. No new epoch: the device is on the list this key was made for.
pub(crate) fn kem_received(sender: &DeviceAuth, kem: DeviceKem) {
    if !ours(sender) || sender.device_id != kem.auth.device_id || !crate::data::device::is_main() {
        return;
    }
    crate::state::core().spawn(async move {
        if let Err(e) = on_kem(kem).await {
            log::warn!("DEVICES: device KEM key: {e}");
        }
    });
}

async fn on_kem(kem: DeviceKem) -> Result<()> {
    static SENT: parking_lot::Mutex<BTreeMap<DeviceId, u64>> = parking_lot::Mutex::new(BTreeMap::new());
    let list = crate::data::device::own_list().ok_or_else(|| anyhow!("no device list"))?;
    listed_kem(&kem, &list)?;
    let id = kem.auth.device_id;
    let device = ThisDevice::get()?;
    let now = common::utils::now_ms();
    if SENT.lock().get(&id).is_some_and(|at| now.saturating_sub(*at) < RESEND_EVERY_MS) {
        return Ok(());
    }
    let resend = with_state(|s| {
        let fresh = s.kems.get(&id).is_none_or(|k| k.pk != kem.pk);
        s.kems.insert(id, kem.clone());
        let last = s.last.take().filter(|g| g.list_version == list.version);
        let current = s.channel.current().filter(|k| k.list_version == list.version).cloned();
        s.last = match (last, current) {
            (Some(last), Some(key)) if key.epoch == last.epoch && (fresh || !last.grants.iter().any(|g| g.to == id)) => {
                Some(extend(device.key(), device.auth, &key, &list, last.grants, &[kem])?)
            },
            (last, _) => last,
        };
        Ok(s.last.clone().filter(|g| g.grants.iter().any(|g| g.to == id)))
    })?;
    let Some(grants) = resend else { return rotate(true).await };
    SENT.lock().insert(id, now);
    send_own(MlsEnvelopeP::DeviceGrants(grants)).await
}

pub(crate) fn grants_received(sender: &DeviceAuth, grants: Grants) {
    if !ours(sender) {
        return;
    }
    crate::state::core().spawn(async move {
        if let Err(e) = on_grants(grants).await {
            log::warn!("DEVICES: sync key grant: {e}");
        }
    });
}

async fn on_grants(grants: Grants) -> Result<()> {
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = ONE.lock().await;
    let device = ThisDevice::get()?;
    let mut list = crate::data::device::own_list().ok_or_else(|| anyhow!("no device list"))?;
    if grants.list_version > list.version {
        list = crate::data::device::refresh_peer_list(device.ipk())
            .await?
            .ok_or_else(|| anyhow!("no device list"))?;
    }
    if grants.list_version != list.version {
        return Ok(());
    }
    if !grants.grants.iter().any(|g| g.to == device.id()) {
        // Main sealed this epoch before it had our key.
        return ask(true).await;
    }
    let installed = with_state(|s| {
        let key = open_grant(&grants, &list, device.id(), &s.kem_sk)?;
        let installed = s.channel.install(key);
        // Not on an older epoch, so a device that only got stale grants keeps asking.
        if installed || s.channel.current().is_some_and(|k| k.epoch == grants.epoch) {
            s.granted_ms = common::utils::now_ms();
        }
        Ok(installed)
    })?;
    replay_held();
    if installed {
        log::info!("DEVICES: sync key epoch {}", grants.epoch);
        // Saved Messages posts written before the key go out now.
        crate::messaging::send::SEATED.notify_one();
        // What the other devices changed before this one could read them.
        crate::state::core().spawn(crate::sync::announce());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use common::proto::device::{DeviceEntry, DeviceKind};

    use super::*;

    struct Dev {
        key:  SigningKey,
        auth: DeviceAuth,
        sk:   Zeroizing<Vec<u8>>,
        kem:  DeviceKem,
    }

    fn device(identity: &SigningKey, id: DeviceId) -> Dev {
        let key = SigningKey::from_bytes(&[id as u8 + 40; 32]);
        let tls = [id as u8; 32];
        let auth = DeviceAuth::certify(identity, id, key.verifying_key().to_bytes(), tls);
        let (sk, pk) = kem_keypair().unwrap();
        let kem = announce(auth, &key, pk);
        Dev { key, auth, sk, kem }
    }

    fn list(identity: &SigningKey, version: u64, devices: &[&Dev]) -> DeviceList {
        let devices: Vec<_> = devices
            .iter()
            .map(|d| DeviceEntry {
                device_id: d.auth.device_id,
                device_pk: d.auth.device_pk,
                tls_pk:    d.auth.tls_pk,
                kind:      DeviceKind::Phone,
                name:      String::new(),
                added_at:  0,
            })
            .collect();
        let max_id = devices.iter().map(|d| d.device_id).max().unwrap();
        let mut list = DeviceList {
            ipk: identity.verifying_key().to_bytes().into(),
            version,
            devices,
            max_id,
            issued_at: 0,
            sig: [0; 64].into(),
        };
        list.sig = identity.sign(&list.signing_input()).to_bytes().into();
        list
    }

    fn setup() -> (SigningKey, Dev, Dev, Dev, DeviceList, Grants) {
        let identity = SigningKey::from_bytes(&[7; 32]);
        let (main, laptop, tablet) = (device(&identity, 1), device(&identity, 2), device(&identity, 3));
        let list = list(&identity, 4, &[&main, &laptop, &tablet]);
        let key = EpochKey::fresh(1, list.version);
        let grants =
            grant(&main.key, main.auth, &key, &list, &[main.kem.clone(), laptop.kem.clone(), tablet.kem.clone()])
                .unwrap();
        (identity, main, laptop, tablet, list, grants)
    }

    fn resign(env: &mut DeviceEnvelope, dev: &Dev) {
        env.sig = Bytes(dev.key.sign(&[env.header(&dev.auth.ipk.0), env.ciphertext.0.clone()].concat()).to_bytes());
    }

    fn channel(dev: &Dev, list: &DeviceList, grants: &Grants) -> Channel {
        let mut channel = Channel::default();
        assert!(channel.install(open_grant(grants, list, dev.auth.device_id, &dev.sk).unwrap()));
        channel
    }

    /// A grant opens only for its device, from main, for the list it names.
    #[test]
    fn grants_bind_device_main_and_list() {
        let (identity, main, laptop, tablet, list, grants) = setup();
        assert!(open_grant(&grants, &list, laptop.auth.device_id, &tablet.sk).is_err(), "another device's key");
        let newer = super::tests::list(&identity, 5, &[&main, &laptop, &tablet]);
        assert!(open_grant(&grants, &newer, laptop.auth.device_id, &laptop.sk).is_err(), "another list");
        let forged = grant(&laptop.key, laptop.auth, &EpochKey::fresh(2, 4), &list, &[tablet.kem.clone()]).unwrap();
        assert!(open_grant(&forged, &list, tablet.auth.device_id, &tablet.sk).is_err(), "not from main");
        let mut moved = grants.clone();
        moved.grants.retain(|g| g.to == laptop.auth.device_id);
        moved.grants[0].to = tablet.auth.device_id;
        moved.sig = main.key.sign(&moved.input()).to_bytes().into();
        assert!(open_grant(&moved, &list, tablet.auth.device_id, &tablet.sk).is_err(), "re-addressed grant");
        let without = super::tests::list(&identity, 4, &[&main, &tablet]);
        assert!(open_grant(&grants, &without, laptop.auth.device_id, &laptop.sk).is_err(), "unlisted device");
        let key = EpochKey::fresh(3, 4);
        assert!(grant(&main.key, main.auth, &key, &without, &[laptop.kem.clone()]).unwrap().grants.is_empty(), "unlisted KEM");
        let mut stranger = device(&SigningKey::from_bytes(&[9; 32]), 4);
        stranger.kem.auth.ipk = main.auth.ipk;
        assert!(grant(&main.key, main.auth, &key, &list, &[stranger.kem]).unwrap().grants.is_empty(), "unsigned KEM key");
    }

    /// Messages read in any order once, never twice, never from outside the list or from ourselves.
    #[test]
    fn chains_reorder_refuse_replays_strangers_and_echoes() {
        let (identity, main, laptop, tablet, list, grants) = setup();
        let (mut sender, mut reader) = (channel(&laptop, &list, &grants), channel(&tablet, &list, &grants));
        let sent: Vec<_> = (0..4u8).map(|n| sender.seal(&laptop.key, &laptop.auth, &[n]).unwrap()).collect();
        for n in [2usize, 0, 3, 1] {
            assert_eq!(reader.open(tablet.auth.device_id, &list, &sent[n]).unwrap(), [n as u8]);
        }
        assert!(reader.open(tablet.auth.device_id, &list, &sent[1]).is_err(), "replay");
        assert!(sender.open(laptop.auth.device_id, &list, &sent[0]).is_err(), "our own echo");

        let more: Vec<_> = (0..2u8).map(|n| sender.seal(&laptop.key, &laptop.auth, &[n]).unwrap()).collect();
        assert_ne!(more[0].nonce, more[1].nonce);
        let mut forged = more[0].clone();
        forged.ciphertext.0[0] ^= 1;
        resign(&mut forged, &laptop);
        assert!(reader.open(tablet.auth.device_id, &list, &forged).is_err(), "tampered");
        let mut moved = more[0].clone();
        moved.counter += 1;
        resign(&mut moved, &laptop);
        assert!(reader.open(tablet.auth.device_id, &list, &moved).is_err(), "header bound by the AEAD");
        assert_eq!(reader.open(tablet.auth.device_id, &list, &more[0]).unwrap(), [0], "a failed open changes nothing");
        assert_eq!(reader.open(tablet.auth.device_id, &list, &more[1]).unwrap(), [1]);

        // The laptop is removed: its later messages are refused even though its cert still verifies.
        let without = super::tests::list(&identity, 5, &[&main, &tablet]);
        let late = sender.seal(&laptop.key, &laptop.auth, b"after").unwrap();
        assert!(reader.open(tablet.auth.device_id, &without, &late).is_err());
        let mut far = sender.seal(&laptop.key, &laptop.auth, b"x").unwrap();
        far.counter += MAX_SKIPPED + 2;
        resign(&mut far, &laptop);
        assert!(reader.open(tablet.auth.device_id, &list, &far).unwrap_err().to_string().contains("too far"));
        far.counter = u32::MAX;
        resign(&mut far, &laptop);
        assert!(reader.open(tablet.auth.device_id, &list, &far).is_err(), "no overflow at the end of a chain");
    }

    /// A device that announces late gets the current key added; the others' grants still open.
    #[test]
    fn a_late_device_joins_the_current_epoch() {
        let (_identity, main, laptop, tablet, list, _) = setup();
        let key = EpochKey::fresh(1, list.version);
        let first = grant(&main.key, main.auth, &key, &list, &[laptop.kem.clone()]).unwrap();
        let both = extend(&main.key, main.auth, &key, &list, first.grants, &[tablet.kem.clone()]).unwrap();
        let (a, b) = (channel(&laptop, &list, &both), channel(&tablet, &list, &both));
        assert_eq!(a.current().unwrap().key, b.current().unwrap().key);
        assert_eq!(both.grants.len(), 2);
    }

    /// Two epochs are readable; a third retires the oldest.
    #[test]
    fn rotation_keeps_one_previous_epoch() {
        let (_identity, main, laptop, tablet, list, grants) = setup();
        let (mut sender, mut reader) = (channel(&laptop, &list, &grants), channel(&tablet, &list, &grants));
        let old = sender.seal(&laptop.key, &laptop.auth, b"epoch 1").unwrap();
        let kems = [main.kem.clone(), laptop.kem.clone(), tablet.kem.clone()];
        for epoch in [2, 3] {
            let next = grant(&main.key, main.auth, &EpochKey::fresh(epoch, list.version), &list, &kems).unwrap();
            for (dev, channel) in [(&laptop, &mut sender), (&tablet, &mut reader)] {
                assert!(channel.install(open_grant(&next, &list, dev.auth.device_id, &dev.sk).unwrap()));
            }
            if epoch == 2 {
                assert_eq!(reader.open(tablet.auth.device_id, &list, &old).unwrap(), b"epoch 1");
            }
        }
        assert!(!reader.install(open_grant(&grants, &list, tablet.auth.device_id, &tablet.sk).unwrap()), "an old key");
        let mut late = Channel::default();
        let keys: Vec<_> = [3u64, 2, 1].iter().map(|e| EpochKey::fresh(*e, list.version)).collect();
        assert!(late.install(keys[0].clone()) && late.may_hold(2) && late.install(keys[1].clone()), "out of order");
        assert!(!late.may_hold(1), "older than both kept keys");
        assert!(!late.install(keys[2].clone()) && late.holds(2) && late.holds(3));
        let stale = old.clone();
        assert!(reader.open(tablet.auth.device_id, &list, &stale).is_err(), "epoch 1 retired");
        let fresh = sender.seal(&laptop.key, &laptop.auth, b"epoch 3").unwrap();
        assert_eq!(fresh.epoch, 3);
        assert_eq!(reader.open(tablet.auth.device_id, &list, &fresh).unwrap(), b"epoch 3");
        let saved = postcard::to_allocvec(&reader).unwrap();
        let mut restored: Channel = postcard::from_bytes(&saved).unwrap();
        assert!(restored.open(tablet.auth.device_id, &list, &fresh).is_err(), "state survives a save");
    }
}
