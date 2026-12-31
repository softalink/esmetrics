//! Registration of series without samples.
use std::sync::atomic::Ordering;

use esm_runtime::querytracer::Tracer;
use esm_runtime::warnf;

use super::Storage;
use super::insert::SearchedPartition;
use crate::storage::index_db::{Span, generate_tsid};
use crate::storage::metric_name::MetricName;
use crate::storage::metric_row::{MetricRow, split_metric_name_raw, user_readable_metric_name};
use crate::storage::partition::PartitionIndex;
use crate::storage::quote::quote_bytes;
use crate::storage::time::{MAX_UNIX_MILLI, MIN_UNIX_MILLI, MSEC_PER_DAY};
use crate::storage::tsid_cache;

/// The same bounds limit the timestamps of ingested samples, see `Table::get_min_max_ingestion_timestamps`.
fn is_supported(mr: &MetricRow) -> bool {
    (MIN_UNIX_MILLI..=MAX_UNIX_MILLI).contains(&mr.timestamp)
}

impl Storage {
    /// Registers all the metric names from `mrs` in the index, so they can be queried later.
    ///
    /// The timestamp is used for registering the metric name at the given day. The value is ignored.
    ///
    /// As in Go, the retention isn't checked. Unlike in Go, timestamps which are never allowed for samples are skipped:
    /// partitions for them can't always be created, and Go panics on a part of them.
    pub fn register_metric_names(&self, qt: &Tracer, mrs: &[MetricRow]) {
        let _qt = Span::new(qt, format_args!("registering {} series", mrs.len()));
        let (mut new_series_count, mut repopulated_count) = (0, 0);
        let mut first_warn = None;
        // Process rows from the same partition with a single search in its index.
        let mut mrs = mrs;
        while let Some(first) = mrs.first() {
            if !is_supported(first) {
                let ignored = if first.timestamp < MIN_UNIX_MILLI {
                    &self.counters.too_small_timestamp_rows
                } else {
                    &self.counters.too_big_timestamp_rows
                };
                ignored.fetch_add(1, Ordering::Relaxed);
                first_warn.get_or_insert_with(|| {
                    format!(
                        "timestamp {} is outside the supported range [{MIN_UNIX_MILLI}..{MAX_UNIX_MILLI}]; metricName: {}",
                        first.timestamp,
                        user_readable_metric_name(&first.metric_name_raw)
                    )
                });
                mrs = &mrs[1..];
                continue;
            }
            let ptw = self.tb.must_get_partition(first.timestamp);
            let n = mrs.iter().take_while(|mr| is_supported(mr) && ptw.pt().has_timestamp(mr.timestamp)).count();
            let (partition_rows, tail) = mrs.split_at(n);
            mrs = tail;

            let deleted_metric_ids = ptw.idb().deleted_metric_ids();
            let mut pt = SearchedPartition::new(ptw);
            let mut mn = MetricName::default();
            let mut metric_name = Vec::new();
            for mr in partition_rows {
                let name = &mr.metric_name_raw[..];
                if !self.register_series_cardinality(|| name) {
                    // Skip row, since it exceeds cardinality limit
                    continue;
                }
                let date = mr.timestamp as u64 / MSEC_PER_DAY as u64;
                let (labels, metric_group) = split_metric_name_raw(name);
                let h = tsid_cache::hash(labels);
                let cached = self.tsid_cache.get(h, labels, metric_group, |series| series.tsid);
                let cached = cached.filter(|tsid| !deleted_metric_ids.has(tsid.metric_id));
                if let Some(tsid) = cached
                    && pt.with_search(tsid.tenant, |is| is.has_series(date, tsid.metric_id))
                {
                    // Fast path - the series is already registered.
                    continue;
                }

                if let Err(e) = mn.unmarshal_raw(name) {
                    // This guarantees that invalid rows don't prevent from adding valid rows into the storage.
                    first_warn
                        .get_or_insert_with(|| format!("cannot unmarshal MetricNameRaw {}: {e:#}", quote_bytes(name)));
                    self.counters.invalid_raw_metric_names.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                mn.sort_tags();
                metric_name.clear();
                mn.marshal(&mut metric_name);
                if let Some(tsid) = cached {
                    // Only the enabled index is updated.
                    pt.ptw.idb().create_all_indexes(date, &tsid, &metric_name);
                    repopulated_count += 1;
                    continue;
                }

                // Slow path - search for the series in the index, and create it if it isn't found.
                let found = pt.with_search(mn.tenant, |is| is.get_tsid_by_metric_name(&metric_name, date));
                let tsid = found.unwrap_or_else(|| {
                    let tsid = generate_tsid(&mn);
                    pt.ptw.idb().create_all_indexes(date, &tsid, &metric_name);
                    new_series_count += 1;
                    tsid
                });
                self.tsid_cache.set(h, labels, metric_group, tsid);
            }
        }
        self.counters.new_timeseries_created.fetch_add(new_series_count, Ordering::Relaxed);
        self.counters.timeseries_repopulated.fetch_add(repopulated_count, Ordering::Relaxed);

        // There is no need in pre-filling the index for the next month, since this function is rarely called.

        if let Some(warn) = first_warn {
            warnf!("cannot create some metrics: {}", warn);
        }
    }
}
