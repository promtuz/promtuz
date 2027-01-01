//! The log file in the data folder, with core's lines and our own. Times are UTC.

use std::collections::HashMap;
use std::fmt::Display;
use std::fs;
use std::fs::File;
use std::fs::OpenOptions;
use std::io::Write;
use std::net::IpAddr;
use std::net::SocketAddr;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use pz::api::link;
use pz::api::messaging;
use pz::devices;

const LIMIT: u64 = 5 * 1024 * 1024;

/// The most that is read again or shared.
const SHARED: usize = 1024 * 1024;
const LONGEST: usize = 240;
/// What is finer than this only helps whoever gets the file.
const SHOWN: log::Level = log::Level::Info;

static SINK: Mutex<Option<Sink>> = Mutex::new(None);
static COUNT: AtomicUsize = AtomicUsize::new(0);

struct Sink {
    dir: PathBuf,
    file: File,
    size: u64,
    limit: u64,
}

impl Sink {
    fn open(dir: PathBuf, limit: u64) -> std::io::Result<Self> {
        fs::create_dir_all(&dir)?;
        #[cfg(unix)]
        fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        shift(&dir);
        let (file, size) = append(&dir)?;
        Ok(Self { dir, file, size, limit })
    }

    fn write(&mut self, line: &str) {
        if self.size > 0 && self.size + line.len() as u64 > self.limit {
            shift(&self.dir);
            if let Ok((file, size)) = append(&self.dir) {
                (self.file, self.size) = (file, size);
            }
        }
        if self.file.write_all(line.as_bytes()).is_ok() {
            self.size += line.len() as u64;
        }
    }
}

fn shift(dir: &Path) {
    fs::rename(dir.join("promtuz.1.log"), dir.join("promtuz.2.log")).ok();
    fs::rename(dir.join("promtuz.log"), dir.join("promtuz.1.log")).ok();
}

fn append(dir: &Path) -> std::io::Result<(File, u64)> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(dir.join("promtuz.log"))?;
    let size = file.metadata()?.len();
    Ok((file, size))
}

struct Logger;

impl log::Log for Logger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        pz::api::init::is_ours(metadata.target()) && metadata.level() <= log::Level::Debug
    }

    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            line(record.level(), record.module_path_static().unwrap_or("core"), record.args());
        }
    }

    fn flush(&self) {}
}

/// Before core's `init`, whose own logger then stays out.
pub(crate) fn init() {
    let Some(dir) = folder() else { return };
    let sink = Sink::open(dir, LIMIT);
    match sink {
        Ok(sink) => *SINK.lock().unwrap_or_else(PoisonError::into_inner) = Some(sink),
        Err(_) => note("there is no log file"),
    }
    if log::set_logger(&Logger).is_ok() {
        log::set_max_level(log::LevelFilter::Debug);
    }
    // Neither a panic payload nor an absolute source path belongs in a log.
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        if cfg!(debug_assertions) {
            previous(panic);
        }
        if let Some(at) = panic.location() {
            let file = Path::new(at.file()).file_name().and_then(|s| s.to_str()).unwrap_or("unknown");
            line(log::Level::Error, "desktop", format_args!("panic in {file}, line {}", at.line()));
        }
    }));
    line(log::Level::Info, "desktop", about());
}

pub(crate) fn about() -> String {
    format!("Promtuz Desktop {}, {}", env!("CARGO_PKG_VERSION"), platform::system())
}

fn folder() -> Option<PathBuf> {
    crate::folder::data_dir().ok().map(|dir| dir.join("logs"))
}

/// Something of ours that failed.
pub fn note(text: impl Display) {
    line(log::Level::Warn, "desktop", text);
}

/// Leaves out what could say who someone is or what they wrote: whatever is quoted, addresses, paths and whole keys.
pub fn scrub(text: &str) -> String {
    let mut text = text.replace(char::is_control, " ");
    let mut open = false;
    let mut before = ' ';
    text.retain(|now| {
        let quote = now == '"' && before != '\\';
        before = if now == '\\' && before == '\\' { ' ' } else { now };
        let keep = quote || !open;
        open ^= quote;
        keep
    });
    let ends = |it: char| it.is_whitespace() || "()[]{},;=<>'`/%".contains(it);
    let mut out = String::new();
    let mut path = false;
    for word in text.split_inclusive(char::is_whitespace) {
        let bare = word.trim();
        if path {
            // It can have spaces, so it goes on until what the system says about it.
            path = !bare.ends_with(':') && !word.starts_with("(os");
            if path || bare.ends_with(':') {
                continue;
            }
        }
        let start = bare.trim_start_matches(['(', '[', '\'', '`', '=']);
        if start.len() > 1 && start.starts_with('/') || start.starts_with("~/") || start.contains(":\\") || start.starts_with("\\\\") {
            out.push_str("<path> ");
            path = !bare.ends_with(':');
            continue;
        }
        for piece in word.split_inclusive(ends) {
            let bare = piece.trim_end_matches(ends);
            let name = bare.trim_end_matches([':', '.']);
            let key = bare.len() >= 32 && bare.is_ascii() && bare.contains(|it: char| it.is_ascii_digit());
            match (is_address(bare), is_address(name), key) {
                (true, ..) => out.push_str("<address>"),
                (_, true, _) => out.extend(["<address>", &bare[name.len()..]]),
                (.., true) => out.extend([&bare[..8], "…"]),
                _ => out.push_str(bare),
            }
            out.push_str(&piece[bare.len()..]);
        }
    }
    match out.char_indices().nth(LONGEST) {
        Some((at, _)) => format!("{}…", &out[..at]),
        None => out.trim_end().into(),
    }
}

