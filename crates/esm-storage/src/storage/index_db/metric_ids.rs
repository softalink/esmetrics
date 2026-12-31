//! Search for metric ids matching sets of tag filters.
use std::cmp::Ordering;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;

use anyhow::{Context, Result, anyhow};
use esm_runtime::panicf;
use esm_runtime::querytracer::Tracer;
use esm_util::fasttime;
use esm_util::uint64set::Set;

use super::filters::{FilterList, Filters, Span};
use super::match_name::{match_tag_filters, remove_composite_tag_filters};
use super::per_day::RangeSearch;
use super::search::PaceLimiter;
use super::tag_filter::{Budget, TooManyLoops};
use super::{IndexDb, IndexSearch};
use crate::storage::partition::{CancelCheck, PartitionIndex};
use crate::storage::tag_filters::{TagFilter, TagFilters, convert_to_composite_tag_filterss, tenant_of};
use crate::storage::time::{GLOBAL_INDEX_TIME_RANGE, MSEC_PER_DAY, TimeRange, date_to_string};
use crate::tenant::Tenant;

/// The estimated number of index scan loops a single match of a metric name takes.
const LOOPS_COUNT_PER_METRIC_NAME_MATCH: i64 = 150;

/// The number of loops, which is big enough for not resetting the statistics once per hour.
const HEAVY_FILTER_LOOPS: i64 = 10_000_000;

/// Go's `int`.
const INT_MAX: usize = i64::MAX as usize;

pub(super) fn err_too_many_timeseries(max_metrics: usize) -> anyhow::Error {
    anyhow!(
        "the number of matching timeseries exceeds {max_metrics}; \
         either narrow down the search or increase -search.max* command-line flag values \
         (the most likely limit is -search.maxUniqueTimeseries); \
         see https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#resource-usage-limits"
    )
}

impl IndexDb {
    /// Returns cached ids for the key created by [`Self::marshal_tag_filters_key`].
    fn get_metric_ids_from_tag_filters_cache(&self, qt: &Tracer, key: &[u8]) -> Option<Arc<Set>> {
        qt.printf(format_args!("get metricIDs from tagFiltersToMetricIDs cache"));
        let Some(metric_ids) = self.tag_filters_to_metric_ids_cache.get_entry(key) else {
            qt.printf(format_args!("cache miss"));
            return None;
        };
        qt.printf(format_args!("got {} metricIDs from tagFiltersToMetricIDs cache", metric_ids.len()));
        Some(metric_ids)
    }

    /// Returns true if metric ids for the given filters are cached.
    #[cfg(test)]
    pub(in crate::storage) fn has_cached_metric_ids(&self, tfss: &[Arc<TagFilters>], date: u64) -> bool {
        self.tag_filters_to_metric_ids_cache
            .get_entry(self.marshal_tag_filters_key(tfss[0].tenant, tfss, date))
            .is_some()
    }

    fn put_metric_ids_to_tag_filters_cache(&self, qt: &Tracer, metric_ids: Arc<Set>, key: &[u8]) {
        let n = metric_ids.len();
        qt.printf(format_args!("store {n} metricIDs in tagFiltersToMetricIDs cache"));
        self.tag_filters_to_metric_ids_cache.put_entry(key, metric_ids);
        qt.printf(format_args!("stored {n} metricIDs in tagFiltersToMetricIDs cache"));
    }

    fn marshal_tag_filters_key(&self, tenant: Tenant, tfss: &[Arc<TagFilters>], date: u64) -> Vec<u8> {
        // Prefix the key with the number of cache resets, so metricIDs found
        // before a reset aren't returned to searches started after it.
        let mut dst = Vec::with_capacity(128);
        dst.extend_from_slice(&self.tag_filters_to_metric_ids_cache.resets().to_be_bytes());
        dst.extend_from_slice(&date.to_be_bytes());
        dst.extend_from_slice(&tenant.to_be_bytes());
        for tfs in tfss {
            // Every filter marks its own end, so the number of filters tells where the group ends.
            // Go puts a zero byte before a group, which may also start an escape sequence of a tag key.
            dst.extend_from_slice(&(tfs.tfs.len() as u64).to_be_bytes());
            tfs.tfs.iter().for_each(|tf| tf.marshal(&mut dst));
        }
        dst
    }

