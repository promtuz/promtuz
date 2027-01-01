//! Encrypted sticker downloads, pack installation and resumable publishing.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;
use std::time::Instant;

use anyhow::Context;
use anyhow::Result;
use anyhow::anyhow;
use anyhow::bail;
use chacha20poly1305::KeyInit;
use chacha20poly1305::XChaCha20Poly1305;
use chacha20poly1305::XNonce;
use chacha20poly1305::aead::Aead;
use chacha20poly1305::aead::Payload;
use common::node::capability::NodeCapabilities;
use common::proto::client_res::ClientRequest;
use common::proto::client_res::ClientResponse;
use common::proto::pack::Packer;
use common::proto::pack::Unpacker;
use common::proto::push::GatewayRequest;
use common::proto::sticker::BLOB_MAX_BYTES;
use common::proto::sticker::MANIFEST_MAX_BYTES;
use common::proto::sticker::MAX_PACKS_PER_CREATOR;
use common::proto::sticker::Manifest;
use common::proto::sticker::ManifestEnvelope;
use common::proto::sticker::ManifestSticker;
use common::proto::sticker::LABEL_NAME_MAX;
use common::proto::sticker::PACK_MAX_STICKERS;
use common::proto::sticker::PACK_NAME_MAX;
use common::proto::sticker::PackDetails;
use common::proto::sticker::STICKER_EDGE;
use common::proto::sticker::StickerLabel;
use common::proto::sticker::StickerRef;
use common::proto::sticker::StoreReject;
use common::proto::sticker::StoreRequest;
use common::proto::sticker::StoreResponse;
use common::proto::sticker::blob_key;
use common::proto::sticker::blob_path;
use common::proto::sticker::blob_put_signing_input;
use common::proto::sticker::details_path;
use common::proto::sticker::details_signing_input;
use common::proto::sticker::manifest_keys_signing_input;
use common::proto::sticker::manifest_path;
use common::proto::sticker::manifest_signing_input;
use common::types::bytes::Bytes;
use common::utils::now_ms;
use common::utils::now_secs;

use crate::platform::Refused;
use parking_lot::Mutex;

use crate::account::identity::Identity;
use crate::stickers::store as db;
use crate::stickers::store::PackRow;
use crate::stickers::store::StickerRow;
use crate::net::dialer::connect_to_any_seed;
use crate::state::core;

pub mod links;
pub mod store;
pub mod tray;

const CACHE_DIR: &str = "stickers";
const STICKER_AAD: &[u8] = b"promtuz-sticker-v1";
const DETAILS_AAD: &[u8] = b"promtuz-sticker-details-v1";
const MANIFEST_AAD: &[u8] = b"promtuz-sticker-manifest-v1";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const REFRESH_EVERY: Duration = Duration::from_secs(10 * 60);

const CACHE_MAX_BYTES: u64 = 128 * 1024 * 1024;

// Concurrent reads of the same sticker share one download.
type Gates = HashMap<([u8; 16], [u8; 32]), Weak<tokio::sync::Mutex<()>>>;

pub(crate) struct Stickers {
    http:             OnceLock<reqwest::Client>,
    inflight:         Mutex<Gates>,
    refreshed:        Mutex<HashMap<[u8; 16], Instant>>,
    cache_generation: AtomicU64,
    cache_writes:     tokio::sync::Mutex<()>,
    downloads:        tokio::sync::Semaphore,
    publishing:       tokio::sync::Mutex<()>,
}

impl Default for Stickers {
    fn default() -> Self {
        Self {
            http:             OnceLock::new(),
            inflight:         Default::default(),
            refreshed:        Default::default(),
            cache_generation: AtomicU64::new(0),
            cache_writes:     Default::default(),
            downloads:        tokio::sync::Semaphore::new(4),
            publishing:       Default::default(),
        }
    }
}

pub struct SourceImage {
    pub image: media::image::PreparedImage,
}

pub struct PackView {
    pub pack: PackRow,
    pub stickers: Vec<StickerRow>,
}

fn cache_root() -> PathBuf {
    PathBuf::from(core().db.files_dir(CACHE_DIR))
}

pub fn cache_path(pack: &[u8; 16], id: &[u8; 32]) -> PathBuf {
    cache_root().join(hex::encode(pack)).join(hex::encode(id))
}

fn aad_sticker(id: &[u8; 32]) -> Vec<u8> {
    [STICKER_AAD, id.as_slice()].concat()
}

fn aad_manifest(pack: &[u8; 16]) -> Vec<u8> {
    [MANIFEST_AAD, pack.as_slice()].concat()
}

