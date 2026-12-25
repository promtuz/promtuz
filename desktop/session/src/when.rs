use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use platform::DateStyle;
use pz::api::portable::TimeBucket;
use pz::api::portable::time_bucket;

/// When something was, as short as it stays clear.
pub fn when(at: u64) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |now| now.as_millis() as u64);
    let style = match time_bucket(at * 1000, now, platform::offset_at(at as i64)) {
        TimeBucket::Today => DateStyle::Clock,
        TimeBucket::Yesterday => return "Yesterday".into(),
        TimeBucket::ThisWeek => DateStyle::Weekday,
        TimeBucket::ThisYear => DateStyle::Day,
        TimeBucket::Older => DateStyle::Full,
    };
    platform::format_time(at as i64, style)
}

/// How long before `now`, both in milliseconds.
pub fn ago(at: u64, now: u64) -> String {
    let some = |count: u64, unit: &str| format!("{count} {unit}{} ago", if count == 1 { "" } else { "s" });
    match now.saturating_sub(at) / 60_000 {
        0 => "just now".into(),
        minutes @ 1..60 => some(minutes, "minute"),
        minutes @ 60..1440 => some(minutes / 60, "hour"),
        _ => match when(at / 1000) {
            day if day == "Yesterday" => "yesterday".into(),
            day => day,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::ago;

    #[test]
    fn last_seen_in_words() {
        const MINUTE: u64 = 60_000;
        let now = 1_800_000_000_000;
        let words = [0, 1, 59, 60, 1439].map(|minutes| ago(now - minutes * MINUTE, now));
        assert_eq!(words, ["just now", "1 minute ago", "59 minutes ago", "1 hour ago", "23 hours ago"]);
        assert_eq!(ago(now + MINUTE, now), "just now", "their clock is ahead");
    }
}
