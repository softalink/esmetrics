//! Metrics of a storage.
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use esm_cache::fastcache;
use esm_util::uint64set::Set;

use super::Storage;
use crate::storage::block_stream_writer::{TIMESTAMPS_BLOCKS_MERGED, TIMESTAMPS_BYTES_SAVED};
use crate::storage::dedup::DEDUPS_DURING_MERGE;
use crate::storage::metricnamestats::TrackerMetrics;
use crate::storage::metricsmetadata::MetadataStorageMetrics;
use crate::storage::partition::PartitionIndex;
use crate::storage::table::TableMetrics;

#[derive(Default)]
pub(super) struct Counters {
    pub(super) rows_received_total: AtomicU64,
    pub(super) rows_added_total: AtomicU64,

    pub(super) too_small_timestamp_rows: AtomicU64,
    pub(super) too_big_timestamp_rows: AtomicU64,
    pub(super) invalid_raw_metric_names: AtomicU64,

    pub(super) timeseries_repopulated: AtomicU64,
    pub(super) timeseries_pre_created: AtomicU64,
    pub(super) new_timeseries_created: AtomicU64,
    pub(super) slow_row_inserts: AtomicU64,
    pub(super) slow_per_day_index_inserts: AtomicU64,

    pub(super) hourly_series_limit_rows_dropped: AtomicU64,
    pub(super) daily_series_limit_rows_dropped: AtomicU64,
}

/// Essential metrics for a storage.
#[derive(Clone, Debug, Default)]
pub struct Metrics {
    pub rows_received_total: u64,
    pub rows_added_total: u64,
    pub dedups_during_merge: u64,
    pub snapshots_count: u64,

    pub too_small_timestamp_rows: u64,
    pub too_big_timestamp_rows: u64,
    pub invalid_raw_metric_names: u64,

    pub timeseries_repopulated: u64,
    pub timeseries_pre_created: u64,
    pub new_timeseries_created: u64,
    pub slow_row_inserts: u64,
    pub slow_per_day_index_inserts: u64,

    pub hourly_series_limit_rows_dropped: u64,
    pub hourly_series_limit_max_series: u64,
    pub hourly_series_limit_current_series: u64,

    pub daily_series_limit_rows_dropped: u64,
    pub daily_series_limit_max_series: u64,
    pub daily_series_limit_current_series: u64,

    pub timestamps_blocks_merged: u64,
    pub timestamps_bytes_saved: u64,

    pub tsid_cache: CacheMetrics,
    pub metric_id_cache: CacheMetrics,
    pub metric_name_cache: CacheMetrics,

    pub hour_metric_id_cache_size: u64,
    pub hour_metric_id_cache_size_bytes: u64,

    pub next_day_metric_id_cache_size: u64,
    pub next_day_metric_id_cache_size_bytes: u64,

    pub next_retention_seconds: u64,

    pub metric_names_usage_tracker_size: u64,
    pub metric_names_usage_tracker_size_bytes: u64,
    pub metric_names_usage_tracker_size_max_bytes: u64,

    pub metadata_storage_items_current: u64,
    pub metadata_storage_current_size_bytes: u64,
    pub metadata_storage_max_size_bytes: u64,

    pub deleted_metrics_count: u64,

