//! Linking a new device to the account (spec section 5). The new device shows a code naming a relay,
//! a rendezvous id, a key and the hash of an X-Wing key; main scans it and meets the device through
//! that relay. Main encrypts to both keys from the code, so the relay sees only ciphertext, nobody
//! who didn't scan the code can answer it, and a recording stays sealed against a quantum computer.
//! Main certifies the device's key, publishes the longer list, and hands over the certificate, the
//! list, the profile and the account secrets.

use std::net::SocketAddr;
use std::sync::LazyLock;
use std::time::Duration;

use anyhow::Result;
use anyhow::anyhow;
use anyhow::bail;
use anyhow::ensure;
use chacha20poly1305::ChaCha20Poly1305;
use chacha20poly1305::KeyInit as _;
use chacha20poly1305::aead::Aead as _;
use common::proto::Sender as _;
use common::proto::client_rel::CHandshakePacket;
use common::proto::client_rel::SHandshakePacket;
use common::proto::client_rel::ServerHandshakeResultP;
use common::proto::device::DeviceAuth;
use common::proto::device::DeviceEntry;
use common::proto::device::DeviceId;
use common::proto::device::DeviceKind;
use common::proto::device::DeviceList;
use common::proto::device::MAX_DEVICES;
use common::proto::device::MAX_DEVICE_NAME_CHARS;
use common::proto::pack::Unpacker as _;
use common::types::bytes::Bytes;
use common::utils::now_ms;
use ed25519_dalek::SigningKey;
use ed25519_dalek::VerifyingKey;
use parking_lot::Mutex;
use serde::Deserialize;
use serde::Serialize;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use crate::data::device::AccountSecrets;
use crate::data::identity::Identity;
use crate::data::relay::Relay;
use crate::state::core;

const SCHEME: &str = "promtuz-link:2";
const KEM_INFO: &[u8] = b"promtuz-link-kem-v2";
const MAX_KEM_BYTES: usize = 4096;
const MAX_FRAME: usize = 512 * 1024;

/// What the new device's screen shows as a QR.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkCode {
    rendezvous: [u8; 32],
    key:        [u8; 32],
    kem:        [u8; 32],
    relay_id:   String,
    relay_addr: SocketAddr,
}

impl std::fmt::Display for LinkCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (r, k, m) = (hex::encode(self.rendezvous), hex::encode(self.key), hex::encode(self.kem));
        write!(f, "{SCHEME}|{r}|{k}|{m}|{}@{}", self.relay_id, self.relay_addr)
    }
}

impl std::str::FromStr for LinkCode {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        let mut parts = s.trim().split('|');
        let scheme = parts.next().unwrap_or_default();
        ensure!(scheme.starts_with("promtuz-link:"), "not a link code");
        ensure!(scheme == SCHEME, "update Promtuz on both devices to link them");
        let mut hex32 = || -> Result<[u8; 32]> {
            let part = parts.next().ok_or(anyhow!("short link code"))?;
            hex::decode(part)?.try_into().map_err(|_| anyhow!("bad link code"))
        };
        let (rendezvous, key, kem) = (hex32()?, hex32()?, hex32()?);
        let (relay_id, addr) =
            parts.next().and_then(|r| r.split_once('@')).ok_or(anyhow!("no relay in link code"))?;
        ensure!(parts.next().is_none(), "long link code");
        Ok(Self { rendezvous, key, kem, relay_id: relay_id.into(), relay_addr: addr.parse()? })
    }
}

/// The messages after the key exchange.
#[derive(Serialize, Deserialize, Debug)]
enum LinkMsg {
    /// Main, so the new device can show whose account it is joining.
    Intro { ipk: Bytes<32>, name: String, avatar: Option<Vec<u8>> },
    Request { device_pk: Bytes<32>, tls_pk: Bytes<32>, kind: DeviceKind, name: String },
    Grant {
        auth:    Box<DeviceAuth>,
        list:    Box<DeviceList>,
        name:    String,
        bio:     String,
        avatar:  Option<Vec<u8>>,
        secrets: AccountSecrets,
    },
    Declined,
    /// The new device stored the grant.
    Linked,
    /// It couldn't, and why.
    Failed(String),
}

impl std::fmt::Debug for AccountSecrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AccountSecrets(..)")
    }
}

/// Both directions of the relay stream, each under its own key.
struct Channel {
    _conn:   quinn::Connection,
    tx:      quinn::SendStream,
    rx:      quinn::RecvStream,
    seal:    ChaCha20Poly1305,
    open:    ChaCha20Poly1305,
    sent:    u64,
    opened:  u64,
}

fn nonce(counter: u64) -> chacha20poly1305::Nonce {
    let mut n = [0u8; 12];
    n[4..].copy_from_slice(&counter.to_be_bytes());
    n.into()
}

/// X25519 between `ours` and `theirs`, both Ed25519 keys, as `identity::shared_with` does.
fn exchange(ours: &SigningKey, theirs: &[u8; 32]) -> Result<Zeroizing<[u8; 32]>> {
    let shared = VerifyingKey::from_bytes(theirs)?.to_montgomery().mul_clamped(ours.to_scalar_bytes());
    let shared = Zeroizing::new(shared.to_bytes());
    ensure!(*shared != [0; 32], "a low-order link key");
    Ok(shared)
}

fn hpke() -> hpke_rs::Hpke<hpke_rs_libcrux::HpkeLibcrux> {
    use hpke_rs_crypto::types::{AeadAlgorithm, KdfAlgorithm, KemAlgorithm};
    hpke_rs::Hpke::new(hpke_rs::Mode::Base, KemAlgorithm::XWingDraft06, KdfAlgorithm::HkdfSha256, AeadAlgorithm::ChaCha20Poly1305)
}

