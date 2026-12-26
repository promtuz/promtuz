//! The log file in the data folder, with core's lines and our own. Times are UTC.

use std::fmt;
use std::fs;
use std::fs::File;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

const LIMIT: u64 = 5 * 1024 * 1024;

static SINK: Mutex<Option<Sink>> = Mutex::new(None);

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
        metadata.target().starts_with("core") && metadata.level() <= log::Level::Debug
    }

    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            line(record.level(), record.target(), record.args());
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
        Err(error) => note(format_args!("there is no log file: {error}")),
    }
    if log::set_logger(&Logger).is_ok() {
        log::set_max_level(log::LevelFilter::Debug);
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        let message = panic.payload_as_str().unwrap_or("no message");
        // What follows can be a message's text.
        let message = message.split('`').next().unwrap_or_default();
        let at = panic.location().map(ToString::to_string).unwrap_or_default();
        line(log::Level::Error, "desktop", &format_args!("panic at {at}: {message}"));
        previous(panic);
    }));
}

pub fn folder() -> Option<PathBuf> {
    crate::folder::data_dir().ok().map(|dir| dir.join("logs"))
}

/// Something of ours that failed.
pub fn note(text: impl fmt::Display) {
    line(log::Level::Warn, "desktop", &text);
}

fn line(level: log::Level, target: &str, text: &dyn fmt::Display) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let line = format!("{} {level} {target}: {text}\n", stamp(now.as_millis() as u64));
    // `eprintln!` panics when stderr is gone.
    std::io::stderr().write_all(line.as_bytes()).ok();
    // Debug lines hold whole packets.
    if level > log::Level::Info {
        return;
    }
    if let Some(sink) = SINK.lock().unwrap_or_else(PoisonError::into_inner).as_mut() {
        sink.write(&line);
    }
}

fn stamp(millis: u64) -> String {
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
    use super::stamp;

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
