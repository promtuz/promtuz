//! Platform API for sticker packs, messages and cached images.

use std::sync::Arc;

use common::proto::pack::Packer;
use common::proto::sticker::StickerRef;
use common::types::bytes::fixed;
use common::utils::now_secs;

use crate::api::messaging::on_runtime;
use crate::account::identity::Identity;
use crate::stickers::store as db;
use crate::stickers::store::StickerRow;
use crate::stickers::tray;
use crate::platform::CoreError;
use crate::state::core;
use crate::stickers::SourceImage;

/// A sticker reference and its display dimensions. The token grants access
/// to the pack; share it only as part of an intentional sticker send.
#[derive(uniffi::Record, Clone, PartialEq, Debug)]
pub struct StickerRecord {
    pub pack: Vec<u8>,
    pub id: Vec<u8>,
    pub token: Vec<u8>,
    pub store: u16,
    pub width: u32,
    pub height: u32,
}

#[derive(uniffi::Record, Clone)]
pub struct StickerPackRecord {
    pub pack: Vec<u8>,
    pub name: String,
    /// Only the creator can append stickers.
    pub mine: bool,
    pub stickers: Vec<StickerRecord>,
}

#[derive(uniffi::Record)]
pub struct StickerPackPreview {
    pub pack: Vec<u8>,
    pub name: String,
    pub installed: bool,
    pub mine: bool,
    pub stickers: Vec<StickerRecord>,
}

pub(crate) fn record(row: &StickerRow, token: &[u8; 32], store: u16) -> StickerRecord {
    StickerRecord {
        pack: row.pack_id.to_vec(),
        id: row.sticker_id.to_vec(),
        token: token.to_vec(),
        store,
        width: row.width as u32,
        height: row.height as u32,
    }
}

pub(crate) fn to_ref(s: &StickerRecord) -> Result<StickerRef, CoreError> {
    let bad =
        |what: &str| CoreError::Internal { msg: format!("sticker {what} has the wrong length") };
    Ok(StickerRef {
        pack: s.pack.as_slice().try_into().map_err(|_| bad("pack"))?,
        id: s.id.as_slice().try_into().map_err(|_| bad("id"))?,
        token: s.token.as_slice().try_into().map_err(|_| bad("token"))?,
        store: s.store,
    })
}

fn my_ipk() -> Option<[u8; 32]> {
    Identity::local_ipk()
}

fn pack_record(
    pack: &db::PackRow, stickers: &[StickerRow], me: Option<[u8; 32]>,
) -> StickerPackRecord {
    StickerPackRecord {
        pack: pack.pack_id.to_vec(),
        name: pack.name.clone(),
        mine: me == Some(pack.creator),
        stickers: stickers.iter().map(|s| record(s, &pack.token, pack.store_id)).collect(),
    }
}

/// Installed packs and their stickers, in picker order.
#[uniffi::export]
pub fn sticker_packs() -> Vec<StickerPackRecord> {
    let me = my_ipk();
    db::list_packs()
        .into_iter()
        .map(|p| pack_record(&p, &db::stickers_of(&p.pack_id).unwrap_or_default(), me))
        .collect()
}

/// Most recently sent first, from kept packs.
#[uniffi::export]
pub fn recent_stickers(limit: u32) -> Vec<StickerRecord> {
    db::recents(limit)
        .into_iter()
        .filter_map(|s| db::get_pack(&s.pack_id).map(|p| record(&s, &p.token, p.store_id)))
        .collect()
}

#[uniffi::export]
pub fn forget_recent_stickers() -> Result<(), CoreError> {
    Ok(db::forget_recents()?)
}

/// The sticker's AVIF bytes, fetched on first use and cached after.
#[uniffi::export]
pub async fn sticker_image(sticker: StickerRecord) -> Result<Vec<u8>, CoreError> {
    let r = to_ref(&sticker)?;
    on_runtime(async move {
        crate::stickers::fetch(&r).await.inspect_err(|e| {
            log::warn!("STICKERS: fetch {} failed: {e:#}", hex::encode(&r.id[..4]));
        })
    })
    .await
}