fn kem_hash(pk: &[u8]) -> [u8; 32] {
    blake3::derive_key("promtuz 2026-12 link kem", pk)
}

/// Main: a fresh secret only the holder of the code's X-Wing key opens. Returns what to send.
fn encapsulate(pk: &[u8], aad: &[u8]) -> Result<(Vec<u8>, Zeroizing<[u8; 32]>)> {
    let secret = Zeroizing::new(common::crypto::get_nonce::<32>());
    let (enc, ct) = hpke()
        .seal(&hpke_rs::HpkePublicKey::new(pk.to_vec()), KEM_INFO, aad, secret.as_slice(), None, None, None)
        .map_err(|e| anyhow!("link KEM: {e:?}"))?;
    Ok((postcard::to_allocvec(&(enc, ct))?, secret))
}

fn decapsulate(sk: &[u8], sent: &[u8], aad: &[u8]) -> Result<Zeroizing<[u8; 32]>> {
    let (enc, ct): (Vec<u8>, Vec<u8>) = postcard::from_bytes(sent)?;
    let secret = Zeroizing::new(
        hpke()
            .open(&enc, &hpke_rs::HpkePrivateKey::new(sk.to_vec()), KEM_INFO, aad, &ct, None, None, None)
            .map_err(|_| anyhow!("the link key doesn't match the code"))?,
    );
    Ok(Zeroizing::new(secret.as_slice().try_into().map_err(|_| anyhow!("bad link secret"))?))
}

async fn write_blob(tx: &mut quinn::SendStream, bytes: &[u8]) -> Result<()> {
    tx.write_all(&(bytes.len() as u16).to_be_bytes()).await?;
    Ok(tx.write_all(bytes).await?)
}

async fn read_blob(rx: &mut quinn::RecvStream) -> Result<Vec<u8>> {
    let mut len = [0u8; 2];
    rx.read_exact(&mut len).await?;
    let len = u16::from_be_bytes(len) as usize;
    ensure!(len <= MAX_KEM_BYTES, "link key too large");
    let mut bytes = vec![0u8; len];
    rx.read_exact(&mut bytes).await?;
    Ok(bytes)
}

/// `(main to new, new to main)`, from both the X25519 and the X-Wing secret.
fn keys(code: &LinkCode, shared: &[u8; 32], pq: &[u8; 32], eph: &[u8; 32]) -> [ChaCha20Poly1305; 2] {
    let ikm = Zeroizing::new([shared.as_slice(), pq].concat());
    let hk = hkdf::Hkdf::<sha2::Sha256>::new(Some(&code.rendezvous), &ikm);
    let mut okm = Zeroizing::new([0u8; 64]);
    let info = [b"promtuz-link-v2".as_slice(), eph, &code.key, &code.kem].concat();
    hk.expand(&info, okm.as_mut()).expect("64 bytes is a valid HKDF length");
    [
        ChaCha20Poly1305::new_from_slice(&okm[..32]).expect("32-byte key"),
        ChaCha20Poly1305::new_from_slice(&okm[32..]).expect("32-byte key"),
    ]
}

fn decode(mut plain: Zeroizing<Vec<u8>>) -> Result<LinkMsg> {
    postcard::from_bytes(&plain).or_else(|err| {
        // A main from before hidden chats grants no key for them, the last thing in a grant.
        // Reserved first, or growing would leave the secrets behind.
        let mut padded = Zeroizing::new(Vec::with_capacity(plain.len() + 32));
        padded.append(&mut plain);
        padded.extend([0; 32]);
        match postcard::from_bytes(&padded) {
            Ok(grant @ LinkMsg::Grant { .. }) => Ok(grant),
            _ => Err(err.into()),
        }
    })
}

impl Channel {
    async fn send(&mut self, msg: &LinkMsg) -> Result<()> {
        let plain = Zeroizing::new(postcard::to_allocvec(msg)?);
        let sealed = self.seal.encrypt(&nonce(self.sent), plain.as_slice()).map_err(|_| anyhow!("seal"))?;
        self.sent += 1;
        self.tx.write_all(&(sealed.len() as u32).to_be_bytes()).await?;
        self.tx.write_all(&sealed).await?;
        Ok(())
    }

    async fn recv(&mut self) -> Result<LinkMsg> {
        let mut len = [0u8; 4];
        self.rx.read_exact(&mut len).await?;
        let len = u32::from_be_bytes(len) as usize;
        ensure!(len <= MAX_FRAME, "link frame too large");
        let mut sealed = vec![0u8; len];
        self.rx.read_exact(&mut sealed).await?;
        let plain = self.open.decrypt(&nonce(self.opened), sealed.as_slice()).map_err(|_| anyhow!("open"))?;
        self.opened += 1;
        decode(Zeroizing::new(plain))
    }

    /// Dropping the connection right away would discard what was just sent.
    async fn close(mut self) {
        self.tx.finish().ok();
        let _ = tokio::time::timeout(Duration::from_secs(5), self.tx.stopped()).await;
    }
}

/// Main can scan a code before the new device's own connection has reached the relay.
const JOIN_GRACE: Duration = Duration::from_secs(15);

type Pipe = (quinn::Connection, quinn::SendStream, quinn::RecvStream);

/// Dials the code's relay and joins or opens its rendezvous.
async fn knock(code: &LinkCode, join: bool) -> Result<Pipe> {
    let conn = crate::quic::dialer::connect(code.relay_addr, &code.relay_id).await?;
    let (mut tx, rx) = conn.open_bi().await?;
    CHandshakePacket::Link { rendezvous: Bytes(code.rendezvous), join }.send(&mut tx).await?;
    Ok((conn, tx, rx))
}

