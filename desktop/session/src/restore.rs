//! Brings an account back. A backup waits in the app's folder until it is all in, so quitting or
//! running out of space halfway loses nothing.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use anyhow::Result;
use pz::api::init;
use pz::api::messaging;
use pz::api::profile;
use pz::api::recovery;
use pz::api::should_launch_app;
use pz::presence::presence_is_active;

use crate::backup::keep;
use crate::erase;
use crate::folder::data_dir;

static HELD: AtomicBool = AtomicBool::new(false);

/// Whether the chats came back too. Without them the next start tries again.
pub fn restore(words: Vec<String>, name: String, computer: &str, backup: Option<Vec<u8>>) -> Result<bool> {
    let file = file()?;
    if let Some(backup) = &backup {
        keep(backup, &file)?;
    }
    offline(|| {
        // First, since the account goes online as soon as it can.
        crate::name_device(computer);
        if let Err(error) = recovery::restore_from_phrase(words, name.clone()) {
            fs::remove_file(&file).ok();
            return Err(error.into());
        }
        let Some(backup) = backup else { return Ok(true) };
        let back = recovery::backup_import(backup.clone()).and_then(|()| profile::set_profile_details(name, profile::profile_bio()));
        if let Err(error) = &back {
            crate::logs::note(format_args!("the backup wasn't restored: {error}"));
        } else {
            fs::remove_file(&file)?;
            erase::forget_kept(&backup);
        }
        Ok(back.is_ok())
    })
}

/// What an earlier run didn't get to.
pub(crate) fn finish() -> Result<()> {
    let file = file()?;
    if !file.exists() {
        return Ok(());
    }
    offline(|| {
        if should_launch_app() {
            // The account may have been used since, so nothing of it is replaced.
            let backup = fs::read(&file)?;
            recovery::backup_import_merge(backup.clone())?;
            erase::forget_kept(&backup);
        }
        Ok(fs::remove_file(&file)?)
    })
}

/// What a restore still waits to add, before it goes with everything else.
pub(crate) fn take_in() -> Result<()> {
    let file = file()?;
    if file.exists() {
        recovery::backup_import_merge(fs::read(&file)?)?;
    }
    Ok(())
}

/// Before core starts, so that it doesn't connect first.
pub(crate) fn wait_for_chats() {
    if file().is_ok_and(|file| file.exists()) {
        HELD.store(true, Ordering::SeqCst);
        init::on_task_removed();
    }
}

/// Whether core must stay offline, even when someone starts using the app.
pub(crate) fn is_held() -> bool {
    HELD.load(Ordering::SeqCst)
}

struct Offline;

impl Drop for Offline {
    fn drop(&mut self) {
        HELD.store(false, Ordering::SeqCst);
        // Going offline also stopped what runs only while someone is here.
        messaging::set_presence(!presence_is_active());
        init::on_foreground();
    }
}

/// Messages that arrive before their chats would be dropped.
fn offline<T>(work: impl FnOnce() -> T) -> T {
    HELD.store(true, Ordering::SeqCst);
    let _back = Offline;
    init::on_task_removed();
    work()
}

pub(crate) fn file() -> Result<PathBuf> {
    Ok(data_dir()?.join("restore.pzbk"))
}
