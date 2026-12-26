//! Keeps a backup of the account in a folder its owner chose.

use std::fs;
use std::fs::File;
use std::io::ErrorKind;
use std::io::Read as _;
use std::io::Write as _;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;
use std::time::Instant;
use std::time::SystemTime;

use anyhow::Context as _;
use anyhow::Result;
use gpui::App;
use gpui::AppContext as _;
use gpui::Context;
use gpui::Entity;
use gpui::Global;
use gpui::SharedString;
use gpui::Task;
use pz::api::recovery;
use pz::data::backup::BackupMergeReport;
use pz::data::backup::UNNUMBERED;
use pz::data::backup::VERSION;
use pz::presence::presence_is_active;

use crate::Change;
use crate::Session;
use crate::folder::data_dir;
use crate::restore;

/// Names the backup's file, or nothing once its owner wants none. Last written when the last one was made.
const KEPT: &str = "backup";
const TICK: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(60 * 60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const WEEK: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// What a backup file starts with.
const MARK: &[u8] = b"PZBK";
const MOST: u64 = 1 << 30;

#[derive(Default)]
pub struct Backups {
    /// Which file is kept up to date.
    pub file:    Option<PathBuf>,
    pub made:    Option<SystemTime>,
    /// None if the file isn't there.
    pub size:    Option<u64>,
    /// Why the last try failed.
    pub trouble: Option<&'static str>,
    /// How the last thing asked for went, and whether it failed. Kept here, since who asked may be gone.
    pub note:    Option<(SharedString, bool)>,
    /// A file is being chosen, copied or added.
    pub waiting: bool,
    busy:        Option<Task<()>>,
    reading:     Option<Task<()>>,
    /// The folder chosen while busy, or none to stop.
    next:        Option<Option<PathBuf>>,
    known:       bool,
    quiet:       bool,
    /// Since the last one.
    changed:     bool,
    tried:       Option<Instant>,
}

struct Shared(Entity<Backups>);

impl Global for Shared {}

impl Backups {
    pub fn start(cx: &mut App) {
        let backups = cx.new(|cx| {
            let session = Session::get(cx).clone();
            cx.observe(&session, |this: &mut Self, _, cx| {
                if !this.known && this.reading.is_none() && Session::running(cx) && Session::has_account() {
                    this.read(cx);
                }
            })
            .detach();
            cx.subscribe(&session, |this, _, change, _| this.changed |= matches!(change, Change::Data(_))).detach();
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(TICK).await;
                    if this.update(cx, Self::tick).is_err() {
                        return;
                    }
                }
            })
            .detach();
            // It isn't known what changed while the app was closed.
            Self { changed: true, ..Self::default() }
        });
        cx.set_global(Shared(backups));
    }

    pub fn get(cx: &App) -> &Entity<Self> {
        &cx.global::<Shared>().0
    }

    pub fn is_busy(&self) -> bool {
        self.busy.is_some()
    }

    /// Nobody chose where backups go, nor to go without.
    pub fn is_missing(&self) -> bool {
        self.known && self.file.is_none() && !self.quiet
    }

    pub fn is_failing(&self) -> bool {
        self.file.is_some() && self.trouble.is_some() && self.age() > WEEK
    }

    fn age(&self) -> Duration {
        self.made.and_then(|made| made.elapsed().ok()).unwrap_or(Duration::MAX)
    }

    /// The file may have been moved or deleted since.
    pub fn read(&mut self, cx: &mut Context<Self>) {
        self.reading = Some(cx.spawn(async move |this, cx| {
            let read = || {
                let kept = data_dir()?.join(KEPT);
                let file = fs::read_to_string(&kept)?;
                let size = fs::metadata(&file).ok().map(|about| about.len());
                anyhow::Ok((file, fs::metadata(&kept)?.modified()?, size))
            };
            let read = cx.background_spawn(async move { read() }).await;
            this.update(cx, |this, cx| {
                this.known = true;
                if let Ok((file, made, size)) = read {
                    this.quiet = file.is_empty();
                    if !this.quiet {
                        (this.file, this.made, this.size) = (Some(file.into()), Some(made), size);
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Better while nobody waits for the app, since core can't do much else meanwhile.
    fn tick(&mut self, cx: &mut Context<Self>) {
        let rested = self.tried.is_none_or(|tried| tried.elapsed() > HOUR);
        let due = self.size.is_none() || self.age() > if presence_is_active() { DAY } else { HOUR };
        if self.changed && rested && due && !restore::is_held() && crate::settings::automatic_backup() {
            self.make(cx);
        }
    }

    pub fn make(&mut self, cx: &mut Context<Self>) {
        if let Some(file) = self.file.clone().filter(|_| self.busy.is_none()) {
            self.run(|| Ok(file), cx);
        }
    }

    fn run(&mut self, file: impl FnOnce() -> Result<PathBuf> + Send + 'static, cx: &mut Context<Self>) {
        (self.changed, self.tried, self.reading) = (false, Some(Instant::now()), None);
        let make = || {
            let file = file()?;
            let size = write(&file)?;
            keep(file.to_str().context("a folder with an unreadable name")?.as_bytes(), &data_dir()?.join(KEPT))?;
            Ok((file, size))
        };
        self.busy = Some(cx.spawn(async move |this, cx| {
            let made = cx.background_spawn(async move { make() }).await;
            this.update(cx, |this, cx| {
                (this.busy, this.reading, this.known) = (None, None, true);
                match made {
                    Ok((file, size)) => {
                        (this.file, this.made, this.size) = (Some(file), Some(SystemTime::now()), Some(size));
                        this.trouble = None;
                    },
                    Err(error) => {
                        crate::logs::note(format_args!("no backup was made: {error:#}"));
                        (this.changed, this.trouble) = (true, Some(why(&error)));
                    },
                }
                match this.next.take() {
                    Some(Some(folder)) => this.choose(folder, cx),
                    Some(None) => this.stop(cx),
                    None => {},
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Keeps a new file there. One that is already there may be the only copy of something.
    pub fn choose(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            self.next = Some(Some(folder));
        } else if self.file.as_ref().and_then(|file| file.parent()) == Some(&folder) {
            self.make(cx);
        } else {
            let free = move || {
                fs::create_dir(&folder).or_else(|error| if folder.is_dir() { Ok(()) } else { Err(error) })?;
                let name = |n| if n == 1 { "Promtuz backup.pzbk".into() } else { format!("Promtuz backup {n}.pzbk") };
                (1..).map(|n| folder.join(name(n))).find(|file| !file.exists()).context("no name left")
            };
            self.run(free, cx);
        }
    }

    /// Leaves the last one where it is, and doesn't ask for another.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            self.next = Some(None);
            return;
        }
        (self.file, self.made, self.size, self.trouble) = (None, None, None, None);
        (self.quiet, self.known, self.reading) = (true, true, None);
        if let Err(error) = data_dir().and_then(|dir| Ok(fs::write(dir.join(KEPT), "")?)) {
            crate::logs::note(format_args!("backups start again next time: {error:#}"));
        }
        cx.notify();
    }
}

fn why(error: &anyhow::Error) -> &'static str {
    match error.downcast_ref::<std::io::Error>().map(std::io::Error::kind) {
        Some(ErrorKind::NotFound) => "That folder isn't there. Is its disk connected?",
        Some(ErrorKind::StorageFull | ErrorKind::QuotaExceeded) => "There's no room left there.",
        Some(ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem) => "Promtuz isn't allowed to write there.",
        _ => "Something went wrong there. Try another folder.",
    }
}

/// A backup of everything here, and its size.
pub fn write(file: &Path) -> Result<u64> {
    let backup = recovery::backup_export()?;
    keep(&backup, file)?;
    Ok(backup.len() as u64)
}

/// Whole or not at all.
pub(crate) fn keep(backup: &[u8], file: &Path) -> Result<()> {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock();
    // iCloud doesn't upload what is called this.
    let part = file.with_extension("pzbk.tmp");
    // Some network drives can't be told to sync.
    let sync = |it: File| match it.sync_all() {
        Err(error) if matches!(error.kind(), ErrorKind::Unsupported | ErrorKind::InvalidInput) => Ok(()),
        synced => synced,
    };
    let written = File::create(&part).and_then(|mut it| it.write_all(backup).and_then(|()| sync(it)));
    if let Err(error) = written.and_then(|()| fs::rename(&part, file)) {
        fs::remove_file(&part).ok();
        return Err(error.into());
    }
    Ok(())
}

/// A file of a kind that this version opens.
pub fn read(path: &Path) -> Result<Vec<u8>, &'static str> {
    let read = || {
        let (mut file, mut blob) = (File::open(path)?, vec![]);
        (&mut file).take(MARK.len() as u64).read_to_end(&mut blob)?;
        // Anything can be chosen, however big.
        if blob == MARK {
            file.take(MOST).read_to_end(&mut blob)?;
        }
        std::io::Result::Ok(blob)
    };
    let blob = read().map_err(|error| {
        crate::logs::note(format_args!("the backup can't be read: {error}"));
        "That file couldn't be read."
    })?;
    if !blob.starts_with(MARK) {
        return Err("That isn't a Promtuz backup.");
    }
    match blob.get(MARK.len()) {
        Some(version) if *version > VERSION => Err("That backup needs a newer Promtuz."),
        Some(version) if *version < UNNUMBERED => Err("That backup is too old to open."),
        _ => Ok(blob),
    }
}

/// Adds what is missing here. Nothing here is replaced.
pub fn merge(path: &Path) -> Result<BackupMergeReport, &'static str> {
    recovery::backup_import_merge(read(path)?).map_err(|error| {
        crate::logs::note(format_args!("the backup wasn't added: {error}"));
        "It couldn't be added. It may be damaged or from another account."
    })
}