/// Main's side; returns once both devices are there.
async fn join(code: &LinkCode) -> Result<Pipe> {
    let deadline = tokio::time::Instant::now() + JOIN_GRACE;
    loop {
        let (conn, tx, mut rx) = knock(code, true).await?;
        match SHandshakePacket::unpack(&mut rx).await? {
            SHandshakePacket::LinkJoined => return Ok((conn, tx, rx)),
            SHandshakePacket::HandshakeResult(ServerHandshakeResultP::Reject { reason })
                if reason == "expired" && tokio::time::Instant::now() < deadline =>
            {
                tokio::time::sleep(Duration::from_millis(500)).await;
            },
            SHandshakePacket::HandshakeResult(r) => bail!("the relay refused the link: {r:?}"),
            other => bail!("unexpected link reply: {other:?}"),
        }
    }
}

fn kind_of(kind: u8) -> DeviceKind {
    match kind {
        1 => DeviceKind::Tablet,
        2 => DeviceKind::Desktop,
        _ => DeviceKind::Phone,
    }
}

fn short_name(name: &str) -> String {
    name.trim().chars().take(MAX_DEVICE_NAME_CHARS).collect()
}

// ---- The new device ----

struct Waiting {
    code:   LinkCode,
    pipe:   Pipe,
    secret: SigningKey,
    kem_sk: Zeroizing<Vec<u8>>,
    kem_pk: Vec<u8>,
    device: SigningKey,
    kind:   DeviceKind,
    name:   String,
}

enum NewSide {
    Waiting(Box<Waiting>),
    /// Main scanned and introduced itself; our request is sent.
    Introduced { channel: Box<Channel>, device: Box<SigningKey>, ipk: Bytes<32> },
}

/// Never held across a wait; `offer` and `cancel` trip the token to stop one.
struct NewState {
    side:   Option<NewSide>,
    cancel: CancellationToken,
}

static NEW_SIDE: LazyLock<Mutex<NewState>> =
    LazyLock::new(|| Mutex::new(NewState { side: None, cancel: CancellationToken::new() }));

fn take_new_side() -> (Option<NewSide>, CancellationToken) {
    let mut state = NEW_SIDE.lock();
    (state.side.take(), state.cancel.clone())
}

async fn unless_cancelled<T>(cancel: &CancellationToken, work: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::select! {
        result = work => result,
        _ = cancel.cancelled() => bail!("linking was cancelled"),
    }
}

/// Who scanned our code.
#[derive(Debug, Clone, uniffi::Record)]
pub struct LinkIntro {
    pub ipk:    Vec<u8>,
    pub name:   String,
    pub avatar: Option<Vec<u8>>,
}

/// A fresh code for this device; any earlier one stops working. `kind` is 0 phone, 1 tablet,
/// 2 desktop.
pub async fn offer(name: String, kind: u8) -> Result<String> {
    ensure!(Identity::local_ipk().is_none(), "this device already has an account");
    let cancel = CancellationToken::new();
    {
        let mut state = NEW_SIDE.lock();
        state.cancel.cancel();
        *state = NewState { side: None, cancel: cancel.clone() };
    }
    let net = core().net.get().ok_or(anyhow!("not initialized"))?;
    let relay = match Relay::fetch_best() {
        Ok(relay) => relay,
        Err(_) => {
            let resolved = Relay::resolve(&net.seeds).await;
            Relay::fetch_best().or_else(|_| Relay::fetch_backoff_candidate()).or_else(|e| resolved.and(Err(e.into())))?
        },
    };
    let secret = common::crypto::get_signing_key();
    let (kem_sk, kem_pk) = crate::device_channel::kem_keypair()?;
    let code = LinkCode {
        rendezvous: common::crypto::get_nonce::<32>(),
        key:        secret.verifying_key().to_bytes(),
        kem:        kem_hash(&kem_pk),
        relay_id:   relay.id.to_string(),
        relay_addr: SocketAddr::new(relay.host.parse()?, relay.port),
    };
    // A code nobody can reach is worse than none.
    let pipe = unless_cancelled(&cancel, async {
        // A relay that moved has to fail out of the cache before the resolver is asked again.
        knock(&code, false).await.inspect_err(|_| _ = relay.record_failure())
    })
    .await?;
    relay.record_success().ok();
    let text = code.to_string();
    let waiting = Waiting {
        code,
        pipe,
        secret,
        kem_sk,
        kem_pk,
        device: common::crypto::get_signing_key(),
        kind: kind_of(kind),
        name: short_name(&name),
    };
    let mut state = NEW_SIDE.lock();
    ensure!(!cancel.is_cancelled(), "linking was cancelled");
    ensure!(Identity::local_ipk().is_none(), "this device already has an account");
    state.side = Some(NewSide::Waiting(Box::new(waiting)));
    Ok(text)
}

/// Stops a pending `await_main` or `await_grant` and drops the code.
pub fn cancel() {
    let mut state = NEW_SIDE.lock();
    state.cancel.cancel();
    state.side = None;
}