/// Of the internet, by number or name, or of mail.
fn is_address(text: &str) -> bool {
    let host = text.rsplit_once(':').filter(|(_, port)| port.parse::<u16>().is_ok()).map_or(text, |(host, _)| host);
    let named = |(before, last): (&str, &str)| !before.is_empty() && last.len() > 1 && last.chars().all(char::is_alphabetic);
    text.parse::<IpAddr>().is_ok() || text.parse::<SocketAddr>().is_ok() || text.contains('@') || host.rsplit_once('.').is_some_and(named)
}

/// What was logged since the app started, to notice more.
pub fn count() -> usize {
    COUNT.load(Ordering::Relaxed)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// In seconds, the last time and the first.
    pub at:    u64,
    pub since: u64,
    pub level: log::Level,
    pub text:  String,
    /// How often in a row.
    pub times: usize,
}

/// The latest first.
pub fn read() -> Vec<Entry> {
    entries(&folder().map(|dir| latest(&dir)).unwrap_or_default())
}

/// For someone who looks into what went wrong. There is more to say once core runs with an account.
pub fn text(account: bool) -> String {
    let state = if account { state() } else { "No account yet".into() };
    format!("{}\n{state}\nTimes are UTC\n\n{}", about(), folder().map(|dir| latest(&dir)).unwrap_or_default())
}

fn state() -> String {
    let waiting: u32 = messaging::list_contacts_diag().iter().map(|it| it.pending_ops).sum();
    let device = if devices::is_main() { "Main device" } else { "Linked device" };
    let (devices, chats) = (link::own_devices().len(), messaging::list_conversations().len());
    format!("{device}, {devices} in all, {chats} chats, {waiting} things not sent yet")
}

/// Who the short keys in the lines are. Only whoever has an open chat, so nobody is named for what a hidden one does.
pub fn names() -> HashMap<String, String> {
    let mut names = HashMap::new();
    for chat in messaging::list_conversations().into_iter().filter(|chat| !chat.locked && !chat.hidden && !chat.display_name.trim().is_empty()) {
        for key in chat.peer.iter().chain([&chat.id]) {
            // Chats made within a minute begin alike.
            names.entry(short(key)).and_modify(String::clear).or_insert(chat.display_name.clone());
        }
    }
    names.retain(|_, name| !name.is_empty());
    names
}

fn short(key: &[u8]) -> String {
    key.iter().take(4).map(|byte| format!("{byte:02x}")).collect()
}

fn latest(dir: &Path) -> String {
    let files = ["promtuz.2.log", "promtuz.1.log", "promtuz.log"].map(|name| fs::read(dir.join(name)).unwrap_or_default());
    let all = files.concat();
    let from = all.len().saturating_sub(SHARED);
    let from = if from == 0 { 0 } else { all[from..].iter().position(|it| *it == b'\n').map_or(all.len(), |at| from + at + 1) };
    String::from_utf8_lossy(&all[from..]).into_owned()
}

fn entries(text: &str) -> Vec<Entry> {
    let mut all: Vec<Entry> = vec![];
    for (at, level, text) in text.lines().filter_map(parse).filter(|(_, level, _)| *level <= SHOWN) {
        match all.last_mut().filter(|last| last.text == text && last.level == level) {
            Some(last) => (last.at, last.times) = (at, last.times + 1),
            None => all.push(Entry { at, since: at, level, text: text.into(), times: 1 }),
        }
    }
    all.reverse();
    all
}

fn parse(line: &str) -> Option<(u64, log::Level, &str)> {
    let (stamp, rest) = (line.get(..23)?, line.get(24..)?);
    let (level, rest) = rest.split_once(' ')?;
    let part = |from: usize, to: usize| stamp.get(from..to)?.parse::<u64>().ok();
    let (year, month, day) = (part(0, 4)?, part(5, 7)?, part(8, 10)?);
    // The way back from `stamp`.
    let (year, month) = if month > 2 { (year, month - 3) } else { (year.checked_sub(1)?, month + 9) };
    let days = (year * 365 + year / 4 - year / 100 + year / 400 + (153 * month + 2) / 5 + day).checked_sub(719_469)?;
    let at = days * 86_400 + part(11, 13)? * 3600 + part(14, 16)? * 60 + part(17, 19)?;
    Some((at, level.parse().ok()?, rest.split_once(": ")?.1))
}

