//! The storage: data partitions with their indexes, caches and background tasks.
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::Sender;
use esm_cache::workingsetcache;
use esm_fs::fs;
use esm_runtime::{infof, memory, panicf, warnf};
use esm_util::bloomfilter::Limiter;
use esm_util::fasttime;
use esm_util::uint64set::Set;
use parking_lot::{Mutex, RwLock};

use super::filenames::{
    CACHE_DIRNAME, CURR_HOUR_METRIC_IDS_FILENAME, DATA_DIRNAME, INDEXDB_DIRNAME, METADATA_DIRNAME,
    METRIC_ID_CACHE_FILENAME, METRIC_NAME_CACHE_FILENAME, METRIC_NAME_TRACKER_FILENAME, PREV_HOUR_METRIC_IDS_FILENAME,
    RESET_CACHE_ON_STARTUP_FILENAME, SNAPSHOTS_DIRNAME, TSID_CACHE_FILENAME,
};
use super::index_db::{IndexDb, IndexDbEnv};
use super::metricnamestats::Tracker;
use super::metricsmetadata;
use super::partition::{PartitionEnv, PartitionIndex};
use super::table::{Table, TableEnv};
use super::tsid_cache::TsidCache;
use crate::backupnames::RESTORE_IN_PROGRESS_FILENAME;

mod composite_index;
mod hours;
mod insert;
mod legacy;
mod metrics;
mod options;
mod register;
mod schedule;
mod search;
mod snapshot;

pub use hours::{HourMetricIds, NextDayMetricIds};
pub use insert::{ReadOnlyError, RowsInserter, Sample};
pub use legacy::{LegacyIndexDbs, legacy_set_retention_timezone_offset};
pub use metrics::Metrics;
pub use options::{
    OpenOptions, set_free_disk_space_limit, set_metadata_storage_size, set_metric_name_cache_size,
    set_metric_names_stats_cache_size, set_tsid_cache_size,
};
pub(super) use search::IndexRef;

use hours::PendingHourEntries;
use metrics::Counters;
use schedule::Schedule;

const SECS_PER_DAY: u64 = 24 * 3600;

/// A time series database.
///
/// [`Self::must_close`] must be called when it is no longer needed.
pub struct Storage {
    path: PathBuf,
    cache_path: PathBuf,
    retention_msecs: i64,
    future_retention_msecs: i64,
    deny_queries_outside_retention: bool,
    disable_per_day_index: bool,
    /// When to start creating index entries for the next month: the number of seconds before its start.
    ///
    /// This spreads creation of index records in time and reduces resource usage.
    idb_prefill_start_secs: i64,

    /// The lock file for exclusive access to `path`.
    flock: Mutex<Option<File>>,

    counters: Counters,
    /// Whether to log new series.
    log_new_series: AtomicBool,
    /// The unix timestamp until which new series are logged.
    log_new_series_until: AtomicU64,

    /// The indexes which existed before the introduction of per-partition indexes.
    legacy_index_dbs: RwLock<LegacyIndexDbs>,
    /// The unix timestamp of the next rotation of legacy indexes.
    legacy_next_rotation_timestamp: AtomicI64,

    tb: Arc<Table>,
    /// The state shared by all the indexes.
    index_env: Arc<IndexDbEnv>,
    is_read_only: Arc<AtomicBool>,

    /// Limiters for the number of unique series.
    hourly_series_limiter: Option<Limiter>,
    daily_series_limiter: Option<Limiter>,

    /// MetricName -> TSID cache.
    tsid_cache: TsidCache,

    /// Metric ids seen during the current hour.
    curr_hour_metric_ids: RwLock<Arc<HourMetricIds>>,
    /// Metric ids seen during the previous hour.
    prev_hour_metric_ids: RwLock<Arc<HourMetricIds>>,
    /// Metric ids to be added to `curr_hour_metric_ids`.
    pending_hour_entries: Mutex<PendingHourEntries>,
    /// Metric ids registered in the per-day index for the next day.
    ///
    /// This removes CPU usage spikes at 00:00 UTC due to creation of per-day index for active time series.
    /// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/430> for details.
    next_day_metric_ids: RwLock<Arc<NextDayMetricIds>>,
    /// Metric ids to be added to `next_day_metric_ids`.
    pending_next_day_metric_ids: Mutex<Set>,

