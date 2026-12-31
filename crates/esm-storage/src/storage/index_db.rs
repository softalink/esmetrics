//! The inverted index.
//!
//! It maps tags, metric names and metric ids to each other. The entries are stored in a mergeset.
//! They must be the same as in Go, since both implementations must be able to read data of each other.
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::Result;
use esm_cache::{lrucache, workingsetcache};
use esm_mergeset::Table;
use esm_runtime::memory;
use esm_util::uint64set::Set;
use parking_lot::{Mutex, RwLock};

use super::date_metric_id_cache::DateMetricIdCache;
use super::metric_id_cache::MetricIdCache;
use super::partition::{CancelCheck, IndexArgs, PartitionIndex, data_flush_interval};
use super::quote::quote_bytes;
use super::time::{GLOBAL_INDEX_DATE, GLOBAL_INDEX_TIME_RANGE, MSEC_PER_DAY, TimeRange};
use crate::tenant::Tenant;

mod delete;
mod env;
mod filters;
mod graphite;
mod items;
mod labels;
pub(crate) mod match_name;
mod metric_ids;
mod metrics;
mod per_day;
pub(crate) mod row;
mod search;
mod series;
mod tag_filter;
mod tenants;
mod tsdb_status;

pub use env::IndexDbEnv;
pub(super) use filters::{Filters, Span};
pub use items::generate_tsid;
pub use labels::StringSet;
pub use metrics::IndexDbMetrics;
pub use search::IndexSearch;
pub(super) use search::PooledBuffers;
pub use tsdb_status::{TopHeapEntry, TsdbStatus};

static MAX_TAG_FILTERS_CACHE_SIZE: AtomicUsize = AtomicUsize::new(0);

/// Overrides the default size of the cache for metric ids by tag filters.
pub fn set_tag_filters_cache_size(size: usize) {
    MAX_TAG_FILTERS_CACHE_SIZE.store(size, Ordering::Relaxed);
}

fn get_tag_filters_cache_size() -> u64 {
    match MAX_TAG_FILTERS_CACHE_SIZE.load(Ordering::Relaxed) {
        0 => (memory::allowed() / 32) as u64,
        size => size as u64,
    }
}

/// An index db.
pub struct IndexDb {
    /// Identifies the index. It is used in various caches to know which index contains a metric id.
    id: u64,
    /// Time range covered by the index.
    tr: TimeRange,
    name: String,
    tb: Table,
    env: Arc<IndexDbEnv>,
    /// Whether the index doesn't receive new entries.
    no_register_new_series: bool,

    /// The number of calls for date range searches.
    date_range_search_calls: AtomicU64,
    /// The number of calls for global search.
    global_search_calls: AtomicU64,
    /// The number of missing MetricID -> TSID entries. High rate for this value means corrupted index.
    missing_tsids_for_metric_id: AtomicU64,
    /// The number of missing MetricID -> MetricName entries. High rate may mean corrupted index due to
    /// unclean shutdown. The index must be automatically recovered after that.
    missing_metric_names_for_metric_id: AtomicU64,

    /// The minimum timestamps which are known to be missing in the index. They are used only for legacy indexes, since
    /// these are read-only. Indexes of partitions may receive data with bigger timestamps at any time.
    pub(super) legacy_min_missing_timestamps: Mutex<HashMap<Tenant, i64>>,

    /// Cache for fast TagFilters -> MetricIDs lookup.
    tag_filters_to_metric_ids_cache: Arc<lrucache::Cache<Set>>,
    /// Cache for (date, tag filter) -> loops count, which is used for reducing the amount of work
    /// when matching a set of filters.
    loops_per_date_tag_filter_cache: workingsetcache::Cache,
    /// The metric ids that have been added to the global index. It is used only during the data ingestion.
    ///
    /// The cache isn't populated on startup nor does it store a complete set of ids.
    metric_id_cache: MetricIdCache,
    /// The same for (date, metric id) entries of the per-day index.
    date_metric_id_cache: DateMetricIdCache,

    deleted_metric_ids: RwLock<Arc<Set>>,
    deleted_metric_ids_update_lock: Mutex<()>,
}