/// Waits for main to scan the code, then asks it to link us. Times out with the code.
pub async fn await_main() -> Result<LinkIntro> {
    let (side, cancel) = take_new_side();
    let Some(NewSide::Waiting(w)) = side else { bail!("show a link code first") };
    let w = *w;
    let (channel, ipk, intro) = unless_cancelled(&cancel, async {
        let (conn, mut tx, mut rx) = w.pipe;
        match SHandshakePacket::unpack(&mut rx).await? {
            SHandshakePacket::LinkJoined => {},
            other => bail!("the relay ended the link: {other:?}"),
        }
        write_blob(&mut tx, &w.kem_pk).await?;
        let mut eph = [0u8; 32];
        rx.read_exact(&mut eph).await?;
        let shared = exchange(&w.secret, &eph)?;
        let pq = decapsulate(&w.kem_sk, &read_blob(&mut rx).await?, &[w.code.rendezvous, eph].concat())?;
        let [open, seal] = keys(&w.code, &shared, &pq, &eph);
        let mut channel = Channel { _conn: conn, tx, rx, seal, open, sent: 0, opened: 0 };
        let LinkMsg::Intro { ipk, name, avatar } = channel.recv().await? else {
            bail!("the other device didn't introduce itself");
        };
        let tls_pk = crate::data::device::tls_public(&w.device);
        let request = LinkMsg::Request {
            device_pk: Bytes(w.device.verifying_key().to_bytes()),
            tls_pk:    Bytes(tls_pk),
            kind:      w.kind,
            name:      w.name,
        };
        channel.send(&request).await?;
        Ok((channel, ipk, LinkIntro { ipk: ipk.0.to_vec(), name, avatar }))
    })
    .await?;
    let mut state = NEW_SIDE.lock();
    ensure!(!cancel.is_cancelled(), "linking was cancelled");
    state.side = Some(NewSide::Introduced { channel: Box::new(channel), device: Box::new(w.device), ipk });
    Ok(intro)
}

/// Waits for main to approve, then takes on the account as a linked device.
pub async fn await_grant() -> Result<()> {
    let (side, cancel) = take_new_side();
    let Some(NewSide::Introduced { mut channel, device, ipk }) = side else {
        bail!("wait for the other device first");
    };
    let taken = take_grant(&mut channel, &device, ipk, &cancel).await;
    if let Err(err) = &taken {
        log::warn!("LINK: not linked: {err}");
        channel.send(&LinkMsg::Failed(err.to_string())).await.ok();
    }
    channel.close().await;
    taken
}

async fn take_grant(channel: &mut Channel, device: &SigningKey, ipk: Bytes<32>, cancel: &CancellationToken) -> Result<()> {
    let msg = unless_cancelled(cancel, channel.recv()).await?;
    let LinkMsg::Grant { auth, list, name, bio, avatar, secrets } = msg else {
        bail!("linking was declined");
    };
    ensure!(auth.ipk == ipk, "the grant is for a different account");
    ensure!(
        auth.cert_valid() && auth.device_pk.0 == device.verifying_key().to_bytes(),
        "the certificate isn't for this device"
    );
    ensure!(list.ipk == auth.ipk && list.verify() && list.lists(&auth), "the device list doesn't name this device");
    ensure!(!cancel.is_cancelled(), "linking was cancelled");
    install(&auth, device, &list, name, bio, avatar, &secrets)?;
    crate::sync::snapshot::expect_history();
    // Main takes the device back off the list unless this arrives.
    if let Err(err) = channel.send(&LinkMsg::Linked).await {
        core().db.identity().lock().execute("DELETE FROM identity WHERE id = 0", [])?;
        core().channel_state.lock().take();
        bail!("lost the connection to your other device: {err}");
    }
    crate::data::peer_avatar::notify_changed();
    log::info!("DEVICES: linked as device {}", auth.device_id);
    core().spawn(crate::device_channel::tick());
    Ok(())
}

fn install(
    auth: &DeviceAuth, device: &SigningKey, list: &DeviceList, name: String, bio: String,
    avatar: Option<Vec<u8>>, secrets: &AccountSecrets,
) -> Result<()> {
    let store = core().secure_store.get().ok_or(anyhow!("API is not initialized"))?;
    let seal = |bytes: Vec<u8>| store.seal(bytes).map_err(|e| anyhow!("seal failed: {e}"));
    let enc_dsk = seal(device.as_bytes().to_vec())?;
    let enc_secrets = seal(Zeroizing::new(postcard::to_allocvec(secrets)?).to_vec())?;
    core().db.identity().lock().execute(
        "INSERT INTO identity (id, ipk, enc_isk, created_at, name, avatar, bio, device_auth, enc_dsk,
                               device_list, enc_secrets)
         VALUES (0, ?1, x'', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        rusqlite::params![
            &auth.ipk.0[..],
            now_ms(),
            name,
            avatar,
            bio,
            &auth.to_bytes()[..],
            enc_dsk,
            postcard::to_allocvec(list)?,
            enc_secrets,
        ],
    )?;
    *core().hidden.write() = None;
    core().channel_state.lock().take();
    Ok(())
}

// ---- Main ----

/// Main must finish before the relay's 300 s pipe limit.
const DECIDE_WITHIN: Duration = Duration::from_secs(240);
const ACK_WAIT: Duration = Duration::from_secs(30);

/// A decision belongs to this channel, even when another scan finishes out of order.
pub struct Pending {
    channel:  Channel,
    request:  (Bytes<32>, Bytes<32>, DeviceKind, String),
    deadline: tokio::time::Instant,
}

impl Pending {
    pub fn time_left(&self) -> Duration {
        self.deadline.saturating_duration_since(tokio::time::Instant::now())
    }
}

static MAIN_SIDE: LazyLock<Mutex<Option<Pending>>> = LazyLock::new(|| Mutex::new(None));

/// Every change to our device list reads, bumps and stores it under this, so two never race to
/// the same version.
static LIST_EDIT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The device asking to be linked.
#[derive(Debug, Clone, uniffi::Record)]
pub struct LinkCandidate {
    pub name: String,
    /// 0 phone, 1 tablet, 2 desktop.
    pub kind: u8,
}

