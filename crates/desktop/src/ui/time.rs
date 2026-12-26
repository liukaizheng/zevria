//! Workspace-local session timestamps; no locale or wall-clock dependency in tests.
use std::time::SystemTime;

const MINUTE: u64 = 60; // All relative time buckets are in whole seconds.
const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;
const TWO_DAYS: u64 = 2 * DAY;
const WEEK: u64 = 7 * DAY;
const TWO_WEEKS: u64 = 2 * WEEK;
const MONTH: u64 = 30 * DAY; // Elapsed time estimate, not a calendar boundary.
const TWO_MONTHS: u64 = 2 * MONTH;

pub fn relative(now: SystemTime, modified: SystemTime) -> String {
    let seconds = now.duration_since(modified).unwrap_or_default().as_secs();
    match seconds {
        0..MINUTE => "Just now".into(),
        MINUTE..HOUR => format!("{} min ago", seconds / MINUTE),
        HOUR..DAY => format!("{} h ago", seconds / HOUR),
        DAY..TWO_DAYS => "Yesterday".into(),
        TWO_DAYS..WEEK => format!("{} days ago", seconds / DAY),
        WEEK..TWO_WEEKS => "1 week ago".into(),
        TWO_WEEKS..MONTH => format!("{} weeks ago", seconds / WEEK),
        MONTH..TWO_MONTHS => "1 month ago".into(),
        _ => format!("{} months ago", seconds / MONTH),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};
    #[test]
    fn every_bucket_and_clock_reversal() {
        let now = UNIX_EPOCH + Duration::from_secs(100_000_000);
        for (seconds, expected) in [
            (0, "Just now"),
            (59, "Just now"),
            (60, "1 min ago"),
            (720, "12 min ago"),
            (3599, "59 min ago"),
            (3600, "1 h ago"),
            (10800, "3 h ago"),
            (86_399, "23 h ago"),
            (86_400, "Yesterday"),
            (172_799, "Yesterday"),
            (172_800, "2 days ago"),
            (345600, "4 days ago"),
            (604_799, "6 days ago"),
            (604_800, "1 week ago"),
            (1_209_599, "1 week ago"),
            (1_209_600, "2 weeks ago"),
            (1814400, "3 weeks ago"),
            (2_591_999, "4 weeks ago"),
            (2_592_000, "1 month ago"),
            (5_183_999, "1 month ago"),
            (5_184_000, "2 months ago"),
            (12_960_000, "5 months ago"),
        ] {
            assert_eq!(relative(now, now - Duration::from_secs(seconds)), expected);
        }
        assert_eq!(relative(now, now + Duration::from_secs(100)), "Just now");
    }
}
