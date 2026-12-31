//! Configuration of a storage.
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use esm_fs::fs;
use esm_runtime::memory;

#[cfg(test)]
const DAY: Duration = Duration::from_secs(24 * 3600);
const RETENTION_MAX: Duration = Duration::from_secs(100 * 12 * 31 * 24 * 3600);
const MIN_FUTURE_RETENTION: Duration = Duration::from_secs(2 * 24 * 3600);
const DEFAULT_IDB_PREFILL_START: Duration = Duration::from_secs(3600);

/// Optional args for [`Storage::must_open`](super::Storage::must_open). Zero values mean defaults.
#[derive(Clone, Debug, Default)]
pub struct OpenOptions {
    /// The maximum one is used by default.
    pub retention: Duration,
    /// It is at least 2 days.
    pub future_retention: Duration,
    /// Samples older than this are rejected. It equals to `retention` by default.
    pub max_backfill_age: Duration,
    pub deny_queries_outside_retention: bool,
    pub max_hourly_series: usize,
    pub max_daily_series: usize,
    pub disable_per_day_index: bool,
    pub track_metric_names_stats: bool,
    /// The time before the end of the month for starting pre-filling the index for the next month. 1 hour by default.
    pub idb_prefill_start: Duration,
    pub log_new_series: bool,
}

impl OpenOptions {
    /// Replaces zero and invalid values with defaults.
    pub(super) fn normalize(mut self) -> Self {
        if self.retention.is_zero() || self.retention > RETENTION_MAX {
            self.retention = RETENTION_MAX;
        }
        self.future_retention = self.future_retention.max(MIN_FUTURE_RETENTION);
        if self.max_backfill_age.is_zero() || self.max_backfill_age > self.retention {
            self.max_backfill_age = self.retention;
        }
        if self.idb_prefill_start.is_zero() {
            self.idb_prefill_start = DEFAULT_IDB_PREFILL_START;
        }
        self
    }
}

macro_rules! cache_size {
    ($name:ident, $setter:ident, $getter:ident, $doc:literal, $default:expr) => {
        static $name: AtomicUsize = AtomicUsize::new(0);

        #[doc = $doc]
        #[doc = "\n\nIt must be called before opening the storage. Zero means the default size."]
        pub fn $setter(size: usize) {
            $name.store(size, Ordering::Relaxed);
        }

        pub(super) fn $getter() -> usize {
            match $name.load(Ordering::Relaxed) {
                0 => $default,
                size => size,
            }
        }
    };
}

cache_size!(
    MAX_TSID_CACHE_SIZE,
    set_tsid_cache_size,
    get_tsid_cache_size,
    "Overrides the default size of `storage/tsid` cache.",
    (memory::allowed() as f64 * 0.37) as usize
);
cache_size!(
    MAX_METRIC_NAME_CACHE_SIZE,
    set_metric_name_cache_size,
    get_metric_name_cache_size,
    "Overrides the default size of `storage/metricName` cache.",
    memory::allowed() / 10
);
cache_size!(
    MAX_METRIC_NAMES_STATS_CACHE_SIZE,
    set_metric_names_stats_cache_size,
    get_metric_names_stats_cache_size,
    "Overrides the default size of `storage/metricNamesStatsTracker`.",
    memory::allowed() / 100
);
cache_size!(
    MAX_METADATA_STORAGE_SIZE,
    set_metadata_storage_size,
    get_metadata_storage_size,
    "Overrides the default size of the metadata store.",
    memory::allowed() / 100
);

static FREE_DISK_SPACE_LIMIT_BYTES: AtomicU64 = AtomicU64::new(0);

/// Sets the minimum free disk space at the storage path, below which the storage switches to read-only mode.
///
/// The function must be called before opening the storage.
pub fn set_free_disk_space_limit(bytes: u64) {
    FREE_DISK_SPACE_LIMIT_BYTES.store(bytes, Ordering::Relaxed);
}

pub(super) fn free_disk_space_limit() -> u64 {
    FREE_DISK_SPACE_LIMIT_BYTES.load(Ordering::Relaxed)
}

pub(super) fn is_free_disk_space_low(path: &Path) -> bool {
    fs::must_get_free_space(path) < free_disk_space_limit()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize() {
        let opts = OpenOptions::default().normalize();
        assert_eq!((opts.retention, opts.max_backfill_age), (RETENTION_MAX, RETENTION_MAX));
        assert_eq!((opts.future_retention, opts.idb_prefill_start), (2 * DAY, DAY / 24));

        let opts = OpenOptions {
            retention: 10 * DAY,
            max_backfill_age: 11 * DAY,
            future_retention: 3 * DAY,
            idb_prefill_start: DAY,
            ..OpenOptions::default()
        };
        let opts = opts.normalize();
        assert_eq!((opts.retention, opts.max_backfill_age), (10 * DAY, 10 * DAY));
        assert_eq!((opts.future_retention, opts.idb_prefill_start), (3 * DAY, DAY));
    }
}