fn aad_details(pack: &[u8; 16]) -> Vec<u8> {
    [DETAILS_AAD, pack.as_slice()].concat()
}

/// `nonce ‖ ciphertext` under the pack token.
fn seal(token: &[u8; 32], aad: &[u8], plain: &[u8]) -> Vec<u8> {
    let nonce = common::crypto::get_nonce::<24>();
    let ct = XChaCha20Poly1305::new(token.into())
        .encrypt(&XNonce::from(nonce), Payload { msg: plain, aad })
        .expect("xchacha encrypt");
    [nonce.as_slice(), &ct].concat()
}

fn open(token: &[u8; 32], aad: &[u8], blob: &[u8]) -> Result<Vec<u8>> {
    if blob.len() < 24 + 16 {
        bail!("object too short to be sealed");
    }
    let (nonce, ct) = blob.split_at(24);
    XChaCha20Poly1305::new(token.into())
        .decrypt(&XNonce::try_from(nonce).expect("24-byte nonce"), Payload { msg: ct, aad })
        .map_err(|_| anyhow!("wrong token or corrupted object"))
}

pub async fn fetch(r: &StickerRef) -> Result<Vec<u8>> {
    if r.pack == tray::TRAY {
        return Ok(tray::get(&r.id)?.avif);
    }
    let path = cache_path(&r.pack, &r.id);
    if let Ok(bytes) = tokio::fs::read(&path).await {
        return Ok(bytes);
    }
    let stickers = &core().stickers;
    let gate = {
        let mut gates = stickers.inflight.lock();
        gates.retain(|_, g| g.strong_count() > 0);
        let entry = gates.entry((r.pack, r.id)).or_default();
        entry.upgrade().unwrap_or_else(|| {
            let gate = Arc::new(tokio::sync::Mutex::new(()));
            *entry = Arc::downgrade(&gate);
            gate
        })
    };
    let _held = gate.lock().await;
    if let Ok(bytes) = tokio::fs::read(&path).await {
        return Ok(bytes);
    }
    let generation = stickers.cache_generation.load(Ordering::Relaxed);
    let _permit = stickers.downloads.acquire().await?;
    let blob = get_object(r.store, &blob_path(&r.pack, &blob_key(&r.token, &r.id)), BLOB_MAX_BYTES)
        .await?;
    let plain = open(&r.token, &aad_sticker(&r.id), &blob).context("open sticker")?;
    if blake3::hash(&plain).as_bytes() != &r.id {
        bail!("sticker bytes don't match their id");
    }
    let _write = stickers.cache_writes.lock().await;
    if stickers.cache_generation.load(Ordering::Relaxed) == generation {
        let root = cache_root();
        if let Err(e) = write_atomic(&path, &plain).await {
            log::debug!("STICKERS: cache write: {e:#}");
        } else if let Err(e) =
            core().spawn_blocking(move || trim_cache(&root, CACHE_MAX_BYTES))
                .await
                .context("cache cleanup task")
                .and_then(|result| result)
        {
            log::debug!("STICKERS: cache cleanup: {e:#}");
        }
    }
    Ok(plain)
}

async fn fetch_manifest(pack: [u8; 16], store: u16, token: [u8; 32]) -> Result<Manifest> {
    // A manifest changes in place; bypass CDN copies during refresh and retry.
    let path = format!("{}?v={}", manifest_path(&pack), now_ms());
    let raw = get_object(store, &path, MANIFEST_MAX_BYTES + 256).await?;
    let env = ManifestEnvelope::deser(&raw).context("manifest envelope")?;
    if env.pack_id != pack || !env.verify() {
        bail!("manifest signature does not verify");
    }
    let plain = open(&token, &aad_manifest(&pack), &env.manifest_blob).context("open manifest")?;
    let m = Manifest::deser(&plain).context("manifest")?;
    if env.store != store
        || m.pack_id != pack
        || m.creator != env.creator.0
        || m.version != env.version
        || m.store_id != store
    {
        bail!("manifest disagrees with its envelope");
    }
    if m.name.trim().is_empty() || m.name.chars().count() > PACK_NAME_MAX {
        bail!("manifest name out of bounds");
    }
    let mut ids = std::collections::HashSet::new();
    if m.stickers.is_empty()
        || m.stickers.iter().any(|s| {
            s.width == 0
                || s.height == 0
                || s.width as u32 > STICKER_EDGE
                || s.height as u32 > STICKER_EDGE
                || !ids.insert(s.id)
        })
    {
        bail!("invalid sticker roster");
    }
    Ok(m)
}

