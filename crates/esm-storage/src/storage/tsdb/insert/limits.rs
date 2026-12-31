//! Limits on the number of unique series.
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

use esm_runtime::{clock, warnf};
use esm_util::bloomfilter::Limiter;
use xxhash_rust::xxh64::xxh64;

use crate::storage::metric_row::user_readable_metric_name;
use crate::storage::tsdb::Storage;

impl Storage {
    /// Returns false if the series with the given raw name exceeds the limits on the number of unique series.
    pub(in crate::storage::tsdb) fn register_series_cardinality<'a>(
        &self,
        get_name: impl FnOnce() -> &'a [u8],
    ) -> bool {
        if self.hourly_series_limiter.is_none() && self.daily_series_limiter.is_none() {
            return true;
        }
        let name = get_name();
        let h = xxh64(name, 0);
        let c = &self.counters;
        let is_allowed = |limiter: &Option<Limiter>, rows_dropped: &AtomicU64, flag_name| {
            let Some(limiter) = limiter.as_ref().filter(|limiter| !limiter.add(h)) else { return true };
            rows_dropped.fetch_add(1, Ordering::Relaxed);
            log_skipped_series(name, flag_name, limiter.max_items());
            false
        };
        is_allowed(&self.hourly_series_limiter, &c.hourly_series_limit_rows_dropped, "-storage.maxHourlySeries")
            && is_allowed(&self.daily_series_limiter, &c.daily_series_limit_rows_dropped, "-storage.maxDailySeries")
    }
}

/// Logs a skipped series at most once per 5 seconds.
fn log_skipped_series(metric_name_raw: &[u8], flag_name: &str, flag_value: usize) {
    const INTERVAL_NANOS: i64 = 5_000_000_000;
    static NEXT_LOG_TIME: AtomicI64 = AtomicI64::new(0);
    let now = clock::monotonic_nanos();
    let next = NEXT_LOG_TIME.load(Ordering::Relaxed);
    if now >= next
        && NEXT_LOG_TIME.compare_exchange(next, now + INTERVAL_NANOS, Ordering::Relaxed, Ordering::Relaxed).is_ok()
    {
        let name = user_readable_metric_name(metric_name_raw);
        warnf!("skip series {} because {}={} reached", name, flag_name, flag_value);
    }
}