    /// Prevents from concurrent creation of snapshots, since this may result in snapshots without recently added data,
    /// which may be in the process of flushing to disk by concurrently running snapshot process.
    snapshot_lock: Mutex<()>,

    metrics_tracker: Option<Tracker>,
    metadata_storage: metricsmetadata::Storage,

    schedule: Mutex<Schedule>,
    /// The thread for periodic tasks. It stops when the sender is dropped.
    watcher: Mutex<Option<(Sender<()>, JoinHandle<()>)>>,
}

/// Prevents concurrent threads from saving the same cache.
static SAVE_CACHE_LOCK: Mutex<()> = Mutex::new(());

impl Storage {
    /// Opens the storage at the given path.
    pub fn must_open(path: impl AsRef<Path>, opts: OpenOptions) -> Arc<Self> {
        let path = std::path::absolute(path.as_ref()).unwrap_or_else(|e| {
            panicf!("FATAL: cannot determine absolute path for {:?}: {e}", path.as_ref());
        });
        // Drop dots and trailing slashes.
        let path: PathBuf = path.components().collect();
        let opts = opts.normalize();
        let retention_msecs = opts.retention.as_millis() as i64;
        let cache_path = path.join(CACHE_DIRNAME);

        fs::must_mkdir_if_not_exist(&path);
        reset_cache_if_needed(&cache_path);

        // Protect from concurrent opens.
        let flock = fs::must_create_flock_file(&path);

        // Check whether restore process finished successfully
        let restore_lock = path.join(RESTORE_IN_PROGRESS_FILENAME);
        if fs::is_path_exist(&restore_lock) {
            panicf!("FATAL: incomplete esrestore run; run esrestore again or remove lock file {restore_lock:?}");
        }
        // Pre-create snapshots directory if it is missing.
        fs::must_mkdir_if_not_exist(path.join(SNAPSHOTS_DIRNAME));

        let new_limiter = |max_series, period| (max_series > 0).then(|| Limiter::new(max_series, period));
        let hourly_series_limiter = new_limiter(opts.max_hourly_series, Duration::from_secs(3600));
        let daily_series_limiter = new_limiter(opts.max_daily_series, Duration::from_secs(SECS_PER_DAY));

        // Load caches.
        let tsid_cache = TsidCache::load(&cache_path.join(TSID_CACHE_FILENAME), options::get_tsid_cache_size());
        let load_cache = |name, size| workingsetcache::Cache::load(cache_path.join(name), size);
        let metric_id_cache = load_cache(METRIC_ID_CACHE_FILENAME, memory::allowed() / 16);
        let metric_name_cache = load_cache(METRIC_NAME_CACHE_FILENAME, options::get_metric_name_cache_size());
        let metrics_tracker = opts.track_metric_names_stats.then(|| {
            let size = options::get_metric_names_stats_cache_size() as u64;
            Tracker::must_load_from(&cache_path.join(METRIC_NAME_TRACKER_FILENAME), size)
        });
        if metrics_tracker.as_ref().is_some_and(Tracker::is_empty) {
            // The tracker registers metric names during ingestion only at the cache miss in order to not
            // decrease the performance.
            infof!("resetting tsidCache in order to properly track metric name usage stats");
            tsid_cache.reset();
        }
        let metadata_storage = metricsmetadata::Storage::new(options::get_metadata_storage_size());

        // Load metadata
        let metadata_dir = path.join(METADATA_DIRNAME);
        let legacy_index_path = path.join(INDEXDB_DIRNAME);
        let is_empty_db = !fs::is_path_exist(&legacy_index_path);
        fs::must_mkdir_if_not_exist(&metadata_dir);
        let min_timestamp_for_composite_index = composite_index::must_get_min_timestamp(&metadata_dir, is_empty_db);

        // Check for free disk space before opening the table to prevent unexpected part merges.
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/4023
        let is_read_only = Arc::new(AtomicBool::new(options::is_free_disk_space_low(&path)));
        let index_env = Arc::new(IndexDbEnv::new(
            opts.disable_per_day_index,
            min_timestamp_for_composite_index,
            Arc::clone(&is_read_only),
            metric_id_cache,
            metric_name_cache,
        ));

        let legacy_index_dbs = LegacyIndexDbs::must_open(&legacy_index_path, &index_env);
        let legacy_next_rotation_timestamp =
            legacy::next_retention_deadline_secs(fasttime::unix_timestamp() as i64, retention_msecs / 1000);

        // Load data
        let tb = Table::must_open(
            &path.join(DATA_DIRNAME),
            TableEnv {
                future_retention_msecs: opts.future_retention.as_millis() as i64,
                max_backfill_age_msecs: opts.max_backfill_age.as_millis() as i64,
                partition: Arc::new(PartitionEnv { retention_msecs, is_read_only: Arc::clone(&is_read_only) }),
                index: Arc::clone(&index_env),
            },
        );
        legacy_index_dbs.propagate_deleted_metric_ids(&tb);

        // Load metric ids after the table is opened, since they require indexes of partitions.
        let hour = fasttime::unix_hour();
        let load_hour = |hour, name| RwLock::new(Arc::new(HourMetricIds::must_load(&tb, hour, &cache_path.join(name))));
        let curr_hour_metric_ids = load_hour(hour, CURR_HOUR_METRIC_IDS_FILENAME);
        let prev_hour_metric_ids = load_hour(hour - 1, PREV_HOUR_METRIC_IDS_FILENAME);
        let next_day = NextDayMetricIds::must_load(&tb, fasttime::unix_timestamp(), &cache_path);

        let s = Arc::new(Self {
            cache_path,
            retention_msecs,
            future_retention_msecs: opts.future_retention.as_millis() as i64,
            deny_queries_outside_retention: opts.deny_queries_outside_retention,
            disable_per_day_index: opts.disable_per_day_index,
            idb_prefill_start_secs: opts.idb_prefill_start.as_secs() as i64,
            flock: Mutex::new(Some(flock)),
            counters: Counters::default(),
            log_new_series: AtomicBool::new(opts.log_new_series),
            log_new_series_until: AtomicU64::new(0),
            legacy_index_dbs: RwLock::new(legacy_index_dbs),
            legacy_next_rotation_timestamp: AtomicI64::new(legacy_next_rotation_timestamp),
            tb,
            index_env,
            is_read_only,
            hourly_series_limiter,
            daily_series_limiter,
            tsid_cache,
            curr_hour_metric_ids,
            prev_hour_metric_ids,
            pending_hour_entries: Mutex::default(),
            next_day_metric_ids: RwLock::new(Arc::new(next_day)),
            pending_next_day_metric_ids: Mutex::default(),
            snapshot_lock: Mutex::new(()),
            metrics_tracker,
            metadata_storage,
            schedule: Mutex::new(Schedule::new()),
            watcher: Mutex::default(),
            path,
        });
        s.update_read_only_mode();
        s.start_watcher();
        s
    }