async fn fetch_details(pack: &PackRow) -> Result<PackDetails> {
    let path = format!("{}?v={}", details_path(&pack.pack_id), now_ms());
    let blob = get_object(pack.store_id, &path, BLOB_MAX_BYTES).await?;
    Ok(PackDetails::deser(&open(&pack.token, &aad_details(&pack.pack_id), &blob)?)?)
}

/// Most packs have none. Names that are here stay when those in the store are older.
pub(crate) async fn keep_labels(pack: &PackRow) {
    let got = async {
        let details = fetch_details(pack).await?;
        if details.version >= pack.version || db::labels_of(&pack.pack_id).is_empty() {
            db::set_labels(&pack.pack_id, &details.labels)?;
        }
        anyhow::Ok(())
    };
    if let Err(e) = got.await {
        log::debug!("STICKERS: names of {}: {e:#}", hex::encode(&pack.pack_id[..4]));
    }
}

fn admissible(m: &Manifest, kept: Option<&PackRow>) -> Result<()> {
    if let Some(k) = kept {
        if k.creator != m.creator {
            bail!("pack creator changed");
        }
        if m.version < k.version {
            bail!("manifest is older than the one kept");
        }
    }
    Ok(())
}

fn rows_of(m: &Manifest, token: [u8; 32], added_at: u64) -> (PackRow, Vec<StickerRow>) {
    let pack = PackRow {
        pack_id: m.pack_id,
        store_id: m.store_id,
        token,
        creator: m.creator,
        version: m.version,
        name: m.name.trim().to_string(),
        added_at,
    };
    let stickers = m
        .stickers
        .iter()
        .enumerate()
        .map(|(i, s)| StickerRow {
            pack_id: m.pack_id,
            sticker_id: s.id,
            position: i as u32,
            width: s.width,
            height: s.height,
        })
        .collect();
    (pack, stickers)
}

pub async fn preview(r: &StickerRef) -> Result<PackView> {
    let kept = db::get_pack(&r.pack);
    let m = fetch_manifest(r.pack, r.store, r.token).await?;
    admissible(&m, kept.as_ref())?;
    let added_at = kept.map(|k| k.added_at).unwrap_or_else(now_secs);
    let (pack, stickers) = rows_of(&m, r.token, added_at);
    Ok(PackView { pack, stickers })
}

pub async fn install(r: &StickerRef) -> Result<()> {
    let view = preview(r).await?;
    db::upsert_pack(&view.pack, &view.stickers)?;
    crate::sync::stickers::installed(&view.pack);
    keep_labels(&view.pack).await;
    Ok(())
}

/// Cached message images stay available offline.
pub fn remove(pack: &[u8; 16]) -> Result<()> {
    remove_here(pack)?;
    crate::sync::stickers::removed(pack);
    Ok(())
}

/// Removed on another of our devices.
pub(crate) fn remove_here(pack: &[u8; 16]) -> Result<()> {
    db::remove_pack(pack)?;
    core().stickers.refreshed.lock().remove(pack);
    Ok(())
}

pub async fn refresh_kept() {
    if let Ok(_publishing) = core().stickers.publishing.try_lock() {
        match db::pending_uploads() {
            Ok(uploads) => {
                for pending in uploads {
                    if let Err(e) = resume_upload(&pending).await {
                        log::debug!("STICKERS: pending upload: {e:#}");
                    }
                }
            },
            Err(e) => log::warn!("STICKERS: pending uploads: {e:#}"),
        }
    }
    let due: Vec<PackRow> = {
        let refreshed = core().stickers.refreshed.lock();
        db::list_packs()
            .into_iter()
            .filter(|p| refreshed.get(&p.pack_id).is_none_or(|t| t.elapsed() >= REFRESH_EVERY))
            .collect()
    };
    for kept in due {
        let first = core().stickers.refreshed.lock().insert(kept.pack_id, Instant::now()).is_none();
        match fetch_manifest(kept.pack_id, kept.store_id, kept.token).await {
            Ok(m) if m.version > kept.version && admissible(&m, Some(&kept)).is_ok() => {
                let (pack, stickers) = rows_of(&m, kept.token, kept.added_at);
                if let Err(e) = db::refresh_pack(&kept, &pack, &stickers) {
                    log::warn!(
                        "STICKERS: refresh of {} not kept: {e:#}",
                        hex::encode(&kept.pack_id[..4])
                    );
                }
                keep_labels(&pack).await;
            },
            // A backup brings packs without them.
            Ok(_) if first => keep_labels(&kept).await,
            Ok(_) => {},
            Err(e) => log::debug!(
                "STICKERS: refresh of {} failed: {e:#}",
                hex::encode(&kept.pack_id[..4])
            ),
        }
    }
}