/// The pack a received sticker belongs to, verified and read, nothing kept.
#[uniffi::export]
pub async fn sticker_pack_preview(sticker: StickerRecord) -> Result<StickerPackPreview, CoreError> {
    let r = to_ref(&sticker)?;
    let view = on_runtime(async move {
        crate::stickers::preview(&r).await.inspect_err(|e| {
            log::warn!("STICKERS: pack {} can't be shown: {e:#}", hex::encode(&r.pack[..4]));
        })
    })
    .await?;
    let rec = pack_record(&view.pack, &view.stickers, my_ipk());
    Ok(StickerPackPreview {
        pack: rec.pack,
        name: rec.name,
        installed: db::get_pack(&view.pack.pack_id).is_some(),
        mine: rec.mine,
        stickers: rec.stickers,
    })
}

#[uniffi::export]
pub async fn install_sticker_pack(sticker: StickerRecord) -> Result<(), CoreError> {
    let r = to_ref(&sticker)?;
    on_runtime(async move { crate::stickers::install(&r).await }).await
}

#[uniffi::export]
pub fn remove_sticker_pack(pack: Vec<u8>) -> Result<(), CoreError> {
    let pack = fixed::<16>(&pack, "dispatch_id")?;
    crate::stickers::remove(&pack).map_err(Into::into)
}

/// A sticker with what it is called, by which it is suggested.
#[derive(uniffi::Record, Clone, PartialEq, Debug)]
pub struct NamedSticker {
    pub sticker: StickerRecord,
    pub name: String,
    /// One after another, without spaces.
    pub emoji: String,
}

/// The stickers of a kept pack, in order.
#[uniffi::export]
pub fn named_stickers(pack: Vec<u8>) -> Result<Vec<NamedSticker>, CoreError> {
    let id = fixed::<16>(&pack, "pack id")?;
    let Some(pack) = db::get_pack(&id) else { return Ok(vec![]) };
    let labels = db::labels_of(&id);
    let named = |row: &StickerRow| {
        let label = labels.iter().find(|it| it.id == row.sticker_id).map(|it| (it.name.clone(), it.emoji.clone()));
        let (name, emoji) = label.unwrap_or_default();
        NamedSticker { sticker: record(row, &pack.token, pack.store_id), name, emoji }
    };
    Ok(db::stickers_of(&id).map_err(anyhow::Error::from)?.iter().map(named).collect())
}

/// Makes a pack of ours hold exactly these, in this order, and publishes it. They may come from
/// other packs and from the tray. A pack id that isn't known here makes a new pack. `seen` is what
/// the pack had when it was shown, so that what was added since then stays.
#[uniffi::export]
pub async fn edit_sticker_pack(
    pack: Vec<u8>, name: String, stickers: Vec<NamedSticker>, seen: Vec<Vec<u8>>,
) -> Result<(), CoreError> {
    let pack = fixed::<16>(&pack, "pack id")?;
    let wanted = stickers.into_iter().map(|it| {
        Ok(crate::stickers::Wanted {
            from: to_ref(&it.sticker)?,
            width: it.sticker.width as u16,
            height: it.sticker.height as u16,
            name: it.name,
            emoji: it.emoji,
        })
    });
    let wanted = wanted.collect::<Result<Vec<_>, CoreError>>()?;
    let seen = seen.iter().map(|it| fixed::<32>(it, "sticker id")).collect::<Result<Vec<_>, _>>()?;
    on_runtime(async move { crate::stickers::edit(pack, name, wanted, &seen).await.inspect_err(log_publish) })
        .await
}

/// What was brought in and is in no pack yet, on this device only.
#[uniffi::export]
pub fn sticker_tray() -> Vec<NamedSticker> {
    tray::all().into_iter().map(|(id, it)| in_tray(id, it)).collect()
}

fn in_tray(id: [u8; 32], it: tray::Kept) -> NamedSticker {
    let sticker = StickerRecord {
        pack: tray::TRAY.to_vec(),
        id: id.to_vec(),
        token: vec![0; 32],
        store: 0,
        width: it.width as u32,
        height: it.height as u32,
    };
    NamedSticker { sticker, name: it.name, emoji: it.emoji }
}

