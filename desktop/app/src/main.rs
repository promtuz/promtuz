#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod faces;
mod root;

fn main() -> anyhow::Result<()> {
    // ponytail: GNOME draws no frame around Wayland windows. What we open from here gets XWayland too.
    // Draw our own if either is a bother.
    #[cfg(target_os = "linux")]
    if std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|it| it.contains("GNOME")) && std::env::var_os("DISPLAY").is_some() {
        // SAFETY: nothing else runs yet.
        unsafe { std::env::remove_var("WAYLAND_DISPLAY") };
    }
    match session::claim()? {
        Some(dir) => {
            session::update::install();
            app::run(dir)
        },
        None => eprintln!("Promtuz is already running"),
    }
    Ok(())
}