    /// Searches metric ids by tag filters within the given time range.
    ///
    /// Returns an error if the number of unique ids exceeds `max_metrics`.
    pub fn search_metric_ids(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        tfss: &[Arc<TagFilters>],
        tr: TimeRange,
        max_metrics: usize,
    ) -> Result<Arc<Set>> {
        let filters = Filters(tfss);
        let qt = Span::new(
            qt,
            format_args!("search metricIDs: filters={filters}, timeRange={tr}, maxMetrics={max_metrics}"),
        );

        let (calls, tr) = if self.env.disable_per_day_index {
            (&self.global_search_calls, GLOBAL_INDEX_TIME_RANGE)
        } else {
            (&self.date_range_search_calls, tr)
        };
        calls.fetch_add(1, Relaxed);
        let limits = &[("maxMetrics", max_metrics)];
        RangeSearch { ctx, what: "metricIDs", label_name: None, tfss, limits }.run(
            &qt,
            tr,
            |qt, date| {
                let found = self.search_metric_ids_by_date_and_filters(ctx, qt, date, tfss, max_metrics)?;
                Ok(found.unwrap_or_default())
            },
            |qt, metric_ids_by_date| {
                qt.printf(format_args!("merge metricIDs"));
                let mut all = Set::default();
                for metric_ids in metric_ids_by_date {
                    all.union(&metric_ids);
                    if all.len() > max_metrics {
                        return Err(err_too_many_timeseries(max_metrics));
                    }
                }
                qt.printf(format_args!("found {} unique metricIDs", all.len()));
                Ok(Arc::new(all))
            },
        )
    }

    /// Searches metric ids by a date and tag filters. Returns `None` if there are no filters.
    ///
    /// Returns an error if the number of found ids exceeds `max_metrics`.
    pub(super) fn search_metric_ids_by_date_and_filters(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        date: u64,
        tfss: &[Arc<TagFilters>],
        max_metrics: usize,
    ) -> Result<Option<Arc<Set>>> {
        let qt = Span::new(
            qt,
            format_args!(
                "search metricIDs: filters={}, date={}, maxMetrics={max_metrics}",
                Filters(tfss),
                date_to_string(date)
            ),
        );
        let Some(tenant) = tenant_of(tfss)? else { return Ok(None) };

        // The key must be created before the search, see marshal_tag_filters_key().
        let key = self.marshal_tag_filters_key(tenant, tfss, date);
        if let Some(metric_ids) = self.get_metric_ids_from_tag_filters_cache(&qt, &key) {
            // Fast path - metricIDs found in the cache
            if metric_ids.len() > max_metrics {
                return Err(err_too_many_timeseries(max_metrics));
            }
            return Ok(Some(metric_ids));
        }

        // Slow path - search for metricIDs in the db
        let metric_ids = self.search_metric_ids_by_date_and_filters_slow(ctx, &qt, date, tfss, max_metrics)?;
        let metric_ids = Arc::new(metric_ids);
        self.put_metric_ids_to_tag_filters_cache(&qt, Arc::clone(&metric_ids), &key);
        qt.printf(format_args!("found {} metricIDs", metric_ids.len()));
        Ok(Some(metric_ids))
    }

