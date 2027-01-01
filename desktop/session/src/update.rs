//! Newer versions. The app fetches one by itself and becomes it at its next start. Where it can't replace itself, it
//! says that one is out.

use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use anyhow::Context as _;
use anyhow::Result;
use anyhow::ensure;
use gpui::App;
use gpui::AppContext;
use gpui::Entity;
use gpui::Global;
use pz::api::update;

use crate::Session;
use crate::folder::data_dir;
use crate::logs::note;

const EVERY: Duration = Duration::from_secs(1800);
const START: Duration = Duration::from_secs(10);
const VERSION: &str = env!("CARGO_PKG_VERSION");

const DOWNLOADS: &str = "https://github.com/promtuz/promtuz/releases/latest";

/// What each version changed, the newest first. An app carries its own.
const CHANGES: &str = include_str!("../../whats-new.md");

/// The newer version, once one is known.
#[derive(Default)]
pub struct Update {
    pub version: Option<String>,
    /// Where to get it. `None` when it is here, and the next start brings it.
    pub page:    Option<String>,
    /// Whether to get versions before everyone does.
    pub early:   bool,
    pub looks:   bool,
    /// Whether someone asked it to look.
    pub asked:   bool,
    /// Whether the last look got no answer, or not all of the new version.
    pub failed:  bool,
}

struct Shared(Entity<Update>);

impl Global for Shared {}

impl Update {
    pub fn start(cx: &mut App) {
        let update = cx.new(|_| Self { early: folder().is_ok_and(|it| it.join("early").exists()), ..Self::default() });
        cx.set_global(Shared(update.clone()));
        cx.spawn(async move |cx| {
            loop {
                if !cx.update(|cx| Session::running(cx)) {
                    cx.background_executor().timer(START).await;
                    continue;
                }
                Self::look(&update, cx).await;
                cx.background_executor().timer(EVERY).await;
            }
        })
        .detach();
        // One that got this far is no reason to go back to the version before it.
        cx.on_app_quit(|cx| {
            if Session::running(cx) {
                settle();
            }
            async {}
        })
        .detach();
    }

    async fn look(update: &Entity<Self>, cx: &mut gpui::AsyncApp) {
        // It looks at one time only, and once more where the choice was switched while it did.
        if update.update(cx, |it, _| std::mem::replace(&mut it.looks, true)) {
            return;
        }
        while !Self::look_once(update, cx).await {
            cx.background_spawn(async { drop_waiting() }).await;
        }
        update.update(cx, |it, cx| {
            it.looks = false;
            cx.notify();
        });
    }

    async fn look_once(update: &Entity<Self>, cx: &mut gpui::AsyncApp) -> bool {
        cx.background_spawn(async { tidy() }).await;
        let (early, had) = update.update(cx, |it, _| (it.early, it.version.clone()));
        let found = pz::state::core().spawn(async move {
            let offer = update::offer(&format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH), early).await;
            // ponytail: only the Mac app replaces itself. The rest hear of a version from GitHub until they are on our server.
            let version = match &offer {
                Some(offer) => offer.version.clone(),
                None if cfg!(target_os = "macos") => return None,
                None => update::latest_release().await?,
            };
            if !is_newer(&version, VERSION) || had.as_ref() == Some(&version) || was_refused(&version) {
                return Some(None);
            }
            let Some(offer) = offer else { return Some(Some((version, Some(DOWNLOADS.into())))) };
            if !can_replace() {
                return Some(Some((version, offer.url())));
            }
            let archive = update::fetch(&offer).await?;
            let kept = pz::state::core().spawn_blocking(move || keep(&offer.version, &archive)).await.ok()?;
            kept.inspect_err(|error| note(format!("an update couldn't be unpacked: {error:#}"))).ok()?;
            Some(Some((version, None)))
        });
        let found = found.await.ok().flatten().flatten();
        update.update(cx, |update, cx| {
            update.failed = found.is_none();
            if let Some((version, page)) = found.flatten().filter(|_| update.early == early) {
                (update.version, update.page) = (Some(version), page);
                cx.notify();
            }
            update.early == early
        })
    }

    pub fn get(cx: &App) -> &Entity<Self> {
        &cx.global::<Shared>().0
    }

    pub fn open_page(cx: &App) {
        if let Some(page) = &Self::get(cx).read(cx).page {
            cx.open_url(page);
        }
    }

    pub fn check(cx: &mut App) {
        if !Session::running(cx) {
            return;
        }
        let update = Self::get(cx).clone();
        update.update(cx, |it, cx| {
            it.asked = true;
            cx.notify();
        });
        cx.spawn(async move |cx| Self::look(&update, cx).await).detach();
    }

    pub fn set_early(early: bool, cx: &mut App) {
        let update = Self::get(cx).clone();
        update.update(cx, |update, cx| {
            (update.early, update.version) = (early, None);
            cx.notify();
        });
        cx.spawn(async move |cx| {
            let mark = folder().map(|it| it.join("early"));
            if let Err(error) = mark.and_then(|mark| Ok(if early { fs::write(mark, "") } else { fs::remove_file(mark) }?)) {
                note(format!("early versions couldn't be switched: {error:#}"));
            }
            cx.background_spawn(async { drop_waiting() }).await;
            if cx.update(|cx| Session::running(cx)) {
                Self::look(&update, cx).await;
            }
        })
        .detach();
    }
}

