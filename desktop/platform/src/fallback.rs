use anyhow::Result;
use gpui::App;
use gpui::Task;

// ponytail: the key store alone guards the key here. Windows gets its TPM through CNG and Linux its
// TPM2 before either is released.
pub fn hardware_seal(_: &[u8]) -> Result<Option<Vec<u8>>> {
    Ok(None)
}

pub fn hardware_open(_: &[u8]) -> Result<Option<Vec<u8>>> {
    Ok(None)
}

/// What this computer is called.
pub fn device_name() -> Option<String> {
    std::env::var("COMPUTERNAME").ok().or_else(|| std::fs::read_to_string("/etc/hostname").ok())
}

/// The system this runs on.
pub fn system() -> String {
    if cfg!(windows) { "Windows" } else { "Linux" }.into()
}

// ponytail: Windows and GNOME both have this setting; read it when their builds are first run.
pub fn reduce_motion() -> bool {
    false
}

// ponytail: replaces a key saved since the caller looked. Two first runs on different data folders
// at once would need that; their own adapters should refuse, as macOS does.
pub fn save_key(name: &str, key: &[u8], cx: &App) -> Task<Result<bool>> {
    let saved = cx.write_credentials(name, "master key", key);
    cx.background_executor().spawn(async move { saved.await.map(|()| true) })
}