    /// Like [`Self::search_metric_ids_by_date_and_filters`], but doesn't use the cache.
    ///
    /// Deleted metric ids are excluded from the result.
    fn search_metric_ids_by_date_and_filters_slow(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        date: u64,
        tfss: &[Arc<TagFilters>],
        max_metrics: usize,
    ) -> Result<Set> {
        let Some(tenant) = tenant_of(tfss)? else { return Ok(Set::default()) };
        let mut composite_tfss = Vec::new();
        let mut tfss = tfss;
        if date as i64 * MSEC_PER_DAY >= self.env.min_timestamp_for_composite_index {
            composite_tfss = convert_to_composite_tag_filterss(tfss);
            tfss = &composite_tfss;
            qt.printf(format_args!("composite filters={}", Filters(tfss)));
        }
        let mut metric_ids = Set::default();
        let mut is = self.index_search(tenant);
        for tfs in tfss {
            let m = if tfs.tfs.is_empty() {
                // An empty filters must be equivalent to `{__name__!=""}`
                let mut tfs = TagFilters::new(tenant);
                if let Err(e) = tfs.add(&[], &[], true, false) {
                    panicf!("BUG: cannot add {{__name__!=\"\"}} filter: {e:#}");
                }
                is.get_metric_ids_for_date_and_filters(ctx, qt, date, &tfs, max_metrics)?
            } else {
                is.get_metric_ids_for_date_and_filters(ctx, qt, date, tfs, max_metrics)?
            };
            metric_ids.union_may_own(m);
            if metric_ids.len() > max_metrics {
                return Err(err_too_many_timeseries(max_metrics));
            }
        }
        drop(composite_tfss);
        metric_ids.subtract(&self.deleted_metric_ids());
        qt.printf(format_args!("found {} metricIDs", metric_ids.len()));
        Ok(metric_ids)
    }
}

/// A tag filter with the number of loops needed for applying it, see [`super::tag_filter::LoopsStats`].
#[derive(Clone, Copy)]
struct WeightedFilter<'a> {
    tf: &'a TagFilter,
    loops: i64,
    filter_loops: i64,
}

fn compare_filters(a: &TagFilter, b: &TagFilter) -> Ordering {
    match (a.less(b), b.less(a)) {
        (true, _) => Ordering::Less,
        (_, true) => Ordering::Greater,
        _ => Ordering::Equal,
    }
}

/// Returns the first positive number.
fn first_positive(mut loops: impl Iterator<Item = i64>) -> i64 {
    loops.find(|&n| n > 0).unwrap_or(i64::MAX)
}

