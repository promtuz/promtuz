use std::ffi::CStr;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::Duration;

use anyhow::Result;
use gpui::App;
use gpui::Task;

use crate::DateStyle;
use crate::Owner;
use crate::fallback::offset_at;

// ponytail: the key store alone guards the key here. A TPM is mostly for root and the `tss` group only.
pub fn hardware_seal(_: &[u8]) -> Result<Option<Vec<u8>>> {
    Ok(None)
}

pub fn hardware_open(_: &[u8]) -> Result<Option<Vec<u8>>> {
    Ok(None)
}

pub fn mark_from_outside(_: &Path) {}

pub fn cloud_folder() -> Option<(&'static str, PathBuf)> {
    None
}

pub fn open_clock_settings(_: &App) {
    // GNOME's or KDE's.
    let open = "gnome-control-center datetime || systemsettings kcm_clock";
    let open = ["-c", &format!("({open}) &")];
    Command::new("sh").args(open).stdout(Stdio::null()).stderr(Stdio::null()).status().ok();
}

/// What this computer is called.
pub fn device_name() -> Option<String> {
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname").ok()?;
    Some(name.trim().into()).filter(|name: &String| !name.is_empty())
}

/// The system this runs on, and whether that is a laptop.
pub fn system() -> String {
    let mut supplies = std::fs::read_dir("/sys/class/power_supply").into_iter().flatten().flatten();
    let laptop = supplies.any(|it| it.file_name().to_string_lossy().starts_with("BAT"));
    if laptop { "Linux, laptop" } else { "Linux" }.into()
}

// ponytail: someone who walks away stays online. GNOME, KDE and plain Wayland each say it their own way.
pub fn untouched() -> Duration {
    Duration::ZERO
}

/// GNOME's setting, which others follow too.
pub fn reduce_motion() -> bool {
    let read = Command::new("gsettings").args(["get", "org.gnome.desktop.interface", "enable-animations"]).output();
    read.is_ok_and(|read| read.stdout.starts_with(b"false"))
}

/// How the person's locale writes dates.
struct Habits {
    twelve_hours: bool,
    month_first:  bool,
    /// 0 is Sunday.
    week_start:   i8,
}

static HABITS: LazyLock<Habits> = LazyLock::new(|| {
    // glibc's, which the libc crate leaves out.
    const WEEK_1STDAY: libc::nl_item = 0x20066;
    const FIRST_WEEKDAY: libc::nl_item = 0x20068;
    // SAFETY: only here is the locale set, before anything reads it. glibc's answers stay valid.
    unsafe {
        libc::setlocale(libc::LC_TIME, c"".as_ptr());
        let text = |item| CStr::from_ptr(libc::nl_langinfo(item)).to_string_lossy().into_owned();
        let (clock, date) = (text(libc::T_FMT), text(libc::D_FMT));
        // The first is a number in place of a pointer, and the second one byte.
        let monday = libc::nl_langinfo(WEEK_1STDAY) as usize as u32 == 19_971_201;
        let first = *libc::nl_langinfo(FIRST_WEEKDAY).cast::<u8>() as i8;
        let place = |parts: [&str; 3]| parts.iter().filter_map(|part| date.find(part)).min().unwrap_or(usize::MAX);
        Habits {
            twelve_hours: ["%r", "%I", "%l", "%p"].iter().any(|part| clock.contains(part)),
            // ponytail: Chinese and Japanese put the year first and need formats of their own.
            month_first: date.contains("%D") || !(date.starts_with("%Y") || date.starts_with("%y")) && place(["%m", "%b", "%B"]) < place(["%d", "%e", "%-d"]),
            week_start: (first - 1 + monday as i8).rem_euclid(7),
        }
    }
});

pub fn format_time(seconds: i64, style: DateStyle) -> String {
    // Sets the locale too.
    LazyLock::force(&HABITS);
    let format = match style {
        DateStyle::Clock if crate::twelve_hours().unwrap_or(HABITS.twelve_hours) => c"%-I:%M %p",
        DateStyle::Clock => c"%H:%M",
        DateStyle::Weekday => c"%a",
        DateStyle::Day if HABITS.month_first => c"%b %-d",
        DateStyle::Day => c"%-d %b",
        DateStyle::Full if HABITS.month_first => c"%b %-d, %Y",
        DateStyle::Full => c"%-d %b %Y",
        DateStyle::Month => c"%B %Y",
    };
    let shifted = seconds + offset_at(seconds) as i64;
    let mut out = [0u8; 128];
    // SAFETY: all of them live through the calls, and `strftime` writes no more than it is told.
    let len = unsafe {
        let mut parts = std::mem::zeroed();
        libc::gmtime_r(&shifted, &mut parts);
        libc::strftime(out.as_mut_ptr().cast(), out.len(), format.as_ptr(), &parts)
    };
    String::from_utf8_lossy(&out[..len]).into_owned()
}

/// 0 is Sunday.
pub fn first_weekday() -> i8 {
    HABITS.week_start
}

/// polkit identifies a process by PID, start time and real UID. The name in field 2
/// can contain spaces and parentheses. Start time is field 22, counting from 1.
fn polkit_subject() -> Option<String> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    let (_, fields) = stat.rsplit_once(')')?;
    let start = fields.split_ascii_whitespace().nth(19)?.parse::<u64>().ok()?;
    let uid = unsafe { libc::getuid() };
    Some(format!("{},{start},{uid}", std::process::id()))
}

/// The installed policy requires authentication as the current user on each request.
// ponytail: the question stays when the task is dropped, and its answer goes nowhere.
pub(crate) fn ask_user(_: &str, cx: &App) -> Task<Owner> {
    cx.background_executor().spawn(async {
        let Some(me) = polkit_subject() else { return Owner::Unavailable };
        let ask = ["--action-id", "com.promtuz.Desktop.confirm", "--allow-user-interaction", "--process", &me];
        match Command::new("pkcheck").args(ask).output().ok().and_then(|it| it.status.code()) {
            Some(0) => Owner::Confirmed,
            Some(3) => Owner::Cancelled,
            _ => Owner::Unavailable,
        }
    })
}

pub(crate) fn hide_windows(_: bool) {}