/// Main scanned a code: meet the device and learn what it is. Nothing is granted yet.
pub async fn scan(code: &str) -> Result<LinkCandidate> {
    let (candidate, pending) = prepare(code).await?;
    if let Some(replaced) = MAIN_SIDE.lock().replace(pending) {
        core().spawn(decide_request(replaced, false));
    }
    Ok(candidate)
}

/// Rust callers can keep the request with the confirmation instead of using the FFI slot.
pub async fn prepare(code: &str) -> Result<(LinkCandidate, Pending)> {
    ensure!(crate::data::device::is_main(), "only your main device links devices");
    ensure!(crate::data::device::removal().is_none(), "this device was removed");
    let code: LinkCode = code.parse()?;
    let own = crate::data::device::own_list().ok_or(anyhow!("no device list"))?;
    ensure!(own.devices.len() < MAX_DEVICES, "you have the most devices you can link");
    let identity = Identity::get().ok_or(anyhow!("no identity"))?;
    let deadline = tokio::time::Instant::now() + DECIDE_WITHIN;
    let (channel, request) = tokio::time::timeout_at(deadline, meet(&code, &identity))
        .await
        .map_err(|_| anyhow!("the other device stopped answering"))??;
    let (device_pk, tls_pk, kind, name) = request;
    let name = short_name(&name);
    let candidate = LinkCandidate { name: name.clone(), kind: kind as u8 };
    let pending = Pending { channel, request: (device_pk, tls_pk, kind, name), deadline };
    Ok((candidate, pending))
}

async fn meet(code: &LinkCode, identity: &Identity) -> Result<(Channel, (Bytes<32>, Bytes<32>, DeviceKind, String))> {
    let (conn, mut tx, mut rx) = join(code).await?;
    let kem_pk = read_blob(&mut rx).await?;
    ensure!(kem_hash(&kem_pk) == code.kem, "the device's key doesn't match its code");
    let eph = common::crypto::get_signing_key();
    let eph_pub = eph.verifying_key().to_bytes();
    let shared = exchange(&eph, &code.key)?;
    let (sent, pq) = encapsulate(&kem_pk, &[code.rendezvous, eph_pub].concat())?;
    let [seal, open] = keys(code, &shared, &pq, &eph_pub);
    tx.write_all(&eph_pub).await?;
    write_blob(&mut tx, &sent).await?;
    let mut channel = Channel { _conn: conn, tx, rx, seal, open, sent: 0, opened: 0 };
    let intro = LinkMsg::Intro {
        ipk:    Bytes(identity.ipk()),
        name:   identity.name(),
        avatar: identity.avatar(),
    };
    channel.send(&intro).await?;
    let LinkMsg::Request { device_pk, tls_pk, kind, name } = channel.recv().await? else {
        bail!("the other device didn't ask to link");
    };
    Ok((channel, (device_pk, tls_pk, kind, name)))
}

/// The user tapped Link (after the device credential prompt) or Cancel.
pub async fn decide(approve: bool) -> Result<()> {
    let pending = MAIN_SIDE.lock().take().ok_or(anyhow!("scan a link code first"))?;
    decide_request(pending, approve).await
}

pub async fn decide_request(pending: Pending, approve: bool) -> Result<()> {
    let Pending { mut channel, request: (device_pk, tls_pk, kind, name), deadline } = pending;
    if !approve {
        channel.send(&LinkMsg::Declined).await.ok();
        channel.close().await;
        return Ok(());
    }
    ensure!(tokio::time::Instant::now() < deadline, "the link code expired, scan a new one");
    let session = core().session().ok_or(anyhow!("offline"))?;
    let _edit = LIST_EDIT.lock().await;
    ensure!(tokio::time::Instant::now() < deadline, "the link code expired, scan a new one");
    let own = main_list()?;
    ensure!(own.devices.len() < MAX_DEVICES, "you have the most devices you can link");
    ensure!(own.devices.iter().all(|d| d.device_pk != device_pk), "that device is already linked");
    let id = own.max_id + 1;
    let auth = crate::data::device::certify(id, device_pk.0, tls_pk.0)?;
    let mut devices = own.devices.clone();
    devices.push(DeviceEntry { device_id: id, device_pk, tls_pk, kind, name, added_at: now_ms() });
    let list = crate::data::device::sign_list(DeviceList {
        ipk: own.ipk,
        version: own.version + 1,
        devices,
        max_id: id,
        issued_at: now_ms(),
        sig: Bytes([0; 64]),
    })?;
    ensure!(crate::data::device::store_own_list(&list)?, "the new device list was refused");
    let granted = tokio::time::timeout_at(deadline, async {
        // A home must hold the list before the device can sign in or be seated anywhere.
        ensure!(crate::data::device::publish_own_list(&session).await?, "the relays didn't take the new list");
        let identity = Identity::get().ok_or(anyhow!("no identity"))?;
        let grant = LinkMsg::Grant {
            auth: Box::new(auth),
            list: Box::new(list.clone()),
            name: identity.name(),
            bio: identity.details().bio,
            avatar: identity.avatar(),
            secrets: {
                let key = crate::data::backup::account_backup_key()?;
                AccountSecrets {
                    backup_key: key.key,
                    generation: key.generation,
                    hidden_key: *crate::data::identity::hidden_key()?,
                }
            },
        };
        channel.send(&grant).await?;
        match tokio::time::timeout(ACK_WAIT, channel.recv()).await {
            Ok(Ok(LinkMsg::Linked)) => Ok(()),
            Ok(Ok(LinkMsg::Failed(why))) => {
                bail!("the other device couldn't finish: {}", why.chars().take(200).collect::<String>())
            },
            Err(_) => bail!("the other device stopped answering"),
            _ => bail!("the other device closed the link early, update Promtuz on both and try again"),
        }
    })
    .await
    .unwrap_or_else(|_| Err(anyhow!("linking took too long")));
    if let Err(err) = granted {
        unlist(&list, &own).await;
        return Err(err);
    }
    channel.tx.finish().ok();
    crate::sync::snapshot::linked(id);
    // Seat it once it has published KeyPackages; it signs in right after the grant.
    core().spawn(async move {
        for wait in [20, 60, 180] {
            tokio::time::sleep(Duration::from_secs(wait)).await;
            crate::groups::devices::reconcile().await;
            crate::sync::snapshot::seated(id);
            // What a chat got before the device was seated in it follows once it is (8.2).
            crate::sync::snapshot::resume();
        }
    });
    Ok(())
}