/// Of the version that waits, all it has over this one. Without one, of this.
pub fn changes(update: &Update) -> Vec<(String, Vec<String>)> {
    let theirs = update.version.as_ref().filter(|_| update.page.is_none()).and_then(|version| {
        let app = fs::read_dir(folder().ok()?.join(version)).ok()?.flatten().next()?.path();
        fs::read_to_string(app.join("Contents/Resources/whats-new.md")).ok()
    });
    match theirs {
        Some(text) => listed(&text).into_iter().filter(|(version, _)| is_newer(version, VERSION)).collect(),
        None => listed(CHANGES).into_iter().take(1).collect(),
    }
}

fn listed(text: &str) -> Vec<(String, Vec<String>)> {
    let text = format!("\n{text}");
    let parts = text.split("\n# ").skip(1).filter_map(|part| part.split_once('\n'));
    parts.map(|(version, lines)| (version.trim().into(), lines.lines().filter_map(|it| Some(it.strip_prefix("- ")?.into())).collect())).collect()
}

fn is_newer(offered: &str, installed: &str) -> bool {
    let parts = |version: &str| -> Option<Vec<u32>> { version.split('.').map(|part| part.parse().ok()).collect() };
    parts(offered).zip(parts(installed)).is_some_and(|(offered, installed)| offered > installed)
}

/// Holds an unpacked app in a folder named after its version, `old` while a new one starts, `refused` with the
/// version that didn't, and `early`.
fn folder() -> Result<PathBuf> {
    let folder = data_dir()?.join("update");
    fs::create_dir_all(&folder)?;
    Ok(folder)
}

/// The app that runs, on a system where it can take the place of itself.
fn root() -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?;
    let root = program.ancestors().nth(3)?;
    (cfg!(target_os = "macos") && root.extension()? == "app").then(|| root.into())
}

/// Not from a disk image or another disk, nor for someone who may not change what is installed.
#[cfg(unix)]
fn can_replace() -> bool {
    use std::os::unix::fs::MetadataExt;
    let disk = |path: &Path| fs::metadata(path).map(|it| it.dev()).ok();
    let (Some(root), Ok(folder)) = (root(), folder()) else { return false };
    let probe = root.with_file_name(".promtuz-update");
    disk(&root).is_some_and(|it| Some(it) == disk(&folder)) && fs::create_dir(&probe).and_then(|()| fs::remove_dir(&probe)).is_ok()
}

#[cfg(not(unix))]
fn can_replace() -> bool {
    false
}

/// Nor is one before it any better.
fn was_refused(version: &str) -> bool {
    folder().and_then(|it| Ok(fs::read_to_string(it.join("refused"))?)).is_ok_and(|it| !is_newer(version, it.trim()))
}

/// Every version that waits, which is one unless another came after it.
fn waiting() -> Result<Vec<(String, PathBuf)>> {
    let all = fs::read_dir(folder()?)?.flatten().map(|it| (it.file_name().to_string_lossy().into_owned(), it.path()));
    Ok(all.filter(|(name, _)| is_newer(name, "0")).collect())
}

/// This version works, so the one before it can go. By another name first, or half of it could be put back.
fn settle() {
    folder().and_then(|it| Ok(fs::rename(it.join("old"), it.join("gone"))?)).ok();
}

fn drop_waiting() {
    for (_, path) in waiting().unwrap_or_default() {
        fs::remove_dir_all(path).ok();
    }
}