#[uniffi::export]
pub fn add_to_sticker_tray(
    image: Arc<super::media::StickerArtifact>, name: String, emoji: String,
) -> Result<NamedSticker, CoreError> {
    let image = image.take()?;
    let (width, height) = (image.width as u16, image.height as u16);
    let kept = tray::Kept { width, height, name, emoji, added: common::utils::now_ms(), avif: image.bytes };
    Ok(in_tray(tray::add(&kept)?, kept))
}

/// The pictures behind a link to a Signal pack or a Discord sticker, each with its emoji, and
/// what the pack is called.
pub async fn linked_stickers(link: String) -> Result<(String, Vec<(Vec<u8>, String)>), CoreError> {
    on_runtime(async move { crate::stickers::links::open(&link).await }).await
}

#[uniffi::export]
pub fn remove_from_sticker_tray(ids: Vec<Vec<u8>>) -> Result<(), CoreError> {
    for id in ids {
        tray::remove(&fixed::<32>(&id, "sticker id")?)?;
    }
    Ok(())
}

fn log_publish(e: &anyhow::Error) {
    log::warn!("STICKERS: publish failed: {e:#}");
}

/// Returns the pack id once the store has every object; the pack is also kept locally.
#[uniffi::export]
pub async fn create_sticker_pack(
    name: String, images: Vec<Arc<super::media::StickerArtifact>>,
) -> Result<Vec<u8>, CoreError> {
    let images = images
        .into_iter()
        .map(|artifact| artifact.take().map(|image| SourceImage { image }))
        .collect::<Result<_, _>>()?;
    let id =
        on_runtime(
            async move { crate::stickers::create(name, images).await.inspect_err(log_publish) },
        )
        .await?;
    Ok(id.to_vec())
}

#[uniffi::export]
pub async fn add_to_sticker_pack(
    pack: Vec<u8>, images: Vec<Arc<super::media::StickerArtifact>>,
) -> Result<(), CoreError> {
    let pack = fixed::<16>(&pack, "dispatch_id")?;
    let images = images
        .into_iter()
        .map(|artifact| artifact.take().map(|image| SourceImage { image }))
        .collect::<Result<_, _>>()?;
    on_runtime(async move { crate::stickers::append(pack, images).await.inspect_err(log_publish) })
        .await
}

/// Save the outgoing message and schedule delivery. Status updates arrive through core events.
#[uniffi::export]
pub fn send_sticker(
    conversation_id: Vec<u8>, sticker: StickerRecord, reply_to: Option<Vec<u8>>,
) -> Result<(), CoreError> {
    let to = fixed::<16>(&conversation_id, "conversation id")?;
    let reply_to = reply_to.as_deref().map(|b| fixed::<16>(b, "dispatch_id")).transpose()?;
    let r = to_ref(&sticker)?;
    let row = crate::chats::media::MediaRow {
        kind: crate::chats::media::KIND_STICKER,
        group_id: None,
        mime: "image/avif".into(),
        name: String::new(),
        size: 0,
        width: sticker.width.min(u16::MAX as u32),
        height: sticker.height.min(u16::MAX as u32),
        duration_ms: 0,
        blob: None,
        thumb: None,
        file_id: None,
        sticker: Some(r.ser().map_err(|e| anyhow::anyhow!("encode sticker ref: {e}"))?),
        hd: None,
    };
    let msg = crate::chats::media::save_outgoing_with_media(&to, "", reply_to, &row)?;
    let _ = db::touch_recent(&r.pack, &r.id, now_secs());
    core().spawn(async move {
        let sent = async {
            let payload = crate::messaging::body::rebuild_pending_payload(&to, &msg)?;
            crate::messaging::send_prepared(to, &msg, payload).await
        };
        if let Err(e) = sent.await {
            log::warn!("STICKERS: send deferred to retry: {e}");
        }
    });
    Ok(())
}

/// Look for appends to kept packs, in the background. Cheap to call on every
/// picker open; core rate-limits per pack.
#[uniffi::export]
pub fn refresh_sticker_packs() {
    core().spawn(crate::stickers::refresh_kept());
}

#[uniffi::export]
pub fn sticker_cache_bytes() -> Result<u64, CoreError> {
    crate::stickers::cache_bytes().map_err(Into::into)
}

#[uniffi::export]
pub async fn clear_sticker_cache() -> Result<(), CoreError> {
    on_runtime(crate::stickers::clear_cache()).await
}
