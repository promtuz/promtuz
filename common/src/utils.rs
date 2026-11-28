use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

/// What our clock is off by, learned from a relay, with the system and monotonic readings it was
/// learned at. Servers never set it.
static CLOCK: Mutex<Option<Learned>> = Mutex::new(None);
/// Skips the lock on servers, which read the clock constantly and never learn an offset.
static LEARNED: AtomicBool = AtomicBool::new(false);
/// Smaller corrections are noise from the relay's whole-second stamp and the round trip.
const CLOCK_SLACK_MS: i64 = 2_000;

#[derive(Clone, Copy)]
struct Learned {
    offset: i64,
    system: i64,
    awake:  i64,
}

/// Milliseconds on a clock that counts through sleep and ignores wall-clock changes.
#[cfg(unix)]
fn steady_ms() -> i64 {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    const CLOCK: libc::clockid_t = libc::CLOCK_BOOTTIME;
    // Apple's monotonic clock already includes sleep.
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    const CLOCK: libc::clockid_t = libc::CLOCK_MONOTONIC;
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(CLOCK, &mut ts) };
    ts.tv_sec as i64 * 1000 + ts.tv_nsec as i64 / 1_000_000
}

#[cfg(not(unix))]
fn steady_ms() -> i64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as i64
}

fn system_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as i64
}

/// The offset in force. Dropped once the user sets the clock, as the system clock then moves apart
/// from the steady one; the next relay handshake learns it again.
fn offset(system: i64) -> i64 {
    if !LEARNED.load(Ordering::Relaxed) {
        return 0;
    }
    let mut clock = CLOCK.lock().unwrap_or_else(|e| e.into_inner());
    match *clock {
        Some(l) if (system - l.system - (steady_ms() - l.awake)).abs() <= 60_000 => l.offset,
        Some(_) => {
            *clock = None;
            0
        },
        None => 0,
    }
}

pub fn now_ms() -> u64 {
    let system = system_ms();
    (system + offset(system)).max(0) as u64
}

pub fn now_secs() -> u64 {
    now_ms() / 1000
}

/// Takes a relay's whole-second stamp as the true time, so signed stamps pass its skew window
/// whatever the device clock says.
pub fn learn_clock(relay_secs: u64) {
    let system = system_ms();
    if let Some(offset) = new_offset(offset(system), relay_secs, system) {
        *CLOCK.lock().unwrap_or_else(|e| e.into_inner()) = Some(Learned { offset, system, awake: steady_ms() });
        LEARNED.store(true, Ordering::Relaxed);
    }
}

fn new_offset(current: i64, relay_secs: u64, system_ms: i64) -> Option<i64> {
    let offset = relay_secs as i64 * 1000 + 500 - system_ms;
    ((offset - current).abs() > CLOCK_SLACK_MS).then_some(offset)
}

pub fn clock_offset_ms() -> i64 {
    offset(system_ms())
}

#[cfg(test)]
mod clock_tests {
    use super::new_offset;

    #[test]
    fn a_relay_stamp_sets_the_offset_and_small_drift_is_ignored() {
        let system = 1_000_000_000_000;
        assert_eq!(new_offset(0, 1_000_000_300, system), Some(300_500));
        assert_eq!(new_offset(300_500, 1_000_000_301, system), None, "a second of drift keeps it");
        assert_eq!(new_offset(300_500, 1_000_000_000, system), Some(500), "back to a correct clock");
        assert_eq!(new_offset(0, 999_999_000, system), Some(-999_500), "a clock running ahead");
    }
}