fn tidy() {
    let Ok(folder) = folder() else { return };
    fs::remove_dir_all(folder.join("gone")).ok();
    settle();
    fs::remove_file(folder.join("packed")).ok();
    for name in ["gone", "part"] {
        fs::remove_dir_all(folder.join(name)).ok();
    }
    for (version, path) in waiting().unwrap_or_default() {
        if !is_newer(&version, VERSION) || was_refused(&version) {
            fs::remove_dir_all(path).ok();
        }
    }
}

fn keep(version: &str, archive: &[u8]) -> Result<()> {
    ensure!(is_newer(version, VERSION), "it isn't newer");
    let (folder, part) = (folder()?, folder()?.join("part"));
    fs::remove_dir_all(&part).ok();
    fs::create_dir(&part)?;
    let packed = folder.join("packed");
    fs::write(&packed, archive)?;
    let done = Command::new("/usr/bin/tar").arg("-xf").arg(&packed).arg("-C").arg(&part).output()?;
    fs::remove_file(&packed)?;
    ensure!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    drop_waiting();
    Ok(fs::rename(part, folder.join(version))?)
}

/// Becomes the version that waits, if there is one. Call it after `claim`, before anything else runs.
pub fn install() {
    let Some(waiting) = root().and_then(|_| waiting().ok()) else { return };
    let next = waiting.into_iter().find(|(version, _)| is_newer(version, VERSION) && !was_refused(version));
    let Some((version, path)) = next else { return };
    let Err(error) = replace(&version, &path);
    note(format!("an update couldn't be installed: {error:#}"));
    folder().and_then(|it| Ok(fs::write(it.join("refused"), version)?)).ok();
}

/// Puts the app before it back when this one is gone within a minute and never got as far as removing `old`.
const WATCH: &str = r#"
for i in $(seq 60); do
    [ -d "$3" ] || exit 0
    kill -0 "$1" 2>/dev/null || break
    sleep 1
done
kill -0 "$1" 2>/dev/null && exit 0
[ -d "$3" ] || exit 0
echo "$4" > "$5"; rm -rf "${3%old}gone"; mv "$2" "${3%old}gone" && mv "$3" "$2" && open "$2"
"#;

#[cfg(target_os = "macos")]
fn replace(version: &str, new: &Path) -> Result<std::convert::Infallible> {
    use std::os::unix::process::CommandExt;
    let (program, root, folder) = (std::env::current_exe()?, root().context("not a packaged app")?, folder()?);
    let new = fs::read_dir(new)?.next().context("nothing in it")??.path();
    let old = folder.join("old");
    fs::remove_dir_all(&old).ok();
    platform::exchange(&new, &root)?;
    let started = fs::rename(&new, &old).and_then(|()| {
        let mut watch = Command::new("/bin/sh");
        watch.args(["-c", WATCH, "sh"]).arg(std::process::id().to_string()).arg(&root).arg(&old).arg(version).arg(folder.join("refused"));
        watch.process_group(0).spawn()?;
        Err(Command::new(&program).args(std::env::args_os().skip(1)).exec())
    });
    platform::exchange(if old.exists() { &old } else { &new }, &root)?;
    settle();
    started?
}

#[cfg(not(target_os = "macos"))]
fn replace(_: &str, _: &Path) -> Result<std::convert::Infallible> {
    anyhow::bail!("not on this system yet")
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
    use super::CHANGES;
    use super::VERSION;
    use super::is_newer;
    use super::listed;

    #[test]
    fn this_version_says_what_it_changed() {
        let all = listed(CHANGES);
        assert!(all[0].0 == VERSION && all.iter().all(|(_, lines)| !lines.is_empty()));
        assert_eq!(listed("# 2.0.0\n- a\n- b\n\n# 1.0.0\n- c\n")[1], ("1.0.0".into(), vec!["c".into()]));
    }

    #[test]
    fn only_a_higher_plain_version_is_newer() {
        assert!(is_newer("0.10.0", "0.9.9") && is_newer("1.0.0", "0.7.2") && is_newer("0.7.3", "0.7.2"));
        assert!(!is_newer("0.7.2", "0.7.2") && !is_newer("0.7.1", "0.7.2") && !is_newer("0.8.0-beta", "0.7.2"));
        assert!(!is_newer("", "0.7.2") && !is_newer("latest", "0.7.2"));
    }
}
