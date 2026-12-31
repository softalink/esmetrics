//! The metrics of the storage.
use std::sync::Arc;

use esm_fs::fs;
use esm_runtime::metrics::{write_counter_u64, write_gauge_u64};
use esm_storage::storage::Metrics;
use esm_storage::storage::tag_filters::{
    regexp_cache_max_size_bytes, regexp_cache_misses, regexp_cache_requests, regexp_cache_size,
    regexp_cache_size_bytes, regexp_prefixes_cache_max_size_bytes, regexp_prefixes_cache_misses,
    regexp_prefixes_cache_requests, regexp_prefixes_cache_size, regexp_prefixes_cache_size_bytes,
};

use crate::esstorage::VMStorage;
use crate::flags::{
    MAX_DAILY_SERIES, MAX_HOURLY_SERIES, MIN_FREE_DISK_SPACE_BYTES, TRACK_METRIC_NAMES_STATS, data_path,
};

/// `-1` and too big values of a series limit mean the maximum one; 0 and negative values disable it.
fn series_limit(limit: i64) -> usize {
    let max = i64::from(i32::MAX);
    let limit = if limit == -1 || limit > max { max } else { limit };
    usize::try_from(limit).unwrap_or(0)
}

pub(crate) fn max_hourly_series() -> usize {
    series_limit(*MAX_HOURLY_SERIES.get())
}

pub(crate) fn max_daily_series() -> usize {
    series_limit(*MAX_DAILY_SERIES.get())
}