/// One of our devices, for Settings › Devices. Main is first.
#[derive(Debug, Clone, uniffi::Record)]
pub struct OwnDevice {
    pub id:          u32,
    pub name:        String,
    /// 0 phone, 1 tablet, 2 desktop.
    pub kind:        u8,
    pub added_at_ms: u64,
    pub this:        bool,
    pub main:        bool,
    /// Main only: history still being copied to this device.
    pub history:     Option<crate::sync::snapshot::HistoryProgress>,
    /// A live P2P link to it: true direct, false through a relay bridge.
    pub link:        Option<bool>,
    /// "Android", "iOS", "macOS", "Windows" or "Linux"; empty until it has told us.
    pub platform:    String,
    /// As its app names them, e.g. "Promtuz 0.7.0" and "Android 15".
    pub app:         String,
    pub system:      String,
    /// 0 when we have never heard from it.
    pub last_seen_ms: u64,
    pub active:      bool,
}

/// An open device repeats its info every 5 minutes.
const ACTIVE_MS: u64 = 6 * 60_000;
const MAX_INFO_CHARS: usize = 64;

static THIS_APP: LazyLock<Mutex<(String, String)>> = LazyLock::new(Default::default);

pub fn set_app_info(app: String, system: String) {
    *THIS_APP.lock() = (app, system);
}

fn platform() -> &'static str {
    match std::env::consts::OS {
        "android" => "Android",
        "ios" => "iOS",
        "macos" => "macOS",
        "windows" => "Windows",
        _ => "Linux",
    }
}

/// What this device tells the others about itself, with every announce.
pub(crate) fn this_info(from: DeviceId) -> common::proto::sync::SyncMsg {
    let (app, system) = THIS_APP.lock().clone();
    let open = !core().presence_idle.load(std::sync::atomic::Ordering::Relaxed);
    common::proto::sync::SyncMsg::DeviceInfo { from, platform: platform().into(), app, system, open }
}

/// True when `from` is new to us, so it hasn't heard about this device either.
pub(crate) fn told(from: DeviceId, platform: &str, app: &str, system: &str, open: bool) -> bool {
    let me = crate::data::device::ThisDevice::get().map(|d| d.id()).ok();
    let listed = crate::data::device::own_list().is_some_and(|l| l.entry(from).is_some());
    if !listed || Some(from) == me {
        return false;
    }
    let cut = |s: &str| s.chars().take(MAX_INFO_CHARS).collect::<String>();
    let conn = core().db.identity().lock();
    let new = conn
        .query_row("SELECT platform = '' FROM own_device_status WHERE device_id = ?1", [from], |r| r.get(0))
        .unwrap_or(true);
    let r = conn.execute(
        "INSERT INTO own_device_status (device_id, platform, app, system, open) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(device_id) DO UPDATE SET platform = excluded.platform, app = excluded.app, system = excluded.system, open = excluded.open",
        (from, cut(platform), cut(app), cut(system), open),
    );
    if let Err(e) = r {
        log::warn!("DEVICES: device {from}'s info not stored: {e}");
    }
    new
}

/// Written at most every 30 s per device.
pub(crate) fn seen(id: DeviceId, at_ms: u64) {
    let r = core().db.identity().lock().execute(
        "INSERT INTO own_device_status (device_id, seen_ms) VALUES (?1, ?2)
         ON CONFLICT(device_id) DO UPDATE SET seen_ms = excluded.seen_ms WHERE excluded.seen_ms > seen_ms + 30000",
        (id, at_ms.min(now_ms()) as i64),
    );
    if let Err(e) = r {
        log::warn!("DEVICES: device {id} last seen not stored: {e}");
    }
}

fn statuses() -> std::collections::HashMap<DeviceId, (u64, String, String, String, bool)> {
    let conn = core().db.identity().lock();
    let rows = conn.prepare("SELECT device_id, seen_ms, platform, app, system, open FROM own_device_status").and_then(|mut s| {
        s.query_map([], |r| Ok((r.get(0)?, (r.get::<_, i64>(1)? as u64, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))))?
            .collect::<Result<_, _>>()
    });
    rows.unwrap_or_default()
}

pub fn own_devices() -> Vec<OwnDevice> {
    let me = crate::data::device::ThisDevice::get().map(|d| d.id()).ok();
    let Some(list) = crate::data::device::own_list() else { return Vec::new() };
    let mut statuses = statuses();
    let now = now_ms();
    list.devices
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let this = Some(d.device_id) == me;
            let link = crate::p2p::link_direct((list.ipk.0, d.device_id));
            let (last_seen_ms, platform, app, system, open) = if this {
                let (app, system) = THIS_APP.lock().clone();
                (now, platform().into(), app, system, true)
            } else {
                statuses.remove(&d.device_id).unwrap_or_default()
            };
            OwnDevice {
                id: d.device_id,
                name: d.name.clone(),
                kind: d.kind as u8,
                added_at_ms: d.added_at,
                this,
                main: i == 0,
                history: if i > 0 { crate::sync::snapshot::outgoing(d.device_id) } else { None },
                link,
                platform,
                app,
                system,
                active: open && now.saturating_sub(last_seen_ms) < ACTIVE_MS,
                last_seen_ms,
            }
        })
        .collect()
}

