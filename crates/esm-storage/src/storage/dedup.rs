//! De-duplication of samples, which are closer to each other than the configured interval.
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::time::Duration;

use esm_encoding::decimal;

/// The number of samples dropped by deduplication during merges.
pub static DEDUPS_DURING_MERGE: AtomicU64 = AtomicU64::new(0);

static GLOBAL_DEDUP_INTERVAL: AtomicI64 = AtomicI64::new(0);

/// Sets the deduplication interval, which is applied to raw samples during data ingestion and querying.
///
/// De-duplication is disabled if `dedup_interval` is zero.
///
/// This function must be called before initializing the storage.
pub fn set_dedup_interval(dedup_interval: Duration) {
    let msecs = i64::try_from(dedup_interval.as_millis()).unwrap_or(i64::MAX);
    GLOBAL_DEDUP_INTERVAL.store(msecs, Ordering::Relaxed);
}

/// Returns the dedup interval in milliseconds, which has been set via [`set_dedup_interval`].
pub fn get_dedup_interval() -> i64 {
    GLOBAL_DEDUP_INTERVAL.load(Ordering::Relaxed)
}

pub(super) fn is_dedup_enabled() -> bool {
    get_dedup_interval() > 0
}

pub(super) trait Value: Copy + PartialOrd {
    fn is_stale_nan(self) -> bool;
}

impl Value for f64 {
    fn is_stale_nan(self) -> bool {
        decimal::is_stale_nan(self)
    }
}

impl Value for i64 {
    fn is_stale_nan(self) -> bool {
        decimal::is_stale_nan_int64(self)
    }
}

/// Removes samples if they are closer to each other than `dedup_interval` in milliseconds.
///
/// Moves the remaining samples to the beginning of `timestamps` and `values`, and returns their number.
pub fn deduplicate_samples(timestamps: &mut [i64], values: &mut [f64], dedup_interval: i64) -> usize {
    deduplicate(timestamps, values, dedup_interval)
}

/// Implements [`deduplicate_samples`]. It is used with decimal values during merges.
pub(super) fn deduplicate<V: Value>(timestamps: &mut [i64], values: &mut [V], dedup_interval: i64) -> usize {
    if !needs_dedup(timestamps, dedup_interval) {
        // Fast path - nothing to deduplicate
        return timestamps.len();
    }
    let mut ts_next = next_boundary(timestamps[0], dedup_interval);
    let mut n = 0;
    for i in 1..timestamps.len() {
        let ts = timestamps[i];
        if ts <= ts_next {
            continue;
        }
        (timestamps[n], values[n]) = choose_sample(timestamps, values, i - 1);
        n += 1;
        ts_next += dedup_interval;
        if ts_next < ts {
            ts_next = next_boundary(ts, dedup_interval);
        }
    }
    (timestamps[n], values[n]) = choose_sample(timestamps, values, timestamps.len() - 1);
    n + 1
}

/// De-duplicates decimal values with the interval set via [`set_dedup_interval`].
pub(super) fn deduplicate_during_merge(timestamps: &mut [i64], values: &mut [i64]) -> usize {
    let n = deduplicate(timestamps, values, get_dedup_interval());
    DEDUPS_DURING_MERGE.fetch_add((timestamps.len() - n) as u64, Ordering::Relaxed);
    n
}

/// Returns the last timestamp of the dedup interval, which `ts` belongs to.
fn next_boundary(ts: i64, dedup_interval: i64) -> i64 {
    let ts_next = ts + dedup_interval - 1;
    ts_next - ts_next % dedup_interval
}

/// Returns the sample `j` with the maximum value among the preceding samples with the same timestamp.
///
/// Stale NaNs are chosen only if there are no other values.
/// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/3333>
/// and <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/10196>
fn choose_sample<V: Value>(timestamps: &[i64], values: &[V], mut j: usize) -> (i64, V) {
    let ts = timestamps[j];
    let mut v = values[j];
    while j > 0 && timestamps[j - 1] == ts {
        j -= 1;
        if !values[j].is_stale_nan() && (v.is_stale_nan() || values[j] > v) {
            v = values[j];
        }
    }
    (ts, v)
}

pub(super) fn needs_dedup(timestamps: &[i64], dedup_interval: i64) -> bool {
    if timestamps.len() < 2 || dedup_interval <= 0 {
        return false;
    }
    let mut ts_next = next_boundary(timestamps[0], dedup_interval);
    for &ts in &timestamps[1..] {
        if ts <= ts_next {
            return true;
        }
        ts_next += dedup_interval;
        if ts_next < ts {
            ts_next = next_boundary(ts, dedup_interval);
        }
    }
    false
}

#[cfg(test)]
mod tests;