    pub table_metrics: TableMetrics,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct CacheMetrics {
    /// See `MODE_*` constants in `esm_cache::workingsetcache`.
    pub mode: u64,
    pub size: u64,
    pub size_bytes: u64,
    pub size_max_bytes: u64,
    pub requests: u64,
    pub misses: u64,
    pub collisions: u64,
}

impl CacheMetrics {
    fn add(&mut self, mode: u32, cs: &fastcache::Stats) {
        self.mode = u64::from(mode);
        self.size += cs.entries_count;
        self.size_bytes += cs.bytes_size;
        self.size_max_bytes += cs.max_bytes_size;
        self.requests += cs.get_calls;
        self.misses += cs.misses;
        self.collisions += cs.collisions;
    }
}

impl Storage {
    /// Adds the metrics of the storage to `m`.
    pub fn update_metrics(&self, m: &mut Metrics) {
        let c = &self.counters;
        for (dst, src) in [
            (&mut m.rows_received_total, &c.rows_received_total),
            (&mut m.rows_added_total, &c.rows_added_total),
            (&mut m.too_small_timestamp_rows, &c.too_small_timestamp_rows),
            (&mut m.too_big_timestamp_rows, &c.too_big_timestamp_rows),
            (&mut m.invalid_raw_metric_names, &c.invalid_raw_metric_names),
            (&mut m.timeseries_repopulated, &c.timeseries_repopulated),
            (&mut m.timeseries_pre_created, &c.timeseries_pre_created),
            (&mut m.new_timeseries_created, &c.new_timeseries_created),
            (&mut m.slow_row_inserts, &c.slow_row_inserts),
            (&mut m.slow_per_day_index_inserts, &c.slow_per_day_index_inserts),
            // Rows are dropped only if the corresponding limiter is set.
            (&mut m.hourly_series_limit_rows_dropped, &c.hourly_series_limit_rows_dropped),
            (&mut m.daily_series_limit_rows_dropped, &c.daily_series_limit_rows_dropped),
        ] {
            *dst += src.load(Relaxed);
        }
        if let Some(limiter) = &self.hourly_series_limiter {
            m.hourly_series_limit_max_series += limiter.max_items() as u64;
            m.hourly_series_limit_current_series += limiter.current_items() as u64;
        }
        if let Some(limiter) = &self.daily_series_limiter {
            m.daily_series_limit_max_series += limiter.max_items() as u64;
            m.daily_series_limit_current_series += limiter.current_items() as u64;
        }

        // These metrics are shared by all the storages.
        m.dedups_during_merge = DEDUPS_DURING_MERGE.load(Relaxed);
        m.timestamps_blocks_merged = TIMESTAMPS_BLOCKS_MERGED.load(Relaxed);
        m.timestamps_bytes_saved = TIMESTAMPS_BYTES_SAVED.load(Relaxed);

        m.snapshots_count += self.must_list_snapshots().len() as u64;
        self.update_cache_metrics(m);
        m.next_retention_seconds = u64::try_from(self.legacy_next_retention_secs()).unwrap_or(0);

        self.tb.update_metrics(&mut m.table_metrics);
        for db in self.legacy_index_dbs().refs() {
            db.update_metrics(&mut m.table_metrics.total.index_db_metrics);
        }
        m.deleted_metrics_count += self.deleted_metrics_count();
    }

    fn update_cache_metrics(&self, m: &mut Metrics) {
        let mut cs = fastcache::Stats::default();
        self.tsid_cache.update_stats(&mut cs);
        // There is always a single generation of entries, which may occupy the whole cache.
        m.tsid_cache.add(esm_cache::workingsetcache::MODE_WHOLE, &cs);
        for (dst, cache) in [
            (&mut m.metric_id_cache, &self.index_env.metric_id_cache),
            (&mut m.metric_name_cache, &self.index_env.metric_name_cache),
        ] {
            cs.reset();
            cache.update_stats(&mut cs);
            dst.add(cache.mode(), &cs);
        }

        let hm_curr = self.curr_hour_metric_ids();
        let hm_prev = self.prev_hour_metric_ids.read().clone();
        m.hour_metric_id_cache_size += hm_curr.metric_ids.len().max(hm_prev.metric_ids.len()) as u64;
        m.hour_metric_id_cache_size_bytes += hm_curr.metric_ids.size_bytes() + hm_prev.metric_ids.size_bytes();
        let next_day = self.next_day_metric_ids();
        m.next_day_metric_id_cache_size += next_day.metric_ids.len() as u64;
        m.next_day_metric_id_cache_size_bytes += next_day.metric_ids.size_bytes();

        if let Some(tracker) = &self.metrics_tracker {
            let mut tm = TrackerMetrics::default();
            tracker.update_metrics(&mut tm);
            m.metric_names_usage_tracker_size = tm.current_items_count;
            m.metric_names_usage_tracker_size_bytes = tm.current_size_bytes;
            m.metric_names_usage_tracker_size_max_bytes = tm.max_size_bytes;
        }

        let mut mm = MetadataStorageMetrics::default();
        self.metadata_storage.update_metrics(&mut mm);
        m.metadata_storage_items_current = mm.items_current;
        m.metadata_storage_current_size_bytes = mm.current_size_bytes;
        m.metadata_storage_max_size_bytes = mm.max_size_bytes;
    }

    /// Returns the number of deleted series. A series deleted from multiple partitions is counted multiple times.
    fn deleted_metrics_count(&self) -> u64 {
        // The previous legacy index and indexes of partitions store copies of ids deleted from legacy indexes.
        let mut legacy_ids = Set::default();
        self.legacy_index_dbs().iter().for_each(|idb| legacy_ids.union(&idb.deleted_metric_ids()));
        let legacy_count = legacy_ids.len() as u64;
        // Partitions created after the last start don't have the copies.
        let counts = self.tb.deleted_metric_ids_counts();
        legacy_count + counts.iter().map(|count| count.saturating_sub(legacy_count)).sum::<u64>()
    }
}
