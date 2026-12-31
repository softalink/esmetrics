//! Search in the indexes of all the partitions and in legacy indexes.
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::{Result, bail};
use esm_runtime::querytracer::Tracer;
use esm_runtime::{cgroup, clock, gofmt};
use parking_lot::Mutex;

use super::Storage;
use crate::parallel;
use crate::storage::index_db::{Filters, IndexDb, Span, StringSet, TsdbStatus};
use crate::storage::index_db_legacy::LegacyIndexDb;
use crate::storage::metric_name_search::MetricNameSearch;
use crate::storage::metricnamestats::StatsResult;
use crate::storage::metricsmetadata;
use crate::storage::partition::CancelCheck;
use crate::storage::quote::quote_bytes;
use crate::storage::table::PartitionRef;
use crate::storage::tag_filters::{TagFilters, check_tenant, tenant_of};
use crate::storage::time::{MIN_UNIX_MILLI, MSEC_PER_DAY, TimeRange, date_to_string};
use crate::storage::tsid::{Tsid, merge_sorted_tsids};
use crate::tenant::Tenant;
use esm_util::uint64set::Set;

/// A reference to an open index.
pub(in crate::storage) enum IndexRef {
    Partition(PartitionRef),
    Legacy(Arc<LegacyIndexDb>),
}

impl AsRef<IndexDb> for IndexRef {
    fn as_ref(&self) -> &IndexDb {
        match self {
            Self::Partition(ptw) => ptw.idb(),
            Self::Legacy(db) => db.idb(),
        }
    }
}

