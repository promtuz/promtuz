#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod faces;
mod root;

fn main() -> anyhow::Result<()> {
    match session::claim()? {
        Some(dir) => app::run(dir),
        None => eprintln!("Promtuz is already running"),
    }
    Ok(())
}
