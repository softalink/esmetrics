//! Search for series ids and metric names, and counting of series.
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::Result;
use esm_runtime::querytracer::Tracer;
use esm_util::uint64set::Set;

use super::filters::{Filters, Span};
use super::metric_ids::err_too_many_timeseries;
use super::per_day::RangeSearch;
use super::search::{Buffers, PaceLimiter, set_key};
use super::{IndexDb, IndexSearch};
use crate::storage::index_key::{NS_PREFIX_DATE_METRIC_ID_TO_TSID, NS_PREFIX_METRIC_ID_TO_TSID};
use crate::storage::partition::CancelCheck;
use crate::storage::tag_filters::{TagFilters, tenant_of};
use crate::storage::time::{TimeRange, date_to_string};
use crate::storage::tsid::{Tsid, merge_sorted_tsids};
use crate::tenant::Tenant;

impl IndexDb {
    /// Searches ids of the series that correspond to filters within the given time range.
    ///
    /// The returned ids are sorted. The method fails if the number of found ids exceeds `max_metrics`.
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
        let Some(tenant) = tenant_of(tfss)? else { return Ok(Vec::new()) };
        let Some(tr) = self.adjust_time_range(&qt, tenant, tr) else { return Ok(Vec::new()) };
        let limits = &[("maxMetrics", max_metrics)];
        let tsids = RangeSearch { ctx, what: "TSIDs", label_name: None, tfss, limits }
            .run(
                &qt,
                tr,
                |qt, date| {
                    let metric_ids = self.search_metric_ids_by_date_and_filters(ctx, qt, date, tfss, max_metrics)?;
                    self.search_tsids_by_metric_ids(ctx, qt, tenant, date, &metric_ids.unwrap_or_default())
                },
                |qt, tsids_by_date| {
                    qt.printf(format_args!("merge {} TSID(s)", tsids_by_date.iter().map(Vec::len).sum::<usize>()));
                    let tsids = merge_sorted_tsids(&tsids_by_date.iter().map(Vec::as_slice).collect::<Vec<_>>());
                    if tsids.len() > max_metrics { Err(err_too_many_timeseries(max_metrics)) } else { Ok(tsids) }
                },
            )
            .map_err(|e| self.wrap_error("search TSIDs", e))?;
        qt.printf(format_args!("found {} unique TSID(s)", tsids.len()));
        Ok(tsids)
    }

    /// Searches marshaled metric names that correspond to filters within the given time range.
    ///
    /// The method fails if the number of found names exceeds `max_metrics`.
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
            format_args!("search metric names: filters={}, timeRange={tr}, maxMetrics={max_metrics}", Filters(tfss)),
        );
        let Some(tenant) = tenant_of(tfss)? else { return Ok(Vec::new()) };
        let Some(tr) = self.adjust_time_range(&qt, tenant, tr) else { return Ok(Vec::new()) };
        let limits = &[("maxMetrics", max_metrics)];
        let metric_names = RangeSearch { ctx, what: "metric names", label_name: None, tfss, limits }
            .run(
                &qt,
                tr,
                |qt, date| {
                    let metric_ids = self.search_metric_ids_by_date_and_filters(ctx, qt, date, tfss, max_metrics)?;
                    self.search_metric_names_by_metric_ids(ctx, qt, tenant, date, &metric_ids.unwrap_or_default())
                },
                |qt, names_by_date| {
                    qt.printf(format_args!(
                        "merge {} metric name(s)",
                        names_by_date.iter().map(Vec::len).sum::<usize>()
                    ));
                    let mut unique_names = HashSet::new();
                    for name in names_by_date.into_iter().flatten() {
                        unique_names.insert(name);
                        if unique_names.len() > max_metrics {
                            return Err(err_too_many_timeseries(max_metrics));
                        }
                    }
                    Ok(unique_names.into_iter().collect())
                },
            )
            .map_err(|e| self.wrap_error("search metric names", e))?;
        qt.printf(format_args!("found {} unique metric name(s)", metric_names.len()));
        Ok(metric_names)
    }

    /// Returns the part of `tr` covered by the index, if any.
    pub(super) fn adjust_time_range(&self, qt: &Tracer, tenant: Tenant, tr: TimeRange) -> Option<TimeRange> {
        let adjusted = self.contains_time_range(tenant, tr);
        if adjusted.is_none() {
            qt.printf(format_args!("indexDB doesn't contain data for the given time range: {tr}"));
        }
        adjusted
    }

    /// Returns sorted ids of the series with the given metric ids.
    fn search_tsids_by_metric_ids(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        tenant: Tenant,
        date: u64,
        metric_ids: &Set,
    ) -> Result<Vec<Tsid>> {
        let n = metric_ids.len();
        let qt = Span::new(qt, format_args!("search TSIDs on {} by {n} metricIDs", date_to_string(date)));
        let mut tsids = Vec::with_capacity(n);
        let mut buf = Vec::new();
        self.for_each_metric_id(ctx, tenant, metric_ids, &self.missing_tsids_for_metric_id, |is, metric_id| {
            // Try obtaining the id from MetricID->TSID cache. This is much faster
            // than scanning the mergeset if it contains a lot of metric ids.
            if let Some(tsid) = self.env.get_tsid_by_metric_id_from_cache(&mut buf, metric_id)? {
                tsids.push(tsid);
                return Ok(true);
            }
            let Some(tsid) = is.search_tsid(date, metric_id) else { return Ok(false) };
            self.env.put_tsid_by_metric_id_to_cache(&tsid);
            tsids.push(tsid);
            Ok(true)
        })?;
        qt.printf(format_args!("found {} TSIDs for {n} metricIDs", tsids.len()));

        // Sort the found ids, since they must be passed to data search in the sorted order.
        tsids.sort_unstable();
        qt.printf(format_args!("sort {} TSIDs", tsids.len()));
        Ok(tsids)
    }

    fn search_metric_names_by_metric_ids(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        tenant: Tenant,
        date: u64,
        metric_ids: &Set,
    ) -> Result<Vec<Vec<u8>>> {
        let n = metric_ids.len();
        let qt = Span::new(qt, format_args!("search metric names on {} by {n} metricIDs", date_to_string(date)));
        let mut metric_names = Vec::with_capacity(n);
        let mut metric_name = Vec::new();
        self.for_each_metric_id(ctx, tenant, metric_ids, &self.missing_metric_names_for_metric_id, |is, metric_id| {
            metric_name.clear();
            let is_found = is.search_metric_name_with_cache(&mut metric_name, date, metric_id);
            if is_found {
                metric_names.push(metric_name.clone());
            }
            Ok(is_found)
        })?;
        qt.printf(format_args!("found {} metric names", metric_names.len()));
        Ok(metric_names)
    }

    /// Calls `f` for every metric id. It must return false if there is no index entry for the id.
    ///
    /// This may be the case on incomplete index due to snapshot or due to un-flushed entries. If the entry is missing
    /// for a long time, then the metric id is marked as deleted and is registered in `missing_counter`, so it is
    /// created again when new sample for the given time series is ingested next time.
    fn for_each_metric_id(
        &self,
        ctx: CancelCheck<'_>,
        tenant: Tenant,
        metric_ids: &Set,
        missing_counter: &AtomicU64,
        mut f: impl FnMut(&mut IndexSearch<'_>, u64) -> Result<bool>,
    ) -> Result<()> {
        let mut metric_ids_to_delete = Set::default();
        let mut is = self.index_search(tenant);
        let mut pace_limiter = PaceLimiter::slow(ctx);
        let mut result = Ok(());
        metric_ids.for_each(|ids| {
            for &metric_id in ids {
                match pace_limiter.check().and_then(|()| f(&mut is, metric_id)) {
                    Ok(true) => {}
                    Ok(false) => {
                        if self.env.was_metric_id_missing_before(metric_id) {
                            missing_counter.fetch_add(1, Ordering::Relaxed);
                            metric_ids_to_delete.add(metric_id);
                        }
                    }
                    Err(e) => {
                        result = Err(e);
                        return false;
                    }
                }
            }
            true
        });
        drop(is);
        result?;
        self.save_deleted_metric_ids(&metric_ids_to_delete);
        Ok(())
    }

    /// Returns the approximate number of unique series of `tenant` in the index, including the deleted series.
    pub fn get_series_count(&self, ctx: CancelCheck<'_>, tenant: Tenant) -> Result<u64> {
        let count = || {
            let mut is = self.index_search(tenant);
            let tenant = &tenant.to_be_bytes();
            let mut total = 0;
            if !self.env.disable_per_day_index {
                let (min_date, max_date) = self.tr.date_range();
                for date in min_date..=max_date {
                    total +=
                        is.count_items(ctx, &[&[NS_PREFIX_DATE_METRIC_ID_TO_TSID], tenant, &date.to_be_bytes()])?;
                }
            }
            // Read global index even if the per-day index is enabled for backward compatibility.
            Ok(total + is.count_items(ctx, &[&[NS_PREFIX_METRIC_ID_TO_TSID], tenant])?)
        };
        count().map_err(|e| self.wrap_error("get series count", e))
    }
}

impl IndexSearch<'_> {
    /// Returns the number of items with the given prefix.
    ///
    /// Series can be counted multiple times in rare cases. It is OK, since the returned number is an estimation.
    fn count_items(&mut self, ctx: CancelCheck<'_>, prefix: &[&[u8]]) -> Result<u64> {
        let Buffers { ts, kb, .. } = &mut *self.b;
        set_key(kb, prefix);
        let mut count = 0;
        let mut pace_limiter = PaceLimiter::fast(ctx);
        ts.seek(kb);
        while ts.next_item()? {
            pace_limiter.check()?;
            if !ts.item().starts_with(kb) {
                break;
            }
            count += 1;
        }
        Ok(count)
    }
}
