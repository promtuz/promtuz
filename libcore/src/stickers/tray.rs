//! Stickers that were brought in and are in no pack yet. Only on this device, a file each.

use std::path::PathBuf;

use anyhow::Result;
use common::proto::pack::Packer;
use common::proto::pack::Unpacker;
use serde::Deserialize;
use serde::Serialize;

use crate::state::core;

/// Stands for the tray where a pack's id is asked for.
pub const TRAY: [u8; 16] = [0; 16];

#[derive(Serialize, Deserialize)]
pub struct Kept {
    pub width:  u16,
    pub height: u16,
    pub name:   String,
    pub emoji:  String,
    pub added:  u64,
    pub avif:   Vec<u8>,
}

fn path(id: &[u8; 32]) -> PathBuf {
    PathBuf::from(core().db.files_dir("sticker-tray")).join(hex::encode(id))
}

/// The same picture twice is there once.
pub fn add(kept: &Kept) -> Result<[u8; 32]> {
    let id = *blake3::hash(&kept.avif).as_bytes();
    let path = path(&id);
    std::fs::create_dir_all(path.parent().expect("in a folder"))?;
    let part = path.with_extension("part");
    std::fs::write(&part, kept.ser()?)?;
    std::fs::rename(part, path)?;
    Ok(id)
}

pub fn get(id: &[u8; 32]) -> Result<Kept> {
    Ok(Kept::deser(&std::fs::read(path(id))?)?)
}

/// In the order they came.
// ponytail: reads the pictures as well, an index once a tray holds thousands
pub fn all() -> Vec<([u8; 32], Kept)> {
    let Ok(files) = std::fs::read_dir(path(&[0; 32]).parent().expect("in a folder")) else { return vec![] };
    let ids = files.flatten().filter_map(|it| <[u8; 32]>::try_from(hex::decode(it.file_name().to_str()?).ok()?).ok());
    let mut all: Vec<_> = ids.filter_map(|id| Some((id, get(&id).ok()?))).collect();
    all.sort_by_key(|(id, it)| (it.added, *id));
    all
}

pub fn remove(id: &[u8; 32]) -> Result<()> {
    match std::fs::remove_file(path(id)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}