impl IndexSearch<'_> {
    fn get_metric_ids_for_date_and_filters(
        &mut self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        date: u64,
        tfs: &TagFilters,
        max_metrics: usize,
    ) -> Result<Set> {
        let qt = Span::new(
            qt,
            format_args!("search metricIDs: filters={tfs}, date={}, maxMetrics={max_metrics}", date_to_string(date)),
        );

        // Sort tfs by loops needed for performing each filter.
        // This stats is usually collected from the previous queries.
        // This way we limit the amount of work below by applying fast filters at first.
        let current_time = fasttime::unix_timestamp();
        let mut tfws = Vec::with_capacity(tfs.tfs.len());
        for tf in &tfs.tfs {
            let mut stats = self.get_loops_stats(date, tf);
            if current_time > stats.timestamp + 3600 {
                // Update stats once per hour for relatively fast tag filters.
                // There is no need in spending CPU resources on updating stats for heavy tag filters.
                for loops in [&mut stats.loops, &mut stats.filter_loops] {
                    if *loops <= HEAVY_FILTER_LOOPS {
                        *loops = 0;
                    }
                }
            }
            tfws.push(WeightedFilter { tf, loops: stats.loops, filter_loops: stats.filter_loops });
        }
        tfws.sort_by(|a, b| a.loops.cmp(&b.loops).then_with(|| compare_filters(a.tf, b.tf)));

        // Populate metric_ids for the first non-negative filter with the smallest cost.
        let max_date_metrics = if max_metrics < INT_MAX / 50 { max_metrics * 50 } else { INT_MAX };
        let common_prefix = &tfs.common_prefix;
        let (metric_ids, mut tfws) = self.search_first_filter(ctx, &qt, date, common_prefix, tfws, max_date_metrics)?;
        let mut metric_ids = match metric_ids {
            Some(metric_ids) => metric_ids,
            None => {
                // All the filters in tfs are negative or match too many time series.
                // Populate all the metricIDs for the given date,
                // so later they can be filtered out with negative filters.
                qt.printf(format_args!(
                    "all the filters are negative or match more than {max_date_metrics} time series; fall back to searching for all the metric ids"
                ));
                let m = self
                    .get_metric_ids_for_date(ctx, date, max_date_metrics)
                    .context("cannot obtain all the metricIDs")?;
                if m.len() >= max_date_metrics {
                    // Too many time series found for the given date.
                    return Err(err_too_many_timeseries(max_date_metrics));
                }
                qt.printf(format_args!("found {} metric ids", m.len()));
                m
            }
        };

        // Intersect metric_ids with the rest of filters.
        tfws.sort_by(|a, b| a.filter_loops.cmp(&b.filter_loops).then_with(|| compare_filters(a.tf, b.tf)));
        let tfs_postponed = self.intersect_filters(ctx, &qt, date, common_prefix, &tfws, &mut metric_ids)?;
        if metric_ids.is_empty() {
            // There is no need in applying tfs_postponed, since the result is empty.
            qt.printf(format_args!("found zero metric ids"));
            return Ok(Set::default());
        }
        if !tfs_postponed.is_empty() {
            // Apply the postponed filters via metricName match.
            qt.printf(format_args!(
                "apply postponed filters={} to {} metrics ids",
                FilterList(&tfs_postponed),
                metric_ids.len()
            ));
            return self.filter_by_metric_name_match(ctx, &qt, date, &metric_ids, &tfs_postponed, common_prefix);
        }
        qt.printf(format_args!("found {} metricIDs", metric_ids.len()));
        Ok(metric_ids)
    }

    /// Searches for ids matching the first suitable filter from the sorted `tfws`.
    ///
    /// Returns the found ids if any with the remaining filters.
    fn search_first_filter<'t>(
        &mut self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        date: u64,
        common_prefix: &[u8],
        tfws: Vec<WeightedFilter<'t>>,
        max_date_metrics: usize,
    ) -> Result<(Option<Set>, Vec<WeightedFilter<'t>>)> {
        let qt = Span::new(qt, format_args!("search for the first non-negative filter with the smallest cost"));
        let mut remaining = Vec::with_capacity(tfws.len());
        for (i, &tfw) in tfws.iter().enumerate() {
            let tf = tfw.tf;
            if tf.is_negative || tf.is_empty_match {
                remaining.push(tfw);
                continue;
            }
            let max_loops = first_positive(tfws[i + 1..].iter().map(|tfw| tfw.loops));
            let mut budget = Budget::new(max_date_metrics, max_loops);
            let result = self.get_metric_ids_for_date_tag_filter(ctx, &qt, tf, date, common_prefix, &mut budget);
            let loops = budget.loops;
            let mut store_loops = |loops| {
                if loops != tfw.loops {
                    self.store_loops_stats(date, tf, loops, tfw.filter_loops);
                }
                WeightedFilter { loops, ..tfw }
            };
            match result {
                Err(e) if e.is::<TooManyLoops>() => {
                    // The tf took too many loops compared to the next filter. Postpone applying this filter.
                    qt.printf(format_args!("the filter={{{tf}}} took more than {max_loops} loops; postpone it"));
                    remaining.push(store_loops(2 * loops));
                }
                Err(e) => {
                    // Move failing filter to the end of filter list.
                    store_loops(i64::MAX);
                    return Err(e);
                }
                Ok(m) if m.len() >= max_date_metrics => {
                    // Too many time series found by a single tag filter. Move the filter to the end of list.
                    qt.printf(format_args!(
                        "the filter={{{tf}}} matches at least {max_date_metrics} series; postpone it"
                    ));
                    remaining.push(store_loops(i64::MAX - 1));
                }
                Ok(m) => {
                    store_loops(loops);
                    remaining.extend_from_slice(&tfws[i + 1..]);
                    qt.printf(format_args!(
                        "the filter={{{tf}}} matches less than {max_date_metrics} series (actually {} series); use it",
                        m.len()
                    ));
                    return Ok((Some(m), remaining));
                }
            }
        }
        Ok((None, remaining))
    }

    /// Applies sorted `tfws` to `metric_ids`. Returns the filters, which must be applied by matching metric names.
    ///
    /// The filters aren't run in parallel, since this may result in CPU and RAM waste when the initial tag filters
    /// significantly reduce the number of found ids, so the remaining filters could be performed via much faster
    /// metric name matching instead of slow selecting of matching ids.
    fn intersect_filters<'t>(
        &mut self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        date: u64,
        common_prefix: &[u8],
        tfws: &[WeightedFilter<'t>],
        metric_ids: &mut Set,
    ) -> Result<Vec<&'t TagFilter>> {
        let qt = Span::new(
            qt,
            format_args!(
                "intersect the remaining {} filters with the found {} metric ids",
                tfws.len(),
                metric_ids.len()
            ),
        );
        let mut postponed = Vec::new();
        for (i, tfw) in tfws.iter().enumerate() {
            let tf = tfw.tf;
            let n = metric_ids.len();
            if n == 0 {
                // There is no need in applying the remaining filters to an empty set.
                break;
            }
            let metric_name_match_loops = (n as i64).saturating_mul(LOOPS_COUNT_PER_METRIC_NAME_MATCH);
            if tfw.filter_loops > metric_name_match_loops {
                // It should be faster performing metricName match on the remaining filters
                // instead of scanning big number of entries in the inverted index for these filters.
                postponed.extend(tfws[i..].iter().map(|tfw| tfw.tf));
                break;
            }
            let max_loops = match first_positive(tfws[i + 1..].iter().map(|tfw| tfw.filter_loops)) {
                i64::MAX => metric_name_match_loops,
                max_loops => max_loops,
            };
            let mut budget = Budget::new(INT_MAX, max_loops);
            let result = self.get_metric_ids_for_date_tag_filter(ctx, &qt, tf, date, common_prefix, &mut budget);
            let loops = budget.loops;
            let mut store_filter_loops = |filter_loops| {
                if filter_loops != tfw.filter_loops {
                    self.store_loops_stats(date, tf, tfw.loops, filter_loops);
                }
            };
            let m = match result {
                Err(e) if e.is::<TooManyLoops>() => {
                    // Postpone tf, since it took more loops than the next filter may need.
                    qt.printf(format_args!("postpone filter={{{tf}}}, since it took more than {max_loops} loops"));
                    store_filter_loops(2 * loops);
                    postponed.push(tf);
                    continue;
                }
                Err(e) => {
                    // Move failing tf to the end of filter list
                    store_filter_loops(i64::MAX);
                    return Err(e);
                }
                Ok(m) => m,
            };
            store_filter_loops(loops);
            if tf.is_negative || tf.is_empty_match {
                metric_ids.subtract(&m);
                qt.printf(format_args!(
                    "subtract {} metric ids from the found {n} metric ids for filter={{{tf}}}; resulting metric ids: {}",
                    m.len(),
                    metric_ids.len()
                ));
            } else {
                metric_ids.intersect(&m);
                qt.printf(format_args!(
                    "intersect {} metric ids with the found {n} metric ids for filter={{{tf}}}; resulting metric ids: {}",
                    m.len(),
                    metric_ids.len()
                ));
            }
        }
        Ok(postponed)
    }

    /// Returns ids from `src`, whose metric names match `tfs`.
    fn filter_by_metric_name_match(
        &mut self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        date: u64,
        src: &Set,
        tfs: &[&TagFilter],
        common_prefix: &[u8],
    ) -> Result<Set> {
        let qt = Span::new(qt, format_args!("filter out {} metric ids with filters={}", src.len(), FilterList(tfs)));
        let mut tfs = remove_composite_tag_filters(tfs, common_prefix);
        let mut metric_ids = Set::default();
        let mut metric_name = std::mem::take(&mut self.b.value);
        let mut pace_limiter = PaceLimiter::slow(ctx);
        let mut result = Ok(());
        // The ids are visited in ascending order, which speeds up seeks.
        src.for_each(|ids| {
            for &metric_id in ids {
                result = pace_limiter.check();
                if result.is_err() {
                    return false;
                }
                metric_name.clear();
                if !self.search_metric_name_with_cache(&mut metric_name, date, metric_id) {
                    // It is likely the metricID->metricName entry didn't propagate to inverted index yet.
                    // Skip this metricID for now.
                    continue;
                }
                match match_tag_filters(&metric_name, &mut tfs) {
                    Ok(true) => metric_ids.add(metric_id),
                    Ok(false) => {}
                    Err(e) => {
                        result = Err(e);
                        return false;
                    }
                }
            }
            true
        });
        self.b.value = metric_name;
        result?;
        qt.printf(format_args!("apply filters {}; resulting metric ids: {}", FilterList(&tfs), metric_ids.len()));
        Ok(metric_ids)
    }
}

#[cfg(test)]
mod tests;