pub async fn create(name: String, images: Vec<SourceImage>) -> Result<[u8; 16]> {
    let _publishing = core().stickers.publishing.lock().await;
    let name = well_named(&name)?;
    if images.is_empty() || images.len() > PACK_MAX_STICKERS {
        bail!("a pack holds 1..={PACK_MAX_STICKERS} stickers");
    }
    let creator = Identity::local_ipk().context("no identity")?;
    if let Some(pending) = db::pending_uploads()?
        .into_iter()
        .find(|p| p.pack.creator == creator && p.pack.name == name)
    {
        resume_upload(&pending).await?;
        append_images(pending.pack.pack_id, images).await?;
        return Ok(pending.pack.pack_id);
    }
    let pack = common::crypto::get_nonce::<16>();
    publish(
        pack,
        common::crypto::get_nonce::<32>(),
        default_store().await?,
        name,
        1,
        Vec::new(),
        images,
    )
    .await?;
    Ok(pack)
}

pub async fn append(pack: [u8; 16], images: Vec<SourceImage>) -> Result<()> {
    let _publishing = core().stickers.publishing.lock().await;
    if let Some(pending) = db::pending_uploads()?.into_iter().find(|p| p.pack.pack_id == pack) {
        resume_upload(&pending).await?;
    }
    append_images(pack, images).await
}

/// A sticker as it should be in a pack, and where its picture is now.
pub struct Wanted {
    pub from:   StickerRef,
    pub width:  u16,
    pub height: u16,
    pub name:   String,
    pub emoji:  String,
}

fn well_named(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > PACK_NAME_MAX {
        bail!("name must be 1..={PACK_NAME_MAX} characters");
    }
    Ok(name.into())
}

/// Makes a pack of ours hold exactly these, in this order. One that isn't here yet is made.
/// Whatever it has that isn't in `seen` was added meanwhile, and comes on top.
pub async fn edit(pack_id: [u8; 16], name: String, wanted: Vec<Wanted>, seen: &[[u8; 32]]) -> Result<()> {
    let _publishing = core().stickers.publishing.lock().await;
    let name = well_named(&name)?;
    if wanted.is_empty() {
        return Err(Refused("A pack needs at least one sticker.".into()).into());
    }
    if let Some(pending) = db::pending_uploads()?.into_iter().find(|p| p.pack.pack_id == pack_id) {
        resume_upload(&pending).await?;
    }
    let creator = Identity::local_ipk().context("no identity")?;
    let mut pack = match db::get_pack(&pack_id) {
        Some(kept) => kept,
        None => PackRow {
            pack_id,
            store_id: default_store().await?,
            token: common::crypto::get_nonce::<32>(),
            creator,
            version: 0,
            name: String::new(),
            added_at: now_secs(),
        },
    };
    anyhow::ensure!(pack.creator == creator, "only the creator can change a pack");
    pack.name = name;

    let here = db::stickers_of(&pack_id)?;
    let mut held: Vec<[u8; 32]> = here.iter().map(|it| it.sticker_id).collect();
    // Nobody can have taken away names that weren't here yet.
    let unnamed = !here.is_empty() && db::labels_of(&pack_id).is_empty();
    if unnamed {
        keep_labels(&pack).await;
    }
    let known = db::labels_of(&pack_id);
    let label = |id: &[u8; 32]| known.iter().find(|it| it.id == *id).cloned();
    let (mut rows, mut labels, mut blobs): (Vec<StickerRow>, Vec<StickerLabel>, Vec<_>) = Default::default();
    for it in wanted {
        let id = it.from.id;
        if rows.iter().any(|row| row.sticker_id == id) {
            continue;
        }
        if !held.contains(&id) {
            let plain = fetch(&it.from).await?;
            if let Err(e) = write_atomic(&cache_path(&pack_id, &id), &plain).await {
                log::debug!("STICKERS: cache write: {e:#}");
            }
            blobs.push(blob_request(&pack, blob_key(&pack.token, &id), seal(&pack.token, &aad_sticker(&id), &plain))?);
        }
        let name: String = it.name.trim().chars().take(LABEL_NAME_MAX).collect();
        if name.is_empty() && it.emoji.is_empty() {
            labels.extend(label(&id).filter(|_| unnamed));
        } else {
            labels.push(StickerLabel { id, name, emoji: it.emoji.chars().take(LABEL_NAME_MAX).collect() });
        }
        rows.push(StickerRow { pack_id, sticker_id: id, position: 0, width: it.width, height: it.height });
    }
    for row in here {
        if !seen.contains(&row.sticker_id) && !rows.iter().any(|it| it.sticker_id == row.sticker_id) {
            labels.extend(label(&row.sticker_id));
            rows.push(row);
        }
    }
    for _ in 0..3 {
        if rows.len() > PACK_MAX_STICKERS {
            return Err(Refused(format!("A pack can hold up to {PACK_MAX_STICKERS} stickers.")).into());
        }
        rows.iter_mut().zip(0..).for_each(|(row, at)| row.position = at);
        pack.version = pack.version.checked_add(1).context("pack version exhausted")?;
        let mut requests = blobs.clone();
        requests.push(manifest_request(&pack, &rows)?);
        match upload(&requests).await {
            Ok(()) => {
                db::upsert_pack(&pack, &rows)?;
                db::set_labels(&pack_id, &labels)?;
                // Without them the pack is whole. An older gateway doesn't take any.
                if !(labels.is_empty() && known.is_empty())
                    && let Err(e) = upload(&[details_request(&pack, labels)?]).await
                {
                    log::warn!("STICKERS: names of {}: {e:#}", hex::encode(&pack_id[..4]));
                }
                core().stickers.refreshed.lock().insert(pack_id, Instant::now());
                crate::sync::stickers::installed(&pack);
                return Ok(());
            },
            Err(e) if e.downcast_ref::<StoreReject>() == Some(&StoreReject::StaleVersion) => {
                let latest = fetch_manifest(pack_id, pack.store_id, pack.token).await?;
                admissible(&latest, db::get_pack(&pack_id).as_ref())?;
                let theirs = rows_of(&latest, pack.token, pack.added_at).1;
                let more: Vec<_> = theirs.iter().filter(|it| !held.contains(&it.sticker_id) && !rows.iter().any(|row| row.sticker_id == it.sticker_id)).cloned().collect();
                if let Ok(details) = fetch_details(&pack).await {
                    labels.extend(details.labels.into_iter().filter(|it| more.iter().any(|row| row.sticker_id == it.id)));
                }
                rows.extend(more);
                held.extend(theirs.iter().map(|it| it.sticker_id));
                pack.version = latest.version;
            },
            Err(e) => return Err(e),
        }
    }
    Err(Refused("The pack changed on another device. Try again.".into()).into())
}

