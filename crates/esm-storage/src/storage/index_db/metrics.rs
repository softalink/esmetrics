//! Metrics of an index.
use std::sync::atomic::Ordering;

use esm_cache::fastcache;
use esm_mergeset::TableMetrics;

use super::IndexDb;
use super::row::{INDEX_BLOCKS_WITH_METRIC_IDS_INCORRECT_ORDER, INDEX_BLOCKS_WITH_METRIC_IDS_PROCESSED};
use crate::storage::tag_filters::{COMPOSITE_FILTER_MISSING_CONVERSIONS, COMPOSITE_FILTER_SUCCESS_CONVERSIONS};

/// Essential metrics for one or more indexes.
#[derive(Clone, Debug, Default)]
pub struct IndexDbMetrics {
    pub tag_filters_to_metric_ids_cache_size: u64,
    pub tag_filters_to_metric_ids_cache_size_bytes: u64,
    pub tag_filters_to_metric_ids_cache_size_max_bytes: u64,
    pub tag_filters_to_metric_ids_cache_requests: u64,
    pub tag_filters_to_metric_ids_cache_misses: u64,
    pub tag_filters_to_metric_ids_cache_resets: u64,

    pub loops_per_date_tag_filter_cache_mode: u64,
    pub loops_per_date_tag_filter_cache_size: u64,
    pub loops_per_date_tag_filter_cache_size_bytes: u64,
    pub loops_per_date_tag_filter_cache_size_max_bytes: u64,
    pub loops_per_date_tag_filter_cache_requests: u64,
    pub loops_per_date_tag_filter_cache_misses: u64,

    pub metric_id_cache_size: u64,
    pub metric_id_cache_size_bytes: u64,
    pub metric_id_cache_syncs_count: u64,
    pub metric_id_cache_rotations_count: u64,

    pub date_metric_id_cache_size: u64,
    pub date_metric_id_cache_size_bytes: u64,
    pub date_metric_id_cache_syncs_count: u64,
    pub date_metric_id_cache_rotations_count: u64,

    /// Used by legacy indexes only.
    pub index_db_ref_count: u64,

    pub date_range_search_calls: u64,
    pub global_search_calls: u64,

    pub missing_tsids_for_metric_id: u64,
    pub missing_metric_names_for_metric_id: u64,

    pub index_blocks_with_metric_ids_processed: u64,
    pub index_blocks_with_metric_ids_incorrect_order: u64,

    pub min_timestamp_for_composite_index: u64,
    pub composite_filter_success_conversions: u64,
    pub composite_filter_missing_conversions: u64,

    pub table_metrics: TableMetrics,
}

impl IndexDb {
    /// Adds the metrics of the index to `m`.
    pub(super) fn add_metrics_to(&self, m: &mut IndexDbMetrics) {
        // Metrics shared by all the indexes.
        m.index_blocks_with_metric_ids_processed = INDEX_BLOCKS_WITH_METRIC_IDS_PROCESSED.load(Ordering::Relaxed);
        m.index_blocks_with_metric_ids_incorrect_order =
            INDEX_BLOCKS_WITH_METRIC_IDS_INCORRECT_ORDER.load(Ordering::Relaxed);
        m.min_timestamp_for_composite_index = self.env.min_timestamp_for_composite_index as u64;
        m.composite_filter_success_conversions = COMPOSITE_FILTER_SUCCESS_CONVERSIONS.load(Ordering::Relaxed);
        m.composite_filter_missing_conversions = COMPOSITE_FILTER_MISSING_CONVERSIONS.load(Ordering::Relaxed);

        // Counters are summed up, while the size is reported only for the most utilized cache of every type.
        let c = &self.tag_filters_to_metric_ids_cache;
        if m.tag_filters_to_metric_ids_cache_requests == 0
            || c.size_bytes() > m.tag_filters_to_metric_ids_cache_size_bytes
        {
            m.tag_filters_to_metric_ids_cache_size = c.len() as u64;
            m.tag_filters_to_metric_ids_cache_size_bytes = c.size_bytes();
            m.tag_filters_to_metric_ids_cache_size_max_bytes = c.size_max_bytes();
        }
        m.tag_filters_to_metric_ids_cache_requests += c.requests();
        m.tag_filters_to_metric_ids_cache_misses += c.misses();
        m.tag_filters_to_metric_ids_cache_resets += c.resets();

        let mut cs = fastcache::Stats::default();
        self.loops_per_date_tag_filter_cache.update_stats(&mut cs);
        if cs.bytes_size > m.loops_per_date_tag_filter_cache_size_bytes {
            m.loops_per_date_tag_filter_cache_mode = u64::from(self.loops_per_date_tag_filter_cache.mode());
            m.loops_per_date_tag_filter_cache_size = cs.entries_count;
            m.loops_per_date_tag_filter_cache_size_bytes = cs.bytes_size;
            m.loops_per_date_tag_filter_cache_size_max_bytes = cs.max_bytes_size;
        }
        m.loops_per_date_tag_filter_cache_requests += cs.get_calls;
        m.loops_per_date_tag_filter_cache_misses += cs.misses;

        let cs = self.metric_id_cache.stats();
        if m.metric_id_cache_size_bytes == 0 || cs.size_bytes > m.metric_id_cache_size_bytes {
            m.metric_id_cache_size = cs.size;
            m.metric_id_cache_size_bytes = cs.size_bytes;
        }
        m.metric_id_cache_syncs_count += cs.syncs_count;
        m.metric_id_cache_rotations_count += cs.rotations_count;

        let cs = self.date_metric_id_cache.stats();
        if m.date_metric_id_cache_size_bytes == 0 || cs.size_bytes > m.date_metric_id_cache_size_bytes {
            m.date_metric_id_cache_size = cs.size;
            m.date_metric_id_cache_size_bytes = cs.size_bytes;
        }
        m.date_metric_id_cache_syncs_count += cs.syncs_count;
        m.date_metric_id_cache_rotations_count += cs.rotations_count;

        m.date_range_search_calls += self.date_range_search_calls.load(Ordering::Relaxed);
        m.global_search_calls += self.global_search_calls.load(Ordering::Relaxed);
        m.missing_tsids_for_metric_id += self.missing_tsids_for_metric_id.load(Ordering::Relaxed);
        m.missing_metric_names_for_metric_id += self.missing_metric_names_for_metric_id.load(Ordering::Relaxed);

        self.tb.update_metrics(&mut m.table_metrics);
    }
}
