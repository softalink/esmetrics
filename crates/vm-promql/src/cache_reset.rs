//! The reset of the rollup result cache when samples older than the cached time ranges are ingested.

use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use parking_lot::Mutex;
use vm_runtime::{clock, flag, gofmt, panicf, warnf};

use crate::product::CACHE_TIMESTAMP_OFFSET;
use crate::promql::rollup_result_cache::reset_rollup_result_cache;

flag!(pub DISABLE_AUTO_CACHE_RESET: bool, "search.disableAutoCacheReset", false,
    "Whether to disable automatic response cache reset if a sample with timestamp outside -search.cacheTimestampOffset is inserted into VictoriaMetrics");

/// An ingested row, as far as the cache reset is concerned (`storage.MetricRow`).
pub trait IngestedRow {
    fn timestamp(&self) -> i64;

    /// `MetricRow.String()`, used for the log message.
    fn describe(&self) -> String;
}

const CHECK_INTERVAL: Duration = Duration::from_secs(5);

static NEED_RESET: AtomicBool = AtomicBool::new(false);
static CHECKER: Once = Once::new();
/// The timestamp and the description of a row which caused the reset.
static SAMPLE: Mutex<(i64, String)> = Mutex::new((0, String::new()));

/// Resets the cache if `mrs` contain timestamps older than `now - search.cacheTimestampOffset`.
pub fn reset_rollup_result_cache_if_needed<R: IngestedRow>(mrs: &[R]) {
    if *DISABLE_AUTO_CACHE_RESET.get() {
        return;
    }
    CHECKER.call_once(start_checker);
    if NEED_RESET.load(Ordering::Relaxed) {
        return;
    }

    let offset = CACHE_TIMESTAMP_OFFSET.get().as_millis() as i64;
    let min_timestamp = (clock::now_secs() * 1000) as i64 - offset + CHECK_INTERVAL.as_millis() as i64;
    if let Some(mr) = mrs.iter().find(|mr| mr.timestamp() < min_timestamp) {
        *SAMPLE.lock() = (mr.timestamp(), mr.describe());
        // The reset itself is done by the checker, since it may be heavy when called frequently.
        NEED_RESET.store(true, Ordering::Relaxed);
    }
}

fn start_checker() {
    let checker = thread::Builder::new().name("rollup-cache-reset".to_owned()).spawn(|| {
        loop {
            clock::sleep(CHECK_INTERVAL);
            if NEED_RESET.swap(false, Ordering::Relaxed) {
                let (timestamp, description) = SAMPLE.lock().clone();
                let offset = *CACHE_TIMESTAMP_OFFSET.get();
                let d = (clock::now_secs() * 1000) as i64 - timestamp - offset.as_millis() as i64;
                warnf!(
                    "resetting rollup result cache because the metric {} has a timestamp older than -search.cacheTimestampOffset={} by {:.3}s",
                    description,
                    gofmt::format_duration(offset),
                    d as f64 / 1e3
                );
                reset_rollup_result_cache();
            }
        }
    });
    if let Err(err) = checker {
        panicf!("FATAL: cannot start the rollup result cache reset checker: {}", err);
    }
}