async fn append_images(pack: [u8; 16], images: Vec<SourceImage>) -> Result<()> {
    let kept = db::get_pack(&pack).context("pack not installed")?;
    if kept.creator != Identity::local_ipk().context("no identity")? {
        bail!("only the creator can add to a pack");
    }
    if images.is_empty() || images.len() > PACK_MAX_STICKERS {
        bail!("invalid sticker count");
    }
    let existing = db::stickers_of(&pack)?;
    let version = kept.version.checked_add(1).context("pack version exhausted")?;
    publish(pack, kept.token, kept.store_id, kept.name.clone(), version, existing, images).await
}

async fn resume_upload(pending: &db::PendingUpload) -> Result<()> {
    anyhow::ensure!(
        Identity::get().is_some_and(|i| i.ipk() == pending.pack.creator),
        "upload belongs to another identity"
    );
    let mut pending = pending.clone();
    // A manifest request saved without its keys signature reads as zeros.
    for req in &mut pending.requests {
        if let StoreRequest::PutManifest { env, keys, sig } = req
            && sig.0 == [0; 64]
        {
            *sig = keys_sig(env, keys)?;
        }
    }
    for _ in 0..3 {
        match upload(&pending.requests).await {
            Ok(()) => {
                db::finish_upload(&pending)?;
                core().stickers.refreshed.lock().insert(pending.pack.pack_id, Instant::now());
                return Ok(());
            },
            Err(e) if e.downcast_ref::<StoreReject>() == Some(&StoreReject::StaleVersion) => {
                let p = &pending.pack;
                let latest = fetch_manifest(p.pack_id, p.store_id, p.token).await?;
                admissible(&latest, Some(p))?;
                let (mut pack, mut stickers) = rows_of(&latest, p.token, p.added_at);
                for s in &pending.stickers {
                    if !stickers.iter().any(|known| known.sticker_id == s.sticker_id) {
                        let mut s = s.clone();
                        s.position = stickers.len() as u32;
                        stickers.push(s);
                    }
                }
                if stickers.len() == latest.stickers.len() {
                    pending.pack = pack;
                    pending.stickers = stickers;
                    db::finish_upload(&pending)?;
                    return Ok(());
                }
                anyhow::ensure!(stickers.len() <= PACK_MAX_STICKERS, "pack is full");
                pack.version = pack.version.checked_add(1).context("pack version exhausted")?;
                pending.requests.retain(|r| matches!(r, StoreRequest::PutBlob { .. }));
                pending.requests.push(manifest_request(&pack, &stickers)?);
                pending.pack = pack;
                pending.stickers = stickers;
                db::save_upload(&pending)?;
            },
            Err(e) => {
                let reject = e.downcast_ref::<StoreReject>();
                if reject.is_some_and(|it| *it != StoreReject::Unavailable) {
                    db::drop_upload(&pending.pack.pack_id)?;
                }
                return Err(e);
            },
        }
    }
    Err(Refused("The pack changed on another device. Try again.".into()).into())
}