    /// Closes the storage. It is expected that the storage is no longer used by this time.
    pub fn must_close(&self) {
        if let Some((stop, watcher)) = self.watcher.lock().take() {
            drop(stop);
            if watcher.join().is_err() {
                panicf!("BUG: the storage watcher panicked");
            }
        }
        self.update_curr_hour_metric_ids(fasttime::unix_hour());
        self.update_next_day_metric_ids(fasttime::unix_timestamp());

        self.tb.must_close();
        std::mem::take(&mut *self.legacy_index_dbs.write()).must_close();

        // Save caches.
        self.save_tsid_cache();
        for (cache, name) in [
            (&self.index_env.metric_id_cache, METRIC_ID_CACHE_FILENAME),
            (&self.index_env.metric_name_cache, METRIC_NAME_CACHE_FILENAME),
        ] {
            let guard = SAVE_CACHE_LOCK.lock();
            cache.must_save(self.cache_path.join(name));
            drop(guard);
            cache.stop();
        }
        self.curr_hour_metric_ids.read().must_save(&self.cache_path.join(CURR_HOUR_METRIC_IDS_FILENAME));
        self.prev_hour_metric_ids.read().must_save(&self.cache_path.join(PREV_HOUR_METRIC_IDS_FILENAME));
        self.next_day_metric_ids.read().must_save(&self.cache_path);
        if let Some(tracker) = &self.metrics_tracker {
            tracker.must_close();
        }

        // Release lock file.
        self.flock.lock().take();
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn table(&self) -> &Table {
        &self.tb
    }

    pub(super) fn retention_msecs(&self) -> i64 {
        self.retention_msecs
    }

    pub(super) fn metrics_tracker(&self) -> Option<&Tracker> {
        self.metrics_tracker.as_ref()
    }

    /// Returns true if the storage is in read-only mode.
    pub fn is_read_only(&self) -> bool {
        self.is_read_only.load(Ordering::Relaxed)
    }

    /// Makes sure all the recently added data is visible to search.
    ///
    /// This function doesn't store all the in-memory data to disk - it just converts recently added items to searchable
    /// parts, which can be stored either in memory (if they are quite small) or to persistent disk.
    ///
    /// This function is for debugging and testing purposes only, since it may slow down data ingestion
    /// when used frequently.
    pub fn debug_flush(&self) {
        self.tb.debug_flush();
        // Legacy indexes do not accept new entries but they continue to accept deletes.
        self.legacy_index_dbs().iter().for_each(IndexDb::debug_flush);
        self.update_curr_hour_metric_ids(fasttime::unix_hour());
    }

    /// Switches between read-only and read-write mode depending on the free disk space.
    fn update_read_only_mode(&self) {
        let free_space = fs::must_get_free_space(&self.path);
        let limit = options::free_disk_space_limit();
        let is_read_only = free_space < limit;
        if self.is_read_only.load(Ordering::Relaxed) == is_read_only {
            return;
        }
        self.is_read_only.store(is_read_only, Ordering::Relaxed);
        if is_read_only {
            warnf!(
                "switching the storage at {} to read-only mode, since it has less than -storage.minFreeDiskSpaceBytes={} of free space: {} bytes left",
                self.path.display(),
                limit,
                free_space
            );
            return;
        }
        self.notify_read_write_mode();
        warnf!(
            "switching the storage at {} to read-write mode, since it has more than -storage.minFreeDiskSpaceBytes={} of free space: {} bytes left",
            self.path.display(),
            limit,
            free_space
        );
    }

    fn notify_read_write_mode(&self) {
        self.tb.notify_read_write_mode();
        self.legacy_index_dbs().iter().for_each(IndexDb::notify_read_write_mode);
    }

    fn save_tsid_cache(&self) {
        let _guard = SAVE_CACHE_LOCK.lock();
        self.tsid_cache.must_save(&self.cache_path.join(TSID_CACHE_FILENAME));
    }

    /// Resets the cache and then stores it on disk in order to prevent from inconsistent behaviour after possible
    /// unclean shutdown. See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/1347>
    #[doc(hidden)]
    pub fn reset_and_save_tsid_cache(&self) {
        self.tsid_cache.reset();
        self.save_tsid_cache();
    }

    /// Sets the unix timestamp until which new series will be logged.
    pub fn set_log_new_series_until(&self, t: u64) {
        self.log_new_series_until.store(t, Ordering::Relaxed);
    }

    /// Merges parts in the partitions with names starting from the given prefix.
    ///
    /// Partitions are merged sequentially in order to reduce load on the system.
    pub fn force_merge_partitions(&self, partition_name_prefix: &str) -> anyhow::Result<()> {
        self.tb.force_merge_partitions(partition_name_prefix)
    }
}

/// Removes the contents of the cache directory if it contains a special file.
///
/// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/1447> for details.
fn reset_cache_if_needed(cache_path: &Path) {
    if !fs::is_path_exist(cache_path.join(RESET_CACHE_ON_STARTUP_FILENAME)) {
        return;
    }
    infof!(
        "removing cache directory at {:?}, since it contains `{}` file...",
        cache_path,
        RESET_CACHE_ON_STARTUP_FILENAME
    );
    // Do not remove the directory itself, since it may be mounted to a separate filesystem.
    fs::must_remove_dir_contents(cache_path);
    infof!("cache directory at {:?} has been successfully removed", cache_path);
}

#[cfg(test)]
pub(super) mod tests;