/// Main takes a device off the list. Relays stop serving it once they hold the shorter list, and
/// reconcile removes its leaves. Offline, the list goes out on the next connect.
pub async fn remove(id: DeviceId) -> Result<()> {
    let _edit = LIST_EDIT.lock().await;
    let own = main_list()?;
    ensure!(own.devices.first().is_some_and(|d| d.device_id != id), "your main device can't be removed");
    ensure!(own.devices.iter().any(|d| d.device_id == id), "that device isn't linked");
    let devices = own.devices.iter().filter(|d| d.device_id != id).cloned().collect();
    replace_list(&own, devices, true)
}

pub async fn remove_others() -> Result<()> {
    let _edit = LIST_EDIT.lock().await;
    let own = main_list()?;
    ensure!(own.devices.len() > 1, "no other devices are linked");
    replace_list(&own, own.devices[..1].to_vec(), true)
}

pub async fn rename(id: DeviceId, name: String) -> Result<()> {
    let _edit = LIST_EDIT.lock().await;
    let own = main_list()?;
    let name = short_name(&name);
    ensure!(!name.is_empty(), "a device needs a name");
    let mut devices = own.devices.clone();
    let entry = devices.iter_mut().find(|d| d.device_id == id).ok_or(anyhow!("that device isn't linked"))?;
    if entry.name == name {
        return Ok(());
    }
    entry.name = name;
    replace_list(&own, devices, false)
}

/// A linked device about to wipe itself tells main, which takes it off the list. Returns once the
/// note is out; offline, it fails and main keeps listing the device until removed by hand.
pub async fn leave() -> Result<()> {
    ensure!(!crate::data::device::is_main(), "your main device can't leave the account");
    let device = crate::data::device::ThisDevice::get()?;
    let sig = ed25519_dalek::Signer::sign(device.key(), &common::proto::sync::leaving_input(&device.ipk(), device.id()));
    let msg = common::proto::sync::SyncMsg::Leaving { from: device.id(), sig: common::types::bytes::Bytes(sig.to_bytes()) };
    // Delivery bounds its own wait; Ok means a relay holds the note.
    crate::sync::send_now(msg).await
}

/// Main's side of [`leave`]: only the device's own key can take it off.
pub(crate) async fn left(from: DeviceId, sig: [u8; 64]) {
    if !crate::data::device::is_main() {
        return;
    }
    let Some(list) = crate::data::device::own_list() else { return };
    if !leaving_valid(&list, from, &sig) {
        return log::warn!("DEVICES: refused a leaving note for device {from}");
    }
    if let Err(e) = remove(from).await {
        log::warn!("DEVICES: couldn't take a leaving device off the list: {e}");
    }
}

/// A linked (never main) device on the list, signed with that device's own key.
fn leaving_valid(list: &DeviceList, from: DeviceId, sig: &[u8; 64]) -> bool {
    list.devices.iter().skip(1).find(|d| d.device_id == from).is_some_and(|entry| {
        let input = common::proto::sync::leaving_input(&list.ipk.0, from);
        common::crypto::verify_ed25519(&entry.device_pk.0, &input, sig).is_ok()
    })
}

fn main_list() -> Result<DeviceList> {
    ensure!(crate::data::device::is_main(), "only your main device changes the device list");
    ensure!(crate::data::device::removal().is_none(), "this device was removed");
    crate::data::device::own_list().ok_or(anyhow!("no device list"))
}

fn replace_list(own: &DeviceList, devices: Vec<DeviceEntry>, removed: bool) -> Result<()> {
    let list = crate::data::device::sign_list(DeviceList {
        version: own.version + 1,
        devices,
        issued_at: now_ms(),
        ..own.clone()
    })?;
    ensure!(crate::data::device::store_own_list(&list)?, "the new device list was refused");
    if removed {
        crate::data::app_prefs::set(crate::data::backup::ROTATION_DUE, "1")?;
    }
    core().spawn(async move {
        if let Some(session) = core().session()
            && !matches!(crate::data::device::publish_own_list(&session).await, Ok(true))
        {
            log::warn!("DEVICES: the new list goes out on the next connect");
        }
        if removed {
            crate::groups::devices::reconcile().await;
            crate::data::backup::rotate_if_due().await;
            tokio::time::sleep(Duration::from_secs(30)).await;
            crate::groups::devices::reconcile().await;
        }
        crate::data::backup::rotate_if_due().await;
    });
    Ok(())
}

