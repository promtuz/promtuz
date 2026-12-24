#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod assets;
mod bridge;
mod platform;
mod root;
mod secrets;

use std::fs;
use std::fs::File;
use std::fs::TryLockError;
use std::path::PathBuf;

use anyhow::Context as _;
use anyhow::Result;

fn main() -> Result<()> {
    let dir = data_dir()?;
    fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;

    // Two copies would write to the same databases. The lock lasts until this process ends.
    let lock = File::create(dir.join("lock"))?;
    match lock.try_lock() {
        Err(TryLockError::WouldBlock) => {
            eprintln!("Promtuz is already running");
            return Ok(());
        },
        result => result?,
    }

    // SAFETY: no other thread has started yet.
    unsafe { std::env::set_var("PROMTUZ_DATA_DIR", &dir) };
    app::run(dir);
    Ok(())
}

/// Development builds keep their own account.
fn data_dir() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("PROMTUZ_DATA_DIR") {
        return Ok(dir.into());
    }
    let name = if cfg!(debug_assertions) { "com.promtuz.Desktop.dev" } else { app::ID };
    Ok(dirs::data_local_dir().context("no home folder")?.join(name))
}
