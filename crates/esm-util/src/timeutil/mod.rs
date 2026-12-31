//! `lib/timeutil`.
mod backoff;
mod calendar;
mod civil;
mod duration;
mod go_duration;
mod time;
mod timezone;

use std::time::Duration;

use crossbeam_channel::{Receiver, RecvTimeoutError};
use esm_runtime::clock;

pub use backoff::BackoffTimer;
pub use calendar::{civil_from_days, days_from_civil, format_compact_date_time, parse_compact_date_time, parse_digits};
pub use duration::parse_duration;
pub use go_duration::parse_go_duration;
pub use time::{parse_time_at, parse_time_msec, try_parse_unix_timestamp};
pub use timezone::get_local_timezone_offset_nsecs;

/// Adds up to 10% random jitter to `d`. The jitter is limited by 10 seconds.
pub fn add_jitter_to_duration(d: Duration) -> Duration {
    let dv = (d / 10).min(Duration::from_secs(10));
    let p = f64::from(rand::random::<u32>()) / (1u64 << 32) as f64;
    d + Duration::from_nanos((p * dv.as_nanos() as f64) as u64)
}

const MSECS_PER_DAY: i64 = 24 * 3600 * 1000;

/// Returns the start of the day of the timestamp in milliseconds.
pub fn start_of_day(ts: i64) -> i64 {
    ts - ts % MSECS_PER_DAY
}

/// Returns the last millisecond of the day of the timestamp in milliseconds.
pub fn end_of_day(ts: i64) -> i64 {
    start_of_day(ts).saturating_add(MSECS_PER_DAY - 1)
}

/// Waits for `d` on the current clock. Returns false at once if `stop` receives a message or gets disconnected.
pub fn wait_or_stop(d: Duration, stop: &Receiver<()>) -> bool {
    /// How late a wait may notice that a test has moved the fake clock.
    const MAX_STEP_NANOS: u64 = 500_000_000;
    let deadline = clock::monotonic_nanos().saturating_add(i64::try_from(d.as_nanos()).unwrap_or(i64::MAX));
    loop {
        let left = u64::try_from(deadline.saturating_sub(clock::monotonic_nanos())).unwrap_or(0);
        if stop.recv_timeout(Duration::from_nanos(left.min(MAX_STEP_NANOS))) != Err(RecvTimeoutError::Timeout) {
            return false;
        }
        if clock::monotonic_nanos() >= deadline {
            return true;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    /// 2021-01-01T00:00:00Z
    const DAY: i64 = 1_609_459_200_000;
    const LAST_MSEC: i64 = (23 * 3600 + 59 * 60 + 59) * 1000 + 999;

    #[test]
    fn start_of_day() {
        let f = |original: i64, expected: i64| assert_eq!(super::start_of_day(original), expected);
        // 01:01:01
        f(DAY + 3_661_000, DAY);
        // 23:59:59.999
        f(DAY + LAST_MSEC, DAY);
    }

    #[test]
    fn end_of_day() {
        let f = |original: i64, expected: i64| assert_eq!(super::end_of_day(original), expected);
        // 01:01:01
        f(DAY + 3_661_000, DAY + LAST_MSEC);
        // 23:59:59.999
        f(DAY + LAST_MSEC, DAY + LAST_MSEC);
        // Go overflows here.
        f(i64::MAX, i64::MAX);
    }

    #[test]
    fn add_jitter_to_duration() {
        let f = |d: Duration| {
            let result = super::add_jitter_to_duration(d);
            assert!(result >= d, "unexpected negative jitter");
            let variance = (result - d).as_secs_f64() / d.as_secs_f64();
            assert!(variance <= 0.1, "too big variance={variance:.2} for result={result:?}, d={d:?}");
        };
        f(Duration::from_nanos(1));
        f(Duration::from_micros(1));
        f(Duration::from_millis(1));
        f(Duration::from_secs(1));
        f(Duration::from_secs(3600));
        f(Duration::from_secs(24 * 3600));
    }
}