impl IndexDb {
    /// Opens the index at `path`, creating it if it doesn't exist.
    pub fn must_open(
        id: u64,
        tr: TimeRange,
        name: &str,
        path: &Path,
        env: Arc<IndexDbEnv>,
        no_register_new_series: bool,
    ) -> Self {
        let tag_filters_cache = Arc::new(lrucache::Cache::new(get_tag_filters_cache_size));
        let flushed_cache = Arc::clone(&tag_filters_cache);
        let tb = Table::must_open(
            path,
            data_flush_interval(),
            Some(Box::new(move || flushed_cache.reset())),
            Duration::ZERO,
            Some(Arc::new(row::merge_tag_to_metric_ids_rows)),
            Arc::clone(&env.is_read_only),
        );
        let db = Self {
            id,
            tr,
            name: name.to_owned(),
            tb,
            env,
            no_register_new_series,
            date_range_search_calls: AtomicU64::new(0),
            global_search_calls: AtomicU64::new(0),
            missing_tsids_for_metric_id: AtomicU64::new(0),
            missing_metric_names_for_metric_id: AtomicU64::new(0),
            legacy_min_missing_timestamps: Mutex::default(),
            tag_filters_to_metric_ids_cache: tag_filters_cache,
            loops_per_date_tag_filter_cache: workingsetcache::Cache::new(memory::allowed() / 128),
            metric_id_cache: MetricIdCache::new(),
            date_metric_id_cache: DateMetricIdCache::new(),
            deleted_metric_ids: RwLock::default(),
            deleted_metric_ids_update_lock: Mutex::new(()),
        };
        db.must_load_deleted_metric_ids();
        db
    }

    /// Returns a function for opening the index of a partition.
    pub fn opener(env: &Arc<IndexDbEnv>) -> impl FnOnce(IndexArgs<'_>) -> Self + use<> {
        let env = Arc::clone(env);
        move |args| Self::must_open(args.id, args.tr, args.name, args.path, env, false)
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn time_range(&self) -> TimeRange {
        self.tr
    }

    pub fn path(&self) -> &Path {
        self.tb.path()
    }

    /// The underlying table, for snapshots of legacy indexes and metrics.
    pub fn table(&self) -> &Table {
        &self.tb
    }

    /// (date, metric id) entries known to be registered in the per-day index.
    pub fn date_metric_id_cache(&self) -> &DateMetricIdCache {
        &self.date_metric_id_cache
    }

    /// Whether the index doesn't receive new entries.
    pub(super) fn is_registration_disabled(&self) -> bool {
        self.no_register_new_series
    }

    /// Checks whether the index might have entries within the given time range.
    ///
    /// Returns the part of the time range it might have entries for, or `None` if there are no such entries.
    pub fn contains_time_range(&self, tenant: Tenant, tr: TimeRange) -> Option<TimeRange> {
        let adjusted = self.clamp_time_range(tr)?;
        // The global index has no dates.
        let is_found = self.env.disable_per_day_index || self.legacy_contains_time_range(tenant, tr);
        is_found.then_some(adjusted)
    }

    /// Like [`Self::contains_time_range`], but doesn't check whether there are entries of a tenant in the index.
    fn clamp_time_range(&self, mut tr: TimeRange) -> Option<TimeRange> {
        if tr.min_timestamp > tr.max_timestamp || !self.tr.overlaps_with(tr) {
            return None;
        }
        if self.env.disable_per_day_index {
            return Some(GLOBAL_INDEX_TIME_RANGE);
        }
        tr.min_timestamp = tr.min_timestamp.max(self.tr.min_timestamp);
        tr.max_timestamp = tr.max_timestamp.min(self.tr.max_timestamp);
        Some(tr)
    }

    /// Checks whether the index might have entries for the given date.
    ///
    /// Returns the date adjusted based on whether per-day index is disabled, or `None` if there are no such entries.
    fn contains_date(&self, tenant: Tenant, date: u64) -> Option<u64> {
        let min_timestamp = (date as i64).saturating_mul(MSEC_PER_DAY);
        let tr = TimeRange { min_timestamp, max_timestamp: min_timestamp.saturating_add(MSEC_PER_DAY - 1) };
        let tr = self.contains_time_range(tenant, tr)?;
        Some(if tr == GLOBAL_INDEX_TIME_RANGE { GLOBAL_INDEX_DATE } else { date })
    }

    /// Adds the operation and the name of the index to the error.
    fn wrap_error(&self, op: &str, e: anyhow::Error) -> anyhow::Error {
        e.context(format!("failed to {op} in indexDB {}", quote_bytes(self.name.as_bytes())))
    }
}

impl PartitionIndex for IndexDb {
    type Metrics = IndexDbMetrics;

    fn deleted_metric_ids(&self) -> Arc<Set> {
        Arc::clone(&self.deleted_metric_ids.read())
    }

    fn notify_read_write_mode(&self) {
        self.tb.notify_read_write_mode();
    }

    fn debug_flush(&self) {
        self.tb.debug_flush();
    }

    fn flush_to_disk(&self) {
        self.tb.flush_to_files();
    }

    fn create_snapshot_at(&self, check_canceled: CancelCheck<'_>, path: &Path) -> Result<()> {
        self.tb.create_snapshot_at(path, check_canceled)
    }

    fn update_metrics(&self, m: &mut IndexDbMetrics) {
        self.add_metrics_to(m);
    }

    /// All the searches must be finished by this time. The caches are freed on drop.
    fn must_close(&self) {
        self.tb.close();
        self.loops_per_date_tag_filter_cache.stop();
    }
}

#[cfg(test)]
pub(super) mod tests;