/// Appends the metrics of the storage in the Prometheus text format.
pub(crate) fn write_storage_metrics(vms: &Arc<VMStorage>, out: &mut String) {
    let _wg = vms.enter();

    let strg = &vms.s;
    let mut m = Metrics::default();
    strg.update_metrics(&mut m);
    let tm = &m.table_metrics.total;
    let last = &m.table_metrics.last_partition;
    let idbm = &tm.index_db_metrics;
    let mt = &idbm.table_metrics;

    let path = data_path();
    let label = format!("{{path={path:?}}}");
    write_gauge_u64(out, &format!("vm_free_disk_space_bytes{label}"), fs::must_get_free_space(path));
    let limit = MIN_FREE_DISK_SPACE_BYTES.get().n as u64;
    write_gauge_u64(out, &format!("vm_free_disk_space_limit_bytes{label}"), limit);
    write_gauge_u64(out, &format!("vm_total_disk_space_bytes{label}"), fs::must_get_total_space(path));
    write_gauge_u64(out, &format!("vm_storage_is_read_only{label}"), u64::from(strg.is_read_only()));

    write_gauge_u64(out, r#"vm_active_merges{type="storage/inmemory"}"#, tm.active_inmemory_merges);
    write_gauge_u64(out, r#"vm_active_merges{type="storage/small"}"#, tm.active_small_merges);
    write_gauge_u64(out, r#"vm_active_merges{type="storage/big"}"#, tm.active_big_merges);
    write_gauge_u64(out, r#"vm_active_merges{type="indexdb/inmemory"}"#, mt.active_inmemory_merges);
    write_gauge_u64(out, r#"vm_active_merges{type="indexdb/file"}"#, mt.active_file_merges);
    write_counter_u64(out, r#"vm_merges_total{type="storage/inmemory"}"#, tm.inmemory_merges_count);
    write_counter_u64(out, r#"vm_merges_total{type="storage/small"}"#, tm.small_merges_count);
    write_counter_u64(out, r#"vm_merges_total{type="storage/big"}"#, tm.big_merges_count);
    write_counter_u64(out, r#"vm_merges_total{type="indexdb/inmemory"}"#, mt.inmemory_merges_count);
    write_counter_u64(out, r#"vm_merges_total{type="indexdb/file"}"#, mt.file_merges_count);
    write_counter_u64(out, r#"vm_rows_merged_total{type="storage/inmemory"}"#, tm.inmemory_rows_merged);
    write_counter_u64(out, r#"vm_rows_merged_total{type="storage/small"}"#, tm.small_rows_merged);
    write_counter_u64(out, r#"vm_rows_merged_total{type="storage/big"}"#, tm.big_rows_merged);
    write_counter_u64(out, r#"vm_rows_merged_total{type="indexdb/inmemory"}"#, mt.inmemory_items_merged);
    write_counter_u64(out, r#"vm_rows_merged_total{type="indexdb/file"}"#, mt.file_items_merged);
    write_counter_u64(out, r#"vm_rows_deleted_total{type="storage/inmemory"}"#, tm.inmemory_rows_deleted);
    write_counter_u64(out, r#"vm_rows_deleted_total{type="storage/small"}"#, tm.small_rows_deleted);
    write_counter_u64(out, r#"vm_rows_deleted_total{type="storage/big"}"#, tm.big_rows_deleted);
    write_gauge_u64(out, r#"vm_part_references{type="storage/inmemory"}"#, tm.inmemory_parts_ref_count);
    write_gauge_u64(out, r#"vm_part_references{type="storage/small"}"#, tm.small_parts_ref_count);
    write_gauge_u64(out, r#"vm_part_references{type="storage/big"}"#, tm.big_parts_ref_count);
    write_gauge_u64(out, r#"vm_partition_references{type="storage"}"#, m.table_metrics.partitions_ref_count);
    write_gauge_u64(out, r#"vm_object_references{type="indexdb"}"#, idbm.index_db_ref_count);
    write_gauge_u64(out, r#"vm_part_references{type="indexdb"}"#, mt.parts_ref_count);
    write_counter_u64(out, "vm_missing_tsids_for_metric_id_total", idbm.missing_tsids_for_metric_id);
    write_counter_u64(
        out,
        "vm_index_blocks_with_metric_ids_processed_total",
        idbm.index_blocks_with_metric_ids_processed,
    );
    write_counter_u64(
        out,
        "vm_index_blocks_with_metric_ids_incorrect_order_total",
        idbm.index_blocks_with_metric_ids_incorrect_order,
    );
    write_gauge_u64(out, "vm_composite_index_min_timestamp", idbm.min_timestamp_for_composite_index / 1000);
    write_counter_u64(out, "vm_composite_filter_success_conversions_total", idbm.composite_filter_success_conversions);
    write_counter_u64(out, "vm_composite_filter_missing_conversions_total", idbm.composite_filter_missing_conversions);
    write_counter_u64(
        out,
        r#"vm_assisted_merges_total{type="indexdb/inmemory"}"#,
        mt.inmemory_parts_limit_reached_count,
    );
    write_counter_u64(out, "vm_indexdb_items_added_total", mt.items_added);
    write_counter_u64(out, "vm_indexdb_items_added_size_bytes_total", mt.items_added_size_bytes);
    write_counter_u64(
        out,
        r#"vm_indexdb_items_dropped_total{reason="too_long_item"}"#,
        mt.too_long_items_dropped_total,
    );
    write_gauge_u64(out, r#"vm_pending_rows{type="storage"}"#, tm.pending_rows);
    write_gauge_u64(out, r#"vm_pending_rows{type="indexdb"}"#, mt.pending_items);
    write_gauge_u64(out, r#"vm_parts{type="storage/inmemory"}"#, tm.inmemory_parts_count);
    write_gauge_u64(out, r#"vm_parts{type="storage/small"}"#, tm.small_parts_count);
    write_gauge_u64(out, r#"vm_parts{type="storage/big"}"#, tm.big_parts_count);
    write_gauge_u64(out, r#"vm_parts{type="indexdb/inmemory"}"#, mt.inmemory_parts_count);
    write_gauge_u64(out, r#"vm_parts{type="indexdb/file"}"#, mt.file_parts_count);
    write_gauge_u64(out, r#"vm_last_partition_parts{type="storage/inmemory"}"#, last.inmemory_parts_count);
    write_gauge_u64(out, r#"vm_last_partition_parts{type="storage/small"}"#, last.small_parts_count);
    write_gauge_u64(out, r#"vm_last_partition_parts{type="storage/big"}"#, last.big_parts_count);
    write_gauge_u64(out, r#"vm_blocks{type="storage/inmemory"}"#, tm.inmemory_blocks_count);
    write_gauge_u64(out, r#"vm_blocks{type="storage/small"}"#, tm.small_blocks_count);
    write_gauge_u64(out, r#"vm_blocks{type="storage/big"}"#, tm.big_blocks_count);
    write_gauge_u64(out, r#"vm_blocks{type="indexdb/inmemory"}"#, mt.inmemory_blocks_count);
    write_gauge_u64(out, r#"vm_blocks{type="indexdb/file"}"#, mt.file_blocks_count);
    write_gauge_u64(out, r#"vm_data_size_bytes{type="storage/inmemory"}"#, tm.inmemory_size_bytes);
    write_gauge_u64(out, r#"vm_data_size_bytes{type="storage/small"}"#, tm.small_size_bytes);
    write_gauge_u64(out, r#"vm_data_size_bytes{type="storage/big"}"#, tm.big_size_bytes);
    write_gauge_u64(out, r#"vm_data_size_bytes{type="storage/metaindex"}"#, tm.metaindex_size_bytes);
    write_gauge_u64(out, r#"vm_data_size_bytes{type="indexdb/inmemory"}"#, mt.inmemory_size_bytes);
    write_gauge_u64(out, r#"vm_data_size_bytes{type="indexdb/file"}"#, mt.file_size_bytes);
    write_gauge_u64(out, r#"vm_data_size_bytes{type="indexdb/metaindex"}"#, mt.metaindex_size_bytes);
    write_counter_u64(out, "vm_rows_received_by_storage_total", m.rows_received_total);
    write_counter_u64(out, "vm_rows_added_to_storage_total", m.rows_added_total);
    write_counter_u64(out, r#"vm_deduplicated_samples_total{type="merge"}"#, m.dedups_during_merge);
    write_gauge_u64(out, "vm_snapshots", m.snapshots_count);
    write_counter_u64(out, r#"vm_rows_ignored_total{reason="big_timestamp"}"#, m.too_big_timestamp_rows);
    write_counter_u64(out, r#"vm_rows_ignored_total{reason="small_timestamp"}"#, m.too_small_timestamp_rows);
    write_counter_u64(out, r#"vm_rows_ignored_total{reason="invalid_raw_metric_name"}"#, m.invalid_raw_metric_names);
    if max_hourly_series() > 0 {
        write_counter_u64(
            out,
            r#"vm_rows_ignored_total{reason="hourly_limit_exceeded"}"#,
            m.hourly_series_limit_rows_dropped,
        );
    }
    if max_daily_series() > 0 {
        write_counter_u64(
            out,
            r#"vm_rows_ignored_total{reason="daily_limit_exceeded"}"#,
            m.daily_series_limit_rows_dropped,
        );
    }
    write_counter_u64(out, "vm_timeseries_repopulated_total", m.timeseries_repopulated);
    write_counter_u64(out, "vm_timeseries_precreated_total", m.timeseries_pre_created);
    write_counter_u64(out, "vm_new_timeseries_created_total", m.new_timeseries_created);
    write_counter_u64(out, "vm_slow_row_inserts_total", m.slow_row_inserts);
    write_counter_u64(out, "vm_slow_per_day_index_inserts_total", m.slow_per_day_index_inserts);
    if max_hourly_series() > 0 {
        write_gauge_u64(out, "vm_hourly_series_limit_current_series", m.hourly_series_limit_current_series);
        write_gauge_u64(out, "vm_hourly_series_limit_max_series", m.hourly_series_limit_max_series);
        write_counter_u64(out, "vm_hourly_series_limit_rows_dropped_total", m.hourly_series_limit_rows_dropped);
    }
    if max_daily_series() > 0 {
        write_gauge_u64(out, "vm_daily_series_limit_current_series", m.daily_series_limit_current_series);
        write_gauge_u64(out, "vm_daily_series_limit_max_series", m.daily_series_limit_max_series);
        write_counter_u64(out, "vm_daily_series_limit_rows_dropped_total", m.daily_series_limit_rows_dropped);
    }
    write_counter_u64(out, "vm_timestamps_blocks_merged_total", m.timestamps_blocks_merged);
    write_counter_u64(out, "vm_timestamps_bytes_saved_total", m.timestamps_bytes_saved);
    write_gauge_u64(out, r#"vm_rows{type="storage/inmemory"}"#, tm.inmemory_rows_count);
    write_gauge_u64(out, r#"vm_rows{type="storage/small"}"#, tm.small_rows_count);
    write_gauge_u64(out, r#"vm_rows{type="storage/big"}"#, tm.big_rows_count);
    write_gauge_u64(out, r#"vm_rows{type="indexdb/inmemory"}"#, mt.inmemory_items_count);
    write_gauge_u64(out, r#"vm_rows{type="indexdb/file"}"#, mt.file_items_count);
    write_counter_u64(out, "vm_date_range_search_calls_total", idbm.date_range_search_calls);
    write_counter_u64(out, "vm_global_search_calls_total", idbm.global_search_calls);
    write_counter_u64(out, "vm_missing_metric_names_for_metric_id_total", idbm.missing_metric_names_for_metric_id);
    write_gauge_u64(out, r#"vm_cache_mode{type="storage/tsid"}"#, m.tsid_cache.mode);
    write_gauge_u64(out, r#"vm_cache_mode{type="storage/metricIDs"}"#, m.metric_id_cache.mode);
    write_gauge_u64(out, r#"vm_cache_mode{type="storage/metricName"}"#, m.metric_name_cache.mode);
    write_gauge_u64(out, r#"vm_cache_mode{type="indexdb/tagFiltersLoops"}"#, idbm.loops_per_date_tag_filter_cache_mode);
    write_gauge_u64(out, r#"vm_cache_entries{type="storage/indexBlocks"}"#, tm.index_blocks_cache_size);
    write_gauge_u64(out, r#"vm_cache_entries{type="storage/tsid"}"#, m.tsid_cache.size);
    write_gauge_u64(out, r#"vm_cache_entries{type="storage/metricIDs"}"#, m.metric_id_cache.size);
    write_gauge_u64(out, r#"vm_cache_entries{type="storage/metricName"}"#, m.metric_name_cache.size);
    write_gauge_u64(out, r#"vm_cache_entries{type="storage/hour_metric_ids"}"#, m.hour_metric_id_cache_size);
    write_gauge_u64(out, r#"vm_cache_entries{type="storage/next_day_metric_ids"}"#, m.next_day_metric_id_cache_size);
    write_gauge_u64(out, r#"vm_cache_entries{type="storage/regexps"}"#, regexp_cache_size() as u64);
    write_gauge_u64(out, r#"vm_cache_entries{type="storage/regexpPrefixes"}"#, regexp_prefixes_cache_size() as u64);
    write_gauge_u64(out, r#"vm_cache_entries{type="indexdb/dataBlocks"}"#, mt.data_blocks_cache_size);
    write_gauge_u64(out, r#"vm_cache_entries{type="indexdb/dataBlocksSparse"}"#, mt.data_blocks_sparse_cache_size);
    write_gauge_u64(out, r#"vm_cache_entries{type="indexdb/indexBlocks"}"#, mt.index_blocks_cache_size);
    write_gauge_u64(out, r#"vm_cache_entries{type="indexdb/metricID"}"#, idbm.metric_id_cache_size);
    write_gauge_u64(out, r#"vm_cache_entries{type="indexdb/date_metricID"}"#, idbm.date_metric_id_cache_size);
    write_gauge_u64(
        out,
        r#"vm_cache_entries{type="indexdb/tagFiltersToMetricIDs"}"#,
        idbm.tag_filters_to_metric_ids_cache_size,
    );
    write_gauge_u64(
        out,
        r#"vm_cache_entries{type="indexdb/tagFiltersLoops"}"#,
        idbm.loops_per_date_tag_filter_cache_size,
    );
    write_gauge_u64(out, r#"vm_cache_size_bytes{type="storage/indexBlocks"}"#, tm.index_blocks_cache_size_bytes);
    write_gauge_u64(out, r#"vm_cache_size_bytes{type="storage/tsid"}"#, m.tsid_cache.size_bytes);
    write_gauge_u64(out, r#"vm_cache_size_bytes{type="storage/metricIDs"}"#, m.metric_id_cache.size_bytes);
    write_gauge_u64(out, r#"vm_cache_size_bytes{type="storage/metricName"}"#, m.metric_name_cache.size_bytes);
    write_gauge_u64(out, r#"vm_cache_size_bytes{type="storage/hour_metric_ids"}"#, m.hour_metric_id_cache_size_bytes);
    write_gauge_u64(
        out,
        r#"vm_cache_size_bytes{type="storage/next_day_metric_ids"}"#,
        m.next_day_metric_id_cache_size_bytes,
    );
    write_gauge_u64(out, r#"vm_cache_size_bytes{type="storage/regexps"}"#, regexp_cache_size_bytes());
    write_gauge_u64(out, r#"vm_cache_size_bytes{type="storage/regexpPrefixes"}"#, regexp_prefixes_cache_size_bytes());
    write_gauge_u64(out, r#"vm_cache_size_bytes{type="indexdb/metricID"}"#, idbm.metric_id_cache_size_bytes);
    write_gauge_u64(out, r#"vm_cache_size_bytes{type="indexdb/date_metricID"}"#, idbm.date_metric_id_cache_size_bytes);
    write_gauge_u64(out, r#"vm_cache_size_bytes{type="indexdb/dataBlocks"}"#, mt.data_blocks_cache_size_bytes);
    write_gauge_u64(
        out,
        r#"vm_cache_size_bytes{type="indexdb/dataBlocksSparse"}"#,
        mt.data_blocks_sparse_cache_size_bytes,
    );
    write_gauge_u64(out, r#"vm_cache_size_bytes{type="indexdb/indexBlocks"}"#, mt.index_blocks_cache_size_bytes);
    write_gauge_u64(
        out,
        r#"vm_cache_size_bytes{type="indexdb/tagFiltersToMetricIDs"}"#,
        idbm.tag_filters_to_metric_ids_cache_size_bytes,
    );
    write_gauge_u64(
        out,
        r#"vm_cache_size_bytes{type="indexdb/tagFiltersLoops"}"#,
        idbm.loops_per_date_tag_filter_cache_size_bytes,
    );
    write_gauge_u64(
        out,
        r#"vm_cache_size_max_bytes{type="storage/indexBlocks"}"#,
        tm.index_blocks_cache_size_max_bytes,
    );
    write_gauge_u64(out, r#"vm_cache_size_max_bytes{type="storage/tsid"}"#, m.tsid_cache.size_max_bytes);
    write_gauge_u64(out, r#"vm_cache_size_max_bytes{type="storage/metricIDs"}"#, m.metric_id_cache.size_max_bytes);
    write_gauge_u64(out, r#"vm_cache_size_max_bytes{type="storage/metricName"}"#, m.metric_name_cache.size_max_bytes);
    write_gauge_u64(out, r#"vm_cache_size_max_bytes{type="storage/regexps"}"#, regexp_cache_max_size_bytes());
    write_gauge_u64(
        out,
        r#"vm_cache_size_max_bytes{type="storage/regexpPrefixes"}"#,
        regexp_prefixes_cache_max_size_bytes(),
    );
    write_gauge_u64(out, r#"vm_cache_size_max_bytes{type="indexdb/dataBlocks"}"#, mt.data_blocks_cache_size_max_bytes);
    write_gauge_u64(
        out,
        r#"vm_cache_size_max_bytes{type="indexdb/dataBlocksSparse"}"#,
        mt.data_blocks_sparse_cache_size_max_bytes,
    );
    write_gauge_u64(
        out,
        r#"vm_cache_size_max_bytes{type="indexdb/indexBlocks"}"#,
        mt.index_blocks_cache_size_max_bytes,
    );
    write_gauge_u64(
        out,
        r#"vm_cache_size_max_bytes{type="indexdb/tagFiltersToMetricIDs"}"#,
        idbm.tag_filters_to_metric_ids_cache_size_max_bytes,
    );
    write_gauge_u64(
        out,
        r#"vm_cache_size_max_bytes{type="indexdb/tagFiltersLoops"}"#,
        idbm.loops_per_date_tag_filter_cache_size_max_bytes,
    );
    write_counter_u64(out, r#"vm_cache_requests_total{type="storage/indexBlocks"}"#, tm.index_blocks_cache_requests);
    write_counter_u64(out, r#"vm_cache_requests_total{type="storage/tsid"}"#, m.tsid_cache.requests);
    write_counter_u64(out, r#"vm_cache_requests_total{type="storage/metricIDs"}"#, m.metric_id_cache.requests);
    write_counter_u64(out, r#"vm_cache_requests_total{type="storage/metricName"}"#, m.metric_name_cache.requests);
    write_counter_u64(out, r#"vm_cache_requests_total{type="storage/regexps"}"#, regexp_cache_requests());
    write_counter_u64(
        out,
        r#"vm_cache_requests_total{type="storage/regexpPrefixes"}"#,
        regexp_prefixes_cache_requests(),
    );
    write_counter_u64(out, r#"vm_cache_requests_total{type="indexdb/dataBlocks"}"#, mt.data_blocks_cache_requests);
    write_counter_u64(
        out,
        r#"vm_cache_requests_total{type="indexdb/dataBlocksSparse"}"#,
        mt.data_blocks_sparse_cache_requests,
    );
    write_counter_u64(out, r#"vm_cache_requests_total{type="indexdb/indexBlocks"}"#, mt.index_blocks_cache_requests);
    write_counter_u64(
        out,
        r#"vm_cache_requests_total{type="indexdb/tagFiltersToMetricIDs"}"#,
        idbm.tag_filters_to_metric_ids_cache_requests,
    );
    write_counter_u64(
        out,
        r#"vm_cache_requests_total{type="indexdb/tagFiltersLoops"}"#,
        idbm.loops_per_date_tag_filter_cache_requests,
    );
    write_counter_u64(out, r#"vm_cache_misses_total{type="storage/indexBlocks"}"#, tm.index_blocks_cache_misses);
    write_counter_u64(out, r#"vm_cache_misses_total{type="storage/tsid"}"#, m.tsid_cache.misses);
    write_counter_u64(out, r#"vm_cache_misses_total{type="storage/metricIDs"}"#, m.metric_id_cache.misses);
    write_counter_u64(out, r#"vm_cache_misses_total{type="storage/metricName"}"#, m.metric_name_cache.misses);
    write_counter_u64(out, r#"vm_cache_misses_total{type="storage/regexps"}"#, regexp_cache_misses());
    write_counter_u64(out, r#"vm_cache_misses_total{type="storage/regexpPrefixes"}"#, regexp_prefixes_cache_misses());
    write_counter_u64(out, r#"vm_cache_misses_total{type="indexdb/dataBlocks"}"#, mt.data_blocks_cache_misses);
    write_counter_u64(
        out,
        r#"vm_cache_misses_total{type="indexdb/dataBlocksSparse"}"#,
        mt.data_blocks_sparse_cache_misses,
    );
    write_counter_u64(out, r#"vm_cache_misses_total{type="indexdb/indexBlocks"}"#, mt.index_blocks_cache_misses);
    write_counter_u64(
        out,
        r#"vm_cache_misses_total{type="indexdb/tagFiltersToMetricIDs"}"#,
        idbm.tag_filters_to_metric_ids_cache_misses,
    );
    write_counter_u64(
        out,
        r#"vm_cache_misses_total{type="indexdb/tagFiltersLoops"}"#,
        idbm.loops_per_date_tag_filter_cache_misses,
    );
    write_counter_u64(
        out,
        r#"vm_cache_resets_total{type="indexdb/tagFiltersToMetricIDs"}"#,
        idbm.tag_filters_to_metric_ids_cache_resets,
    );
    write_counter_u64(out, r#"vm_cache_collisions_total{type="storage/tsid"}"#, m.tsid_cache.collisions);
    write_counter_u64(out, r#"vm_cache_collisions_total{type="storage/metricName"}"#, m.metric_name_cache.collisions);
    write_counter_u64(out, r#"vm_cache_syncs_total{type="indexdb/metricID"}"#, idbm.metric_id_cache_syncs_count);
    write_counter_u64(
        out,
        r#"vm_cache_syncs_total{type="indexdb/date_metricID"}"#,
        idbm.date_metric_id_cache_syncs_count,
    );
    write_counter_u64(
        out,
        r#"vm_cache_rotations_total{type="indexdb/metricID"}"#,
        idbm.metric_id_cache_rotations_count,
    );
    write_counter_u64(
        out,
        r#"vm_cache_rotations_total{type="indexdb/date_metricID"}"#,
        idbm.date_metric_id_cache_rotations_count,
    );
    write_counter_u64(out, r#"vm_deleted_metrics_total{type="indexdb"}"#, m.deleted_metrics_count);
    write_gauge_u64(out, "vm_next_retention_seconds", m.next_retention_seconds);
    if *TRACK_METRIC_NAMES_STATS.get() {
        write_counter_u64(
            out,
            r#"vm_cache_size_bytes{type="storage/metricNamesStatsTracker"}"#,
            m.metric_names_usage_tracker_size_bytes,
        );
        write_counter_u64(
            out,
            r#"vm_cache_size{type="storage/metricNamesStatsTracker"}"#,
            m.metric_names_usage_tracker_size,
        );
        write_counter_u64(
            out,
            r#"vm_cache_size_max_bytes{type="storage/metricNamesStatsTracker"}"#,
            m.metric_names_usage_tracker_size_max_bytes,
        );
    }
    write_gauge_u64(out, "vm_downsampling_partitions_scheduled", tm.scheduled_downsampling_partitions);
    write_gauge_u64(out, "vm_downsampling_partitions_scheduled_size_bytes", tm.scheduled_downsampling_partitions_size);
    write_gauge_u64(out, "vm_search_max_unique_timeseries", vms.max_unique_timeseries_calculated as u64);
    write_gauge_u64(out, "vm_metrics_metadata_storage_items", m.metadata_storage_items_current);
    write_counter_u64(out, "vm_metrics_metadata_storage_size_bytes", m.metadata_storage_current_size_bytes);
    write_counter_u64(out, "vm_metrics_metadata_storage_max_size_bytes", m.metadata_storage_max_size_bytes);
}