fn line(level: log::Level, target: &str, text: impl Display) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let line = format!("{} {level} {target}: {}\n", stamp(now.as_millis() as u64), scrub(&text.to_string()));
    // `eprintln!` panics when stderr is gone.
    std::io::stderr().write_all(line.as_bytes()).ok();
    if let Some(sink) = SINK.lock().unwrap_or_else(PoisonError::into_inner).as_mut() {
        sink.write(&line);
    }
    if level <= SHOWN {
        COUNT.fetch_add(1, Ordering::Relaxed);
    }
}

pub(crate) fn stamp(millis: u64) -> String {
    let secs = millis / 1000;
    // Howard Hinnant's `civil_from_days`, counting years from March.
    let days = secs / 86_400 + 719_468;
    let era_day = days % 146_097;
    let era_year = (era_day - era_day / 1460 + era_day / 36_524 - era_day / 146_096) / 365;
    let year_day = era_day - (365 * era_year + era_year / 4 - era_year / 100);
    let shifted = (5 * year_day + 2) / 153;
    let day = year_day - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 { shifted + 3 } else { shifted - 9 };
    let year = days / 146_097 * 400 + era_year + u64::from(month <= 2);
    let (hour, minute, second) = (secs / 3600 % 24, secs / 60 % 60, secs % 60);
    format!("{year}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}.{:03}", millis % 1000)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::Sink;
    use super::entries;
    use super::scrub;
    use super::stamp;

    #[test]
    fn nothing_private_is_written() {
        for (raw, clean) in [
            ("GROUP: refusing commit from 0a1b2c3d in 99887766: not an admin", "GROUP: refusing commit from 0a1b2c3d in 99887766: not an admin"),
            ("relay(ab12) terminal failure (cert/auth) — 1500ms", "relay(ab12) terminal failure (cert/auth) — 1500ms"),
            ("dialing 203.0.113.7:4433: timed out at 12:30:01", "dialing <address>: timed out at 12:30:01"),
            ("offers [198.51.100.2, [2001:db8::1]:9000, fe80::1%4], via quic://203.0.113.7", "offers [<address>, [<address>]:9000, <address>%4], via quic://<address>"),
            ("invalid type: string \"see you \\\"there\\\" at 8\", expected u8", "invalid type: string \"\", expected u8"),
            ("cut off \"in the middle", "cut off \""),
            ("can't open /var/lib/mia/x.db (os error 2)", "can't open <path> (os error 2)"),
            ("stat C:\\Users\\Mia\\x y.db: not found", "stat <path> not found"),
            ("stat ~/Mia Smith/letter (1).pdf: not found (os error 2)", "stat <path> not found (os error 2)"),
            ("can't copy /Volumes/My Drive/Mia.pdf", "can't copy <path>"),
            ("connecting to resolver node.example.org:4433 (203.0.113.7:4433)", "connecting to resolver <address> (<address>)"),
            ("GET https://store.example.org/pack/1: timed out", "GET https://<address>/pack/1: timed out"),
            ("mia.s@example.org is 0.7.1, e.g. fine.", "<address> is 0.7.1, e.g. fine."),
            ("key 00112233445566778899aabbccddeeff00112233 is gone", "key 00112233… is gone"),
            ("one\nforged line", "one forged line"),
        ] {
            assert_eq!(scrub(raw), clean);
        }
        assert_eq!(scrub(&"é".repeat(500)).chars().count(), 241);
    }

    #[test]
    fn what_was_written_is_read_back() {
        let at = 1_709_210_096;
        let line = |after: u64, level: &str, text: &str| format!("{} {level} core::mls: {text}\n", stamp((at + after) * 1000));
        let text = [line(0, "INFO", "A: up"), line(1, "WARN", "B: no"), line(2, "WARN", "B: no"), "torn\n".into(), line(400 * 86_400, "ERROR", "C")].concat();
        let read: Vec<_> = entries(&text).into_iter().map(|it| (it.since - at, it.at - at, it.level, it.text, it.times)).collect();
        assert_eq!(read, [
            (400 * 86_400, 400 * 86_400, log::Level::Error, "C".into(), 1),
            (1, 2, log::Level::Warn, "B: no".into(), 2),
            (0, 0, log::Level::Info, "A: up".into(), 1),
        ]);
    }

    #[test]
    fn keeps_three_files_with_the_newest_first() {
        assert_eq!(stamp(1_709_210_096_007), "2024-02-29 12:34:56.007");
        let dir = std::env::temp_dir().join(format!("promtuz-logs-{}", std::process::id()));
        let mut sink = Sink::open(dir.clone(), 16).unwrap();
        for n in 0..10 {
            sink.write(&format!("line {n}\n"));
        }
        let mut names: Vec<_> = fs::read_dir(&dir).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        names.sort();
        assert_eq!(names, ["promtuz.1.log", "promtuz.2.log", "promtuz.log"]);
        assert_eq!(fs::read_to_string(dir.join("promtuz.log")).unwrap(), "line 8\nline 9\n");
        fs::remove_dir_all(dir).unwrap();
    }
}
