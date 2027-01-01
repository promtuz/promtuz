//! `stickers`: installed packs, keyed by pack id. The value is enough to fetch the manifest; the
//! images come from the store as usual.

use common::proto::sticker::StickerRef;
use common::proto::sync::{Collection, Entry};
use log::warn;

use crate::stickers::store as db;
use crate::stickers::store::PackRow;
use crate::state::core;

fn value(p: &PackRow) -> Vec<u8> {
    [p.store_id.to_be_bytes().as_slice(), &p.token, &p.added_at.to_be_bytes()].concat()
}

pub(crate) fn installed(p: &PackRow) {
    if let Err(e) = super::write(Collection::Stickers, p.pack_id.to_vec(), Some(value(p))) {
        warn!("SYNC: sticker pack not recorded: {e}");
    }
}

pub(crate) fn removed(pack: &[u8; 16]) {
    if let Err(e) = super::write(Collection::Stickers, pack.to_vec(), None) {
        warn!("SYNC: sticker pack removal not recorded: {e}");
    }
}

pub(super) fn held() -> Vec<(Collection, Vec<u8>, Vec<u8>)> {
    db::list_packs().iter().map(|p| (Collection::Stickers, p.pack_id.to_vec(), value(p))).collect()
}

/// Packs fetched or being fetched since start, so the hourly pass doesn't retry a dead one.
// ponytail: a pack the store refused stays missing here until the app restarts.
static TRIED: std::sync::Mutex<Vec<[u8; 16]>> = std::sync::Mutex::new(Vec::new());

/// After the commit, and on every announce: fetch a pack installed elsewhere, drop one removed.
pub(super) fn ensure(e: &Entry) {
    let Ok(pack) = <[u8; 16]>::try_from(e.key.as_slice()) else { return };
    let held = db::get_pack(&pack).is_some();
    let forget = || TRIED.lock().unwrap_or_else(|p| p.into_inner()).retain(|p| *p != pack);
    if e.deleted {
        forget();
        if held {
            let _ = crate::stickers::remove_here(&pack);
        }
        return;
    }
    if held || e.value.len() != 42 {
        return;
    }
    let store = u16::from_be_bytes([e.value[0], e.value[1]]);
    let token: [u8; 32] = e.value[2..34].try_into().expect("32 bytes");
    {
        let mut tried = TRIED.lock().unwrap_or_else(|p| p.into_inner());
        if tried.contains(&pack) {
            return;
        }
        tried.push(pack);
    }
    let r = StickerRef { pack, id: [0; 32], token, store };
    core().spawn(async move {
        let fetched = crate::stickers::preview(&r).await;
        // Removed somewhere while the fetch ran.
        let live = super::load(&core().db.messages().lock(), Collection::Stickers, &pack)
            .is_ok_and(|x| x.is_some_and(|x| !x.deleted));
        match fetched {
            Ok(_) if !live => {},
            Ok(view) => match db::upsert_pack(&view.pack, &view.stickers) {
                Ok(_) => {
                    TRIED.lock().unwrap_or_else(|p| p.into_inner()).retain(|p| *p != pack);
                    crate::stickers::keep_labels(&view.pack).await;
                },
                Err(err) => warn!("SYNC: sticker pack not saved: {err}"),
            },
            Err(err) => warn!("SYNC: sticker pack not fetched: {err}"),
        }
    });
}