impl Storage {
    /// Performs `search` in all the indexes that overlap with the given time range and in legacy indexes concurrently.
    ///
    /// Returns the results of individual searches.
    #[doc(hidden)]
    pub fn search_index_dbs<T: Send>(
        &self,
        qt: &Tracer,
        mut tr: TimeRange,
        search: impl Fn(&Tracer, &IndexDb, TimeRange) -> Result<T> + Sync,
    ) -> Result<Vec<T>> {
        let qt = Span::new(qt, format_args!("search indexDBs: timeRange={tr}"));
        tr.min_timestamp = tr.min_timestamp.max(MIN_UNIX_MILLI);
        if tr.max_timestamp < tr.min_timestamp {
            return Ok(Vec::new());
        }

        let mut idbs: Vec<_> =
            self.tb.get_partitions(tr).into_iter().map(|ptw| (IndexRef::Partition(ptw), "pt")).collect();
        let legacy = self.legacy_index_dbs();
        for db in legacy.refs() {
            let kind = if legacy.prev().is_some_and(|prev| std::ptr::eq(prev, db.idb())) {
                "legacy_prev"
            } else {
                "legacy_curr"
            };
            idbs.push((IndexRef::Legacy(Arc::clone(db)), kind));
        }
        let search = |qt: &Tracer, (idb, kind): &(IndexRef, &str)| {
            let idb = idb.as_ref();
            let qt = Span::new(qt, format_args!("search indexDB {} ({kind}): timeRange={tr}", idb.name()));
            search(&qt, idb, tr)
        };
        match &idbs[..] {
            [] => {
                qt.printf(format_args!("no indexDBs found"));
                Ok(Vec::new())
            }
            // It is faster to process one index without starting threads.
            [idb] => Ok(vec![search(&qt, idb)?]),
            _ => {
                let qt = Span::new(&qt, format_args!("search {} indexDBs in parallel", idbs.len()));
                let results: Vec<_> = idbs.iter().map(|_| Mutex::new(None)).collect();
                let next = AtomicUsize::new(0);
                parallel::run(idbs.len().min(cgroup::available_cpus()) - 1, || {
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(idb) = idbs.get(i) else { return };
                        *results[i].lock() = Some(search(&qt, idb));
                    }
                });
                results.into_iter().filter_map(Mutex::into_inner).collect()
            }
        }
    }

    /// Unions sets of strings returned by `search` for individual indexes.
    ///
    /// The result is truncated to `max_results` strings. It isn't sorted.
    fn search_strings(
        &self,
        qt: &Tracer,
        tr: TimeRange,
        max_results: usize,
        search: impl Fn(&Tracer, &IndexDb, TimeRange) -> Result<StringSet> + Sync,
    ) -> Result<Vec<Vec<u8>>> {
        let mut sets = self.search_index_dbs(qt, tr, search)?.into_iter();
        let mut all = sets.next().unwrap_or_default();
        for set in sets {
            if all.len() >= max_results {
                break;
            }
            all.extend(set);
        }
        Ok(all.into_iter().take(max_results).collect())
    }

    /// Returns an error if `tr` is outside the allowed `-retentionPeriod` or `-futureRetention` window
    /// when `-denyQueriesOutsideRetention` flag is set.
    fn check_time_range(&self, tr: TimeRange) -> Result<()> {
        if !self.deny_queries_outside_retention {
            return Ok(());
        }
        let (min_timestamp, max_timestamp) = self.tb.get_min_max_retention_timestamps();
        if min_timestamp <= tr.min_timestamp && tr.max_timestamp <= max_timestamp {
            return Ok(());
        }
        let format = |msecs: i64| gofmt::format_duration(Duration::from_millis(msecs.unsigned_abs()));
        bail!(
            "the given time range {tr} is outside the allowed -retentionPeriod={}, -futureRetention={} according to -denyQueriesOutsideRetention",
            format(self.retention_msecs),
            format(self.future_retention_msecs)
        )
    }

    /// Searches ids of the series that correspond to filters within the given time range.
    ///
    /// The returned ids are sorted. The method fails if the number of found ids in an index exceeds `max_metrics`.
    pub fn search_tsids(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        tfss: &[Arc<TagFilters>],
        tr: TimeRange,
        max_metrics: usize,
    ) -> Result<Vec<Tsid>> {
        let qt = Span::new(
            qt,
            format_args!("search TSIDs: filters={}, timeRange={tr}, maxMetrics={max_metrics}", Filters(tfss)),
        );
        tenant_of(tfss)?;
        self.check_time_range(tr)?;
        let mut tsidss =
            self.search_index_dbs(&qt, tr, |qt, idb, tr| idb.search_tsids(ctx, qt, tfss, tr, max_metrics))?;
        tsidss.retain(|tsids| !tsids.is_empty());
        if tsidss.len() > 1 {
            return Ok(merge_sorted_tsids(&tsidss.iter().map(Vec::as_slice).collect::<Vec<_>>()));
        }
        Ok(tsidss.pop().unwrap_or_default())
    }

    /// Returns marshaled metric names matching the given filters on the given time range.
    ///
    /// They must be unmarshaled via `MetricName::unmarshal`.
    pub fn search_metric_names(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        tfss: &[Arc<TagFilters>],
        tr: TimeRange,
        max_metrics: usize,
    ) -> Result<Vec<Vec<u8>>> {
        let qt = Span::new(
            qt,
            format_args!("search metric names: filters={}, timeRange={tr}, maxMetrics: {max_metrics}", Filters(tfss)),
        );
        tenant_of(tfss)?;
        self.check_time_range(tr)?;
        let names =
            self.search_index_dbs(&qt, tr, |qt, idb, tr| idb.search_metric_names(ctx, qt, tfss, tr, max_metrics))?;
        // The same name may be registered multiple times even in a single index.
        let names: Vec<_> = names.into_iter().flatten().collect::<HashSet<_>>().into_iter().collect();
        qt.printf(format_args!("found {} metric names", names.len()));
        Ok(names)
    }

    /// Marks all the series matching the given filters as deleted, and returns their number.
    ///
    /// If the number of the series in an index exceeds `max_metrics`, then an error is returned.
    pub fn delete_series(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        tfss: &[Arc<TagFilters>],
        max_metrics: usize,
    ) -> Result<usize> {
        let qt = Span::new(qt, format_args!("delete series: filters={}, maxMetrics={max_metrics}", Filters(tfss)));
        if tenant_of(tfss)?.is_none() {
            return Ok(0);
        }

        // Not deleting in parallel because the deletion operation is rare.
        let legacy_metric_ids = self.legacy_delete_series(ctx, &qt, tfss, max_metrics)?;
        let mut all: Set = legacy_metric_ids.clone();
        for ptw in self.tb.get_all_partitions() {
            let idb = ptw.idb();
            qt.printf(format_args!("start deleting from {} partition indexDB", idb.name()));
            if !legacy_metric_ids.is_empty() {
                idb.update_deleted_metric_ids(&legacy_metric_ids);
            }
            let metric_ids = idb.delete_series(ctx, &qt, tfss, max_metrics)?;
            all.union(&metric_ids);
            qt.printf(format_args!("deleted {} metricIDs from {} partition indexDB", metric_ids.len(), idb.name()));
        }
        qt.printf(format_args!("deleted {} unique metricIDs", all.len()));
        Ok(all.len())
    }

    /// Searches for label names of `tenant` matching the given filters on the given time range.
    #[expect(clippy::too_many_arguments, reason = "the same arguments as in Go")]
    pub fn search_label_names(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        tenant: Tenant,
        tfss: &[Arc<TagFilters>],
        tr: TimeRange,
        max_label_names: usize,
        max_metrics: usize,
    ) -> Result<Vec<Vec<u8>>> {
        let qt = Span::new(
            qt,
            format_args!(
                "search for label names: filters={}, timeRange={tr}, maxLabelNames={max_label_names}, maxMetrics={max_metrics}",
                Filters(tfss)
            ),
        );
        check_tenant(tenant, tfss)?;
        let names = self.search_strings(&qt, tr, max_label_names, |qt, idb, tr| {
            idb.search_label_names(ctx, qt, tenant, tfss, tr, max_label_names, max_metrics)
        })?;
        qt.printf(format_args!("found {} label names", names.len()));
        Ok(names)
    }

    /// Searches for values of the given label of `tenant`.
    #[expect(clippy::too_many_arguments, reason = "the same arguments as in Go")]
    pub fn search_label_values(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        tenant: Tenant,
        label_name: &[u8],
        tfss: &[Arc<TagFilters>],
        tr: TimeRange,
        max_label_values: usize,
        max_metrics: usize,
    ) -> Result<Vec<Vec<u8>>> {
        let qt = Span::new(
            qt,
            format_args!(
                "search for label values: labelName={}, filters={}, timeRange={tr}, maxLabelNames={max_label_values}, maxMetrics={max_metrics}",
                quote_bytes(label_name),
                Filters(tfss)
            ),
        );
        check_tenant(tenant, tfss)?;
        let values = self.search_strings(&qt, tr, max_label_values, |qt, idb, tr| {
            idb.search_label_values(ctx, qt, tenant, label_name, tfss, tr, max_label_values, max_metrics)
        })?;
        qt.printf(format_args!("found {} label values", values.len()));
        Ok(values)
    }

    /// Returns the tag value suffixes for the given `tag_key` and `tag_value_prefix` on the given `tr`.
    ///
    /// This allows implementing <https://graphite-api.readthedocs.io/en/latest/api.html#metrics-find> or similar APIs.
    ///
    /// If more than `max_suffixes` suffixes are found, then only `max_suffixes` of them are returned.
    #[expect(clippy::too_many_arguments, reason = "the same arguments as in Go")]
    pub fn search_tag_value_suffixes(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        tenant: Tenant,
        tr: TimeRange,
        tag_key: &[u8],
        tag_value_prefix: &[u8],
        delimiter: u8,
        max_suffixes: usize,
    ) -> Result<Vec<Vec<u8>>> {
        let suffixes = self.search_strings(qt, tr, max_suffixes, |qt, idb, tr| {
            idb.search_tag_value_suffixes(ctx, qt, tenant, tr, tag_key, tag_value_prefix, delimiter, max_suffixes)
        })?;
        qt.printf(format_args!("found {} tag value suffixes", suffixes.len()));
        Ok(suffixes)
    }

    /// Returns the matching paths for the given graphite query on the given time range.
    pub fn search_graphite_paths(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        tenant: Tenant,
        tr: TimeRange,
        query: &[u8],
        max_paths: usize,
    ) -> Result<Vec<Vec<u8>>> {
        let query = replace_alternate_regexps_with_graphite_wildcards(query);
        let paths = self.search_strings(qt, tr, max_paths, |qt, idb, tr| {
            idb.search_graphite_paths(ctx, qt, tenant, tr, &[], &query, max_paths)
        })?;
        qt.printf(format_args!("found {} graphite paths", paths.len()));
        Ok(paths)
    }

    /// Returns the total number of time series of `tenant` registered in all the indexes, including the deleted series.
    ///
    /// It can return inflated value if the same time series are stored in more than one index.
    pub fn get_series_count(&self, ctx: CancelCheck<'_>, tenant: Tenant) -> Result<u64> {
        let tr = TimeRange { min_timestamp: 0, max_timestamp: clock::now_millis() };
        let qt = Tracer::new(false, format_args!(""));
        Ok(self.search_index_dbs(&qt, tr, |_, idb, _| idb.get_series_count(ctx, tenant))?.into_iter().sum())
    }

    /// Returns all the tenants with series on the given time range. It is used only by the cluster version.
    pub fn search_tenants(&self, ctx: CancelCheck<'_>, qt: &Tracer, tr: TimeRange) -> Result<Vec<Tenant>> {
        let qt = Span::new(qt, format_args!("search for tenants: timeRange={tr}"));
        let sets = self.search_index_dbs(&qt, tr, |qt, idb, tr| idb.search_tenants(ctx, qt, tr))?;
        let tenants: Vec<_> = sets.into_iter().flatten().collect::<HashSet<_>>().into_iter().collect();
        qt.printf(format_args!("found {} tenants", tenants.len()));
        Ok(tenants)
    }

    /// Returns data for `/api/v1/status/tsdb`.
    ///
    /// Results from the index of the partition and from legacy indexes aren't merged, since this is non-trivial
    /// and not many users use this status for historical data.
    #[expect(clippy::too_many_arguments, reason = "the same arguments as in Go")]
    pub fn get_tsdb_status(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        tenant: Tenant,
        tfss: &[Arc<TagFilters>],
        date: u64,
        focus_label: &[u8],
        top_n: usize,
        max_metrics: usize,
    ) -> Result<TsdbStatus> {
        let qt = Span::new(
            qt,
            format_args!(
                "collect TSDB status: filters={}, date={}, focusLabel={}, topN={top_n}, maxMetrics={max_metrics}",
                Filters(tfss),
                date_to_string(date),
                quote_bytes(focus_label)
            ),
        );
        check_tenant(tenant, tfss)?;
        let Some(ptw) = self.tb.get_partition((date as i64).wrapping_mul(MSEC_PER_DAY)) else {
            // Neither the index of the partition nor legacy indexes have the status for that date.
            qt.printf(format_args!("{} is outside the database retention period", date_to_string(date)));
            return Ok(TsdbStatus::default());
        };
        let name = ptw.idb().name();
        qt.printf(format_args!("collect TSDB status in indexDB {name}"));
        let mut status = ptw.idb().get_tsdb_status(ctx, &qt, tenant, tfss, date, focus_label, top_n, max_metrics)?;
        if status.has_entries() {
            qt.printf(format_args!("collected TSDB status in indexDB {name}"));
        } else {
            // Fall back to legacy indexes, since the index of the partition may have no entries for the part of its
            // time range before the migration.
            qt.printf(format_args!("TSDB status was not found in indexDB {name}"));
            status = self.legacy_get_tsdb_status(ctx, &qt, tenant, tfss, date, focus_label, top_n, max_metrics)?;
        }

        if let Some(tracker) = &self.metrics_tracker
            && !status.series_count_by_metric_name.is_empty()
        {
            qt.printf(format_args!("update TSDB status with metric name usage stats"));
            let names: Vec<_> = status.series_count_by_metric_name.iter().map(|entry| &entry.name[..]).collect();
            let (account_id, project_id) = tenant.ids();
            status.series_query_stats_by_metric_name =
                tracker.get_stat_records_for_names(account_id, project_id, &names);
            qt.printf(format_args!("updated TSDB status with usage stats for {} metric names", names.len()));
        }
        Ok(status)
    }

    /// Returns a search for metric names by metric ids in the indexes covering the given time range.
    pub(in crate::storage) fn metric_name_search(
        &self,
        tr: TimeRange,
        use_sparse_cache: bool,
    ) -> MetricNameSearch<IndexRef> {
        let legacy = self.legacy_index_dbs();
        let mut idbs: Vec<_> = self.tb.get_partitions(tr).into_iter().map(IndexRef::Partition).collect();
        let first_legacy = idbs.len();
        idbs.extend(legacy.refs().map(|db| IndexRef::Legacy(Arc::clone(db))));
        // The current legacy index must be searched before the previous one.
        idbs[first_legacy..].reverse();
        MetricNameSearch::new(Arc::clone(&self.index_env), idbs, use_sparse_cache)
    }

    /// Returns metric names usage stats for `tenant`, or for all the tenants if it is `None`, see `Tracker::get_stats`.
    ///
    /// The result is empty if they aren't tracked.
    pub fn get_metric_names_stats(
        &self,
        tenant: Option<Tenant>,
        limit: usize,
        le: Option<u64>,
        match_pattern: &str,
    ) -> StatsResult {
        let Some(tracker) = &self.metrics_tracker else { return StatsResult::default() };
        if let Some(tenant) = tenant {
            let (account_id, project_id) = tenant.ids();
            return tracker.get_stats_for_tenant(account_id, project_id, limit, le, match_pattern);
        }
        let mut stats = tracker.get_stats(limit, le, match_pattern);
        stats.deduplicate_merge_records();
        stats
    }

    /// Resets state for metric names usage tracker.
    pub fn reset_metric_names_stats(&self) {
        if let Some(tracker) = &self.metrics_tracker {
            tracker.reset(|| self.tsid_cache.reset());
        }
    }

    /// Returns time series metric names metadata for `tenant`, or for all the tenants if it is `None`.
    pub fn get_metadata_rows(
        &self,
        qt: &Tracer,
        tenant: Option<Tenant>,
        limit: usize,
        metric_name: &[u8],
    ) -> Vec<Arc<metricsmetadata::Row>> {
        let name = quote_bytes(metric_name);
        let (qt, rows) = match tenant {
            Some(tenant) => {
                let token = tenant.token();
                let qt = Span::new(
                    qt,
                    format_args!(
                        "search metrics metadata rows tenantToken=\"{token}\", limit={limit},metricName={name}"
                    ),
                );
                let (account_id, project_id) = tenant.ids();
                (qt, self.metadata_storage.get_for_tenant(account_id, project_id, limit, metric_name))
            }
            None => {
                let qt = Span::new(qt, format_args!("search metrics metadata rows limit={limit},metricName={name}"));
                (qt, self.metadata_storage.get(limit, metric_name))
            }
        };
        qt.printf(format_args!("found {} metadata rows", rows.len()));
        rows
    }

    /// Writes time series metric names metadata into storage.
    pub fn add_metadata_rows(&self, rows: &[metricsmetadata::Row]) {
        self.metadata_storage.add(rows);
    }
}

/// Replaces `(foo|..|bar)` with `{foo,...,bar}`.
fn replace_alternate_regexps_with_graphite_wildcards(mut b: &[u8]) -> Vec<u8> {
    let find = |b: &[u8], ch: u8| b.iter().position(|&c| c == ch);
    let mut dst = Vec::with_capacity(b.len());
    while let Some(n) = find(b, b'(') {
        dst.extend_from_slice(&b[..n]);
        b = &b[n + 1..];
        let Some(n) = find(b, b')') else {
            dst.push(b'(');
            break;
        };
        let x = &b[..n];
        b = &b[n + 1..];
        if x == b".*" {
            dst.push(b'*');
            continue;
        }
        dst.push(b'{');
        dst.extend(x.iter().map(|&c| if c == b'|' { b',' } else { c }));
        dst.push(b'}');
    }
    dst.extend_from_slice(b);
    dst
}

#[cfg(test)]
pub(super) mod tests;
