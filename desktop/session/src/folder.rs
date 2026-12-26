//! The one folder all of the app's data lives in.

use std::fs;
use std::fs::File;
use std::fs::TryLockError;
use std::path::PathBuf;

use anyhow::Context as _;
use anyhow::Result;

use crate::ID;

/// Call it first in `main`, before any thread starts. `None` when another copy holds the folder.
pub fn claim() -> Result<Option<PathBuf>> {
    let dir = data_dir()?;
    fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;

    // Two copies would write to the same databases.
    let lock = File::create(dir.join("lock"))?;
    match lock.try_lock() {
        Err(TryLockError::WouldBlock) => {
            return Ok(None);
        },
        result => result?,
    }

    // SAFETY: no other thread has started yet.
    unsafe { std::env::set_var("PROMTUZ_DATA_DIR", &dir) };
    // Held until the process ends.
    std::mem::forget(lock);
    crate::logs::init();
    Ok(Some(dir))
}

/// Development builds keep their own account.
pub(crate) fn data_dir() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("PROMTUZ_DATA_DIR") {
        return Ok(dir.into());
    }
    let name = if cfg!(debug_assertions) { "com.promtuz.Desktop.dev" } else { ID };
    Ok(dirs::data_local_dir().context("no home folder")?.join(name))
}