fn manifest_request(pack: &PackRow, stickers: &[StickerRow]) -> Result<StoreRequest> {
    let manifest = Manifest {
        pack_id: pack.pack_id,
        store_id: pack.store_id,
        creator: pack.creator,
        version: pack.version,
        name: pack.name.clone(),
        stickers: stickers
            .iter()
            .map(|s| ManifestSticker { id: s.sticker_id, width: s.width, height: s.height })
            .collect(),
    };
    let manifest_blob = seal(&pack.token, &aad_manifest(&pack.pack_id), &manifest.ser()?);
    let device = crate::devices::this_for(&pack.creator)?;
    let sig = ed25519_dalek::Signer::sign(
        &device,
        &manifest_signing_input(&pack.pack_id, pack.store_id, pack.version, &manifest_blob),
    );
    let env = ManifestEnvelope {
        pack_id: pack.pack_id,
        store: pack.store_id,
        creator: Bytes(pack.creator),
        device: device.auth,
        version: pack.version,
        manifest_blob,
        sig: Bytes(sig.to_bytes()),
    };
    let keys: Vec<_> =
        stickers.iter().map(|s| Bytes(blob_key(&pack.token, &s.sticker_id))).collect();
    let sig = keys_sig(&env, &keys)?;
    Ok(StoreRequest::PutManifest { env, keys, sig })
}

fn details_request(pack: &PackRow, labels: Vec<StickerLabel>) -> Result<StoreRequest> {
    let device = crate::devices::this_for(&pack.creator)?;
    let details = PackDetails { version: pack.version, labels };
    let bytes = seal(&pack.token, &aad_details(&pack.pack_id), &details.ser()?);
    let input = details_signing_input(&pack.pack_id, pack.store_id, pack.version, &bytes);
    Ok(StoreRequest::PutDetails {
        pack: pack.pack_id,
        store: pack.store_id,
        version: pack.version,
        creator: Bytes(pack.creator),
        device: device.auth,
        bytes,
        sig: Bytes(ed25519_dalek::Signer::sign(&device, &input).to_bytes()),
    })
}

fn blob_request(pack: &PackRow, key: [u8; 32], bytes: Vec<u8>) -> Result<StoreRequest> {
    let device = crate::devices::this_for(&pack.creator)?;
    let input = blob_put_signing_input(&pack.pack_id, pack.store_id, &key, &bytes);
    Ok(StoreRequest::PutBlob {
        pack: pack.pack_id,
        store: pack.store_id,
        key,
        creator: Bytes(pack.creator),
        device: device.auth,
        bytes,
        sig: Bytes(ed25519_dalek::Signer::sign(&device, &input).to_bytes()),
    })
}

fn keys_sig(env: &ManifestEnvelope, keys: &[Bytes<32>]) -> Result<Bytes<64>> {
    let device = crate::devices::this_for(&env.creator.0)?;
    anyhow::ensure!(device.auth == env.device, "this device did not sign the manifest");
    let input = manifest_keys_signing_input(env, keys);
    Ok(Bytes(ed25519_dalek::Signer::sign(&device, &input).to_bytes()))
}