/// Takes a device that never finished linking back off the list, with a newer version so
/// relays that took `added` replace it. Its id stays used.
async fn unlist(added: &DeviceList, before: &DeviceList) {
    let undo = DeviceList {
        version: added.version + 1,
        devices: before.devices.clone(),
        issued_at: now_ms(),
        ..added.clone()
    };
    let stored = crate::data::device::sign_list(undo).and_then(|l| crate::data::device::store_own_list(&l));
    if !matches!(stored, Ok(true)) {
        log::error!("DEVICES: couldn't take an unfinished device off the list: {stored:?}");
        return;
    }
    if let Err(e) = crate::data::app_prefs::set(crate::data::backup::ROTATION_DUE, "1") {
        log::error!("DEVICES: couldn't mark backup rotation due: {e}");
    }
    if let Some(session) = core().session()
        && !matches!(crate::data::device::publish_own_list(&session).await, Ok(true))
    {
        log::warn!("DEVICES: the shorter list goes out on the next connect");
    }
    core().spawn(async move {
        crate::groups::devices::reconcile().await;
        crate::data::backup::rotate_if_due().await;
        tokio::time::sleep(Duration::from_secs(30)).await;
        crate::groups::devices::reconcile().await;
        crate::data::backup::rotate_if_due().await;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only a device's own key takes it off the list; another linked device can't, and main never leaves.
    #[test]
    fn a_leaving_note_only_counts_from_that_device() {
        use ed25519_dalek::Signer;
        let key = |b: u8| SigningKey::from_bytes(&[b; 32]);
        let entry = |id: DeviceId, k: &SigningKey| DeviceEntry {
            device_id: id,
            device_pk: common::types::bytes::Bytes(k.verifying_key().to_bytes()),
            tls_pk:    common::types::bytes::Bytes([0; 32]),
            kind:      DeviceKind::Phone,
            name:      String::new(),
            added_at:  0,
        };
        let (main, phone, tablet) = (key(1), key(2), key(3));
        let ipk = [9; 32];
        let list = DeviceList {
            ipk:       common::types::bytes::Bytes(ipk),
            version:   3,
            devices:   vec![entry(0, &main), entry(1, &phone), entry(2, &tablet)],
            max_id:    2,
            issued_at: 0,
            sig:       common::types::bytes::Bytes([0; 64]),
        };
        let sign = |k: &SigningKey, id| k.sign(&common::proto::sync::leaving_input(&ipk, id)).to_bytes();
        assert!(leaving_valid(&list, 1, &sign(&phone, 1)));
        assert!(!leaving_valid(&list, 2, &sign(&phone, 2)));
        assert!(!leaving_valid(&list, 1, &sign(&phone, 2)));
        assert!(!leaving_valid(&list, 0, &sign(&main, 0)));
        assert!(!leaving_valid(&list, 7, &sign(&phone, 7)));
    }

    #[test]
    fn a_grant_from_before_hidden_chats_still_links() {
        let device = crate::test_support::device(7, 2);
        let grant = LinkMsg::Grant {
            auth: Box::new(device.auth),
            list: Box::new(DeviceList {
                ipk: device.auth.ipk,
                version: 1,
                devices: vec![],
                max_id: 1,
                issued_at: 1,
                sig: Bytes([0; 64]),
            }),
            name: "Dana".into(),
            bio: String::new(),
            avatar: None,
            secrets: AccountSecrets { backup_key: [5; 32], generation: 2, hidden_key: [6; 32] },
        };
        let mut plain = postcard::to_allocvec(&grant).unwrap();
        plain.truncate(plain.len() - 32);
        let LinkMsg::Grant { secrets, .. } = decode(plain.clone().into()).unwrap() else { panic!() };
        assert_eq!((secrets.backup_key, secrets.generation, secrets.hidden_key), ([5; 32], 2, [0; 32]));
        plain.truncate(plain.len() - 10);
        assert!(decode(plain.into()).is_err());
    }

    /// The code survives its text form, and main and the new device derive the same keys only
    /// with both keys the code names.
    #[test]
    fn a_code_round_trips_and_only_its_keys_open_the_channel() {
        let secret = SigningKey::from_bytes(&[7; 32]);
        let (kem_sk, kem_pk) = crate::device_channel::kem_keypair().unwrap();
        let code = LinkCode {
            rendezvous: [1; 32],
            key:        secret.verifying_key().to_bytes(),
            kem:        kem_hash(&kem_pk),
            relay_id:   "relay-a".into(),
            relay_addr: "10.0.0.2:4433".parse().unwrap(),
        };
        assert_eq!(code.to_string().parse::<LinkCode>().unwrap(), code);
        let old = format!("promtuz-link:1|{}|{}|relay-a@10.0.0.2:4433", "01".repeat(32), "02".repeat(32));
        let err = old.parse::<LinkCode>().unwrap_err().to_string();
        assert!(err.contains("update"), "an old code asks for an update: {err}");

        let eph = SigningKey::from_bytes(&[8; 32]);
        let eph_pub = eph.verifying_key().to_bytes();
        let aad = [code.rendezvous, eph_pub].concat();
        let (sent, pq) = encapsulate(&kem_pk, &aad).unwrap();
        let [main_seal, _] = keys(&code, &exchange(&eph, &code.key).unwrap(), &pq, &eph_pub);
        let opened = decapsulate(&kem_sk, &sent, &aad).unwrap();
        let [new_open, _] = keys(&code, &exchange(&secret, &eph_pub).unwrap(), &opened, &eph_pub);
        let sealed = main_seal.encrypt(&nonce(0), b"intro".as_slice()).unwrap();
        assert_eq!(new_open.decrypt(&nonce(0), sealed.as_slice()).unwrap(), b"intro");

        let stranger = SigningKey::from_bytes(&[9; 32]);
        let [wrong, _] = keys(&code, &exchange(&stranger, &eph_pub).unwrap(), &opened, &eph_pub);
        assert!(wrong.decrypt(&nonce(0), sealed.as_slice()).is_err(), "X25519 alone is checked");
        let [wrong, _] = keys(&code, &exchange(&secret, &eph_pub).unwrap(), &[0; 32], &eph_pub);
        assert!(wrong.decrypt(&nonce(0), sealed.as_slice()).is_err(), "X-Wing alone is checked");
        let (other_sk, _) = crate::device_channel::kem_keypair().unwrap();
        assert!(decapsulate(&other_sk, &sent, &aad).is_err());
        assert!(decapsulate(&kem_sk, &sent, &[0; 64]).is_err(), "bound to this rendezvous and key");
    }
}
