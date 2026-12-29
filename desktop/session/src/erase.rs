//! Starting over. Core never lets go of its databases, so everything goes when the app starts again.

use std::fs;
use std::fs::File;
use std::path::Path;
use std::path::PathBuf;

use anyhow::Context as _;
use anyhow::Result;
use anyhow::ensure;
use gpui::AsyncApp;
use pz::api::recovery;

use crate::ID;
use crate::backup;
use crate::folder::data_dir;
use crate::folder::is_usual;
use crate::logs;
use crate::restore;

/// Everything is to go.
const MARK: &str = "erase";
/// Everything went but the key.
const GONE: &str = "erased";
const KEPT: &str = "kept.pzbk";

/// Blocks. Everything of the account is gone after a restart. With `keep`, a backup of its chats
/// stays for whoever has the recovery phrase.
pub fn start_over(keep: bool) -> Result<()> {
    let dir = data_dir()?;
    let file = dir.join(KEPT);
    let kept = if file.exists() { Some(fs::read(&file)?) } else { None };
    match (kept, keep) {
        (Some(kept), true) if is_ours(&kept) => drop(recovery::backup_import_merge(kept)?),
        // Someone else's only copy.
        (Some(_), true) => set_aside(&file)?,
        (Some(kept), false) if is_ours(&kept) => fs::remove_file(&file)?,
        _ => {},
    }
    if keep {
        // One that can't be read stays, and doesn't hold the rest up.
        if restore::take_in().is_err() {
            logs::note("a backup couldn't be added");
            set_aside(&restore::file()?)?;
        }
        backup::write(&file)?;
    }
    mark()
}

fn set_aside(backup: &Path) -> Result<()> {
    Ok(fs::rename(backup, backup.with_file_name(format!("{KEPT}.{}", rand::random::<u32>())))?)
}

/// Works without core.
pub fn mark() -> Result<()> {
    Ok(File::create(data_dir()?.join(MARK))?.sync_all()?)
}

pub fn is_due() -> bool {
    data_dir().is_ok_and(|dir| dir.join(MARK).exists())
}

fn is_ours(backup: &[u8]) -> bool {
    recovery::export_recovery_phrase().is_ok_and(|words| pz::account::recovery::look(&words, backup).is_ok())
}

/// The backup that starting over left.
pub fn kept() -> Option<PathBuf> {
    data_dir().ok().map(|dir| dir.join(KEPT)).filter(|file| file.exists())
}

/// Only once it is what came back.
pub(crate) fn forget_kept(restored: &[u8]) {
    if let Some(file) = kept().filter(|file| fs::read(file).is_ok_and(|kept| kept == restored)) {
        fs::remove_file(file).ok();
    }
}

/// Before anything opens the folder.
pub(crate) fn finish(dir: &Path) -> Result<()> {
    if !dir.join(MARK).try_exists()? {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == MARK || name == "lock" || name.to_string_lossy().starts_with(KEPT) {
            continue;
        }
        // A link's target isn't ours.
        match entry.file_type()?.is_dir() {
            true => fs::remove_dir_all(entry.path())?,
            false => fs::remove_file(entry.path())?,
        }
    }
    Ok(fs::rename(dir.join(MARK), dir.join(GONE))?)
}

/// The key goes last, and only the one that belongs to this folder.
pub(crate) async fn forget_key(dir: &Path, cx: &AsyncApp) -> Result<()> {
    ensure!(!dir.join(MARK).try_exists()?, "The old chats couldn't be deleted");
    if !dir.join(GONE).try_exists()? {
        return Ok(());
    }
    if is_usual(dir) {
        // Deleting a key that's already gone can fail on macOS and Windows.
        // Leave the marker for the next launch until absence is confirmed.
        let _ = cx.update(|cx| cx.delete_credentials(ID)).await;
        let remaining = cx.update(|cx| cx.read_credentials(ID)).await
            .context("Unlock the system's key store and try again")?;
        ensure!(remaining.is_none(), "The old key couldn't be deleted. Unlock the system's key store and try again.");
    }
    Ok(fs::remove_file(dir.join(GONE))?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_marked_folder_is_emptied() {
        let dir = std::env::temp_dir().join(format!("promtuz-erase-{}", rand::random::<u64>()));
        fs::create_dir_all(dir.join("files")).unwrap();
        for name in ["identity.db", "files/photo", "lock", KEPT] {
            fs::write(dir.join(name), "x").unwrap();
        }
        finish(&dir).unwrap();
        assert!(dir.join("identity.db").exists());

        File::create(dir.join(MARK)).unwrap();
        finish(&dir).unwrap();
        assert!(!dir.join("identity.db").exists() && !dir.join("files").exists());
        assert!(dir.join(KEPT).exists() && dir.join(GONE).exists(), "the key is still to go");
        fs::remove_dir_all(&dir).unwrap();
    }
}