async fn publish(
    pack: [u8; 16], token: [u8; 32], store: u16, name: String, version: u32,
    existing: Vec<StickerRow>, images: Vec<SourceImage>,
) -> Result<()> {
    let known: Vec<[u8; 32]> = existing.iter().map(|s| s.sticker_id).collect();
    type Encoded = (StickerRow, Vec<u8>);
    let encoded = core().spawn_blocking(move || -> Result<Vec<Encoded>> {
        let mut out = Vec::with_capacity(images.len());
        let mut position = known.len() as u32;
        for img in images {
            let (avif, width, height) =
                (img.image.bytes, img.image.width as u16, img.image.height as u16);
            let id = *blake3::hash(&avif).as_bytes();
            if known.contains(&id) || out.iter().any(|(r, _): &Encoded| r.sticker_id == id) {
                continue; // the same picture twice is one sticker
            }
            let blob = seal(&token, &aad_sticker(&id), &avif);
            out.push((StickerRow { pack_id: pack, sticker_id: id, position, width, height }, blob));
            position += 1;
        }
        Ok(out)
    })
    .await
    .context("encode task")??;
    if encoded.is_empty() {
        if existing.is_empty() {
            bail!("nothing to publish");
        }
        return Ok(());
    }
    if existing.len() + encoded.len() > PACK_MAX_STICKERS {
        return Err(Refused(format!("A pack can hold up to {PACK_MAX_STICKERS} stickers.")).into());
    }

    let all: Vec<StickerRow> =
        existing.into_iter().chain(encoded.iter().map(|(r, _)| r.clone())).collect();
    let row = PackRow {
        pack_id: pack,
        store_id: store,
        token,
        creator: Identity::local_ipk().context("no identity")?,
        version,
        name,
        added_at: db::get_pack(&pack).map(|p| p.added_at).unwrap_or_else(now_secs),
    };
    let blobs = encoded.into_iter().map(|(it, blob)| blob_request(&row, blob_key(&token, &it.sticker_id), blob));
    let mut requests = blobs.collect::<Result<Vec<_>>>()?;
    requests.push(manifest_request(&row, &all)?);
    let pending = db::PendingUpload { pack: row, stickers: all, requests };
    db::save_upload(&pending)?;
    let done = resume_upload(&pending).await;
    if done.is_err() {
        // Kept only for when the app dies: whoever is told it failed may retry with other pictures.
        db::drop_upload(&pack)?;
    }
    done
}

/// A gateway may serve no sticker store or another one; either way the request is safe to retry.
async fn upload(requests: &[StoreRequest]) -> Result<()> {
    let gateways = tokio::time::timeout(REQUEST_TIMEOUT, crate::net::push::fetch_gateways()).await??;
    let mut last_error = None;
    for gateway in gateways {
        let attempt = tokio::time::timeout(CONNECT_TIMEOUT,
            crate::net::dialer::connect(gateway.addr, &gateway.id.to_string()))
        .await;
        let conn = match attempt {
            Ok(Ok(conn)) => conn,
            Ok(Err(e)) => {
                last_error = Some(anyhow::Error::from(e));
                continue;
            },
            Err(e) => {
                last_error = Some(e.into());
                continue;
            },
        };
        if !crate::net::push::capabilities_from_conn(&conn)
            .is_some_and(|c| c.contains(NodeCapabilities::STICKER_STORE))
        {
            conn.close(0u32.into(), b"not-a-store");
            continue;
        }
        let result = async {
            for req in requests {
                let response = tokio::time::timeout(REQUEST_TIMEOUT, async {
                    let (mut tx, mut rx) = conn.open_bi().await?;
                    tx.write_all(&GatewayRequest::Store(req.clone()).pack()?).await?;
                    tx.finish()?;
                    Ok::<_, anyhow::Error>(StoreResponse::unpack(&mut rx).await?)
                })
                .await??;
                if let StoreResponse::Rejected(why) = response {
                    let text = match why {
                        StoreReject::QuotaExceeded => {
                            format!("You can publish up to {MAX_PACKS_PER_CREATOR} packs.")
                        },
                        StoreReject::PackFull => "The sticker store didn’t take this change. It may be too old to remove stickers.".into(),
                        StoreReject::Unavailable => {
                            "The sticker store is unavailable. Try again later.".into()
                        },
                        _ => "Couldn’t publish this pack. Try again.".into(),
                    };
                    return Err(anyhow::Error::new(Refused(text)).context(why));
                }
            }
            Ok(())
        }
        .await;
        conn.close(0u32.into(), b"done");
        match result {
            Ok(()) => return Ok(()),
            Err(e) if matches!(e.downcast_ref::<StoreReject>(), Some(StoreReject::WrongStore)) => {
            },
            Err(e)
                if matches!(
                    e.downcast_ref::<StoreReject>(),
                    None | Some(StoreReject::Unavailable)
                ) =>
            {
                last_error = Some(e)
            },
            Err(e) => return Err(e),
        }
    }
    Err(last_error.unwrap_or_else(|| Refused(NO_STORE.into()).into()))
}

const NO_STORE: &str = "Sticker packs can't be published on this network yet.";

async fn default_store() -> Result<u16> {
    let stores = fetch_directory().await?;
    stores.first().map(|s| s.id).ok_or_else(|| Refused(NO_STORE.into()).into())
}

async fn fetch_directory() -> Result<Vec<common::proto::client_res::StoreDescriptor>> {
    let seeds = &core().transport.get().context("resolver seeds not set")?.seeds;
    let conn = connect_to_any_seed(seeds).await?;
    let (mut send, mut recv) = conn.open_bi().await?;
    send.write_all(&ClientRequest::GetStores().pack()?).await?;
    send.finish()?;
    let resp = ClientResponse::unpack(&mut recv).await?;
    conn.close(0u32.into(), b"done");
    match resp {
        ClientResponse::GetStores { stores } => {
            db::cache_stores(&stores);
            Ok(stores)
        },
        other => Err(anyhow!("GetStores: unexpected variant {other:?}")),
    }
}

