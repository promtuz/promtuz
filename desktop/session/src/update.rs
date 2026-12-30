//! Whether a newer version is out. It is only offered: the person downloads and installs it.

use std::path::PathBuf;
use std::time::Duration;

use gpui::App;
use gpui::AppContext;
use gpui::Entity;
use gpui::Global;

use crate::Session;

const DAY: Duration = Duration::from_secs(24 * 3600);
const RETRY: Duration = Duration::from_secs(900);
const START: Duration = Duration::from_secs(10);

pub const DOWNLOADS: &str = "https://github.com/promtuz/promtuz/releases/latest";

/// The newer version, once one is known.
#[derive(Default)]
pub struct Update(pub Option<String>);

struct Shared(Entity<Update>);

impl Global for Shared {}

impl Update {
    pub fn start(cx: &mut App) {
        let update = cx.new(|_| Self::default());
        cx.set_global(Shared(update.clone()));
        cx.spawn(async move |cx| {
            loop {
                if !cx.update(|cx| Session::running(cx)) {
                    cx.background_executor().timer(START).await;
                    continue;
                }
                let latest = pz::state::core().spawn(pz::api::update::latest_release()).await.ok().flatten().flatten();
                let rest = if latest.is_some() { DAY } else { RETRY };
                if let Some(latest) = latest.filter(|latest| is_newer(latest, env!("CARGO_PKG_VERSION"))) {
                    update.update(cx, |update, cx| {
                        update.0 = Some(latest);
                        cx.notify();
                    });
                }
                cx.background_executor().timer(rest).await;
            }
        })
        .detach();
    }

    pub fn get(cx: &App) -> &Entity<Self> {
        &cx.global::<Shared>().0
    }
}

fn is_newer(offered: &str, installed: &str) -> bool {
    let parts = |version: &str| -> Option<Vec<u32>> { version.split('.').map(|part| part.parse().ok()).collect() };
    parts(offered).zip(parts(installed)).is_some_and(|(offered, installed)| offered > installed)
}

/// The licenses of everything inside, which the packages carry and a plain build doesn't.
pub fn licenses() -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?;
    let folder = program.parent()?;
    ["../Resources/licenses.txt", "../share/doc/promtuz/licenses.txt", "licenses.txt"]
        .into_iter()
        .map(|file| folder.join(file))
        .find(|file| file.exists())
}

#[cfg(test)]
mod tests {
    use super::is_newer;

    #[test]
    fn only_a_higher_plain_version_is_newer() {
        assert!(is_newer("0.10.0", "0.9.9") && is_newer("1.0.0", "0.7.2") && is_newer("0.7.3", "0.7.2"));
        assert!(!is_newer("0.7.2", "0.7.2") && !is_newer("0.7.1", "0.7.2") && !is_newer("0.8.0-beta", "0.7.2"));
        assert!(!is_newer("", "0.7.2") && !is_newer("latest", "0.7.2"));
    }
}