async fn store_base_url(store: u16, refresh: bool) -> Result<String> {
    if !refresh && let Some(url) = db::cached_store(store) {
        return Ok(url);
    }
    fetch_directory()
        .await?
        .into_iter()
        .find(|s| s.id == store)
        .map(|s| s.base_url.trim_end_matches('/').to_string())
        .with_context(|| format!("store {store} is not in the directory"))
}

/// A connection failure refreshes the directory once, in case the store moved.
async fn get_object(store: u16, path: &str, max: usize) -> Result<Vec<u8>> {
    let base = store_base_url(store, false).await?;
    match http_get(&format!("{base}/{path}"), max).await {
        Ok(bytes) => Ok(bytes),
        Err(Fetch::Answered(e)) => Err(e),
        Err(Fetch::Unreachable(e)) => {
            let fresh = match store_base_url(store, true).await {
                Ok(fresh) if fresh != base => fresh,
                _ => return Err(e),
            };
            http_get(&format!("{fresh}/{path}"), max).await.map_err(Fetch::into_inner)
        },
    }
}

enum Fetch {
    Answered(anyhow::Error),
    Unreachable(anyhow::Error),
}

impl Fetch {
    fn into_inner(self) -> anyhow::Error {
        match self {
            Self::Answered(e) | Self::Unreachable(e) => e,
        }
    }
}

async fn http_get(url: &str, max: usize) -> Result<Vec<u8>, Fetch> {
    let http = core().stickers.http.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .build()
            .expect("reqwest client")
    });
    // Debug, not Display: reqwest keeps the reason (refused, no route, DNS) in the source chain.
    let mut resp = http
        .get(url)
        .header(reqwest::header::CACHE_CONTROL, "no-cache")
        .send()
        .await
        .map_err(|e| Fetch::Unreachable(anyhow!("GET {url}: {e:?}")))?;
    if !resp.status().is_success() {
        return Err(Fetch::Answered(anyhow!("GET {url}: {}", resp.status())));
    }
    if resp.content_length().is_some_and(|n| n as usize > max) {
        return Err(Fetch::Answered(anyhow!("object over {max} bytes")));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| Fetch::Unreachable(e.into()))? {
        if chunk.len() > max.saturating_sub(bytes.len()) {
            return Err(Fetch::Answered(anyhow!("object over {max} bytes")));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

async fn write_atomic(path: &std::path::Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().context("cache path has no parent")?;
    tokio::fs::create_dir_all(parent).await?;
    let tmp = path.with_extension("part");
    tokio::fs::write(&tmp, bytes).await?;
    tokio::fs::rename(&tmp, path).await?;
    Ok(())
}

/// Cached images are replaceable; pack tokens and upload drafts live in the database.
pub fn cache_bytes() -> Result<u64> {
    Ok(cache_files(&cache_root())?.iter().map(|(_, m)| m.len()).sum())
}

pub async fn clear_cache() -> Result<()> {
    let stickers = &core().stickers;
    let _write = stickers.cache_writes.lock().await;
    stickers.cache_generation.fetch_add(1, Ordering::Relaxed);
    let root = cache_root();
    core().spawn_blocking(move || trim_cache(&root, 0)).await??;
    Ok(())
}

fn cache_files(root: &std::path::Path) -> Result<Vec<(PathBuf, std::fs::Metadata)>> {
    let mut files = Vec::new();
    for pack in std::fs::read_dir(root)? {
        let pack = pack?;
        if !pack.file_type()?.is_dir() {
            continue;
        }
        for entry in std::fs::read_dir(pack.path())? {
            let entry = entry?;
            let metadata = match std::fs::symlink_metadata(entry.path()) {
                Ok(metadata) => metadata,
                // Cache eviction can run while Storage calculates usage.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            if metadata.is_file() {
                files.push((entry.path(), metadata));
            }
        }
    }
    Ok(files)
}

fn trim_cache(root: &std::path::Path, limit: u64) -> Result<()> {
    let mut files = cache_files(root)?;
    let mut bytes: u64 = files.iter().map(|(_, m)| m.len()).sum();
    files.sort_by_key(|(_, m)| m.modified().ok());
    for (path, meta) in files {
        if bytes <= limit {
            break;
        }
        std::fs::remove_file(path)?;
        bytes = bytes.saturating_sub(meta.len());
    }
    Ok(())
}
