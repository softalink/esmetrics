//! Rollups over the series of a selector, fetched from the storage.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use esm_encoding::decimal::is_stale_nan;
use esm_runtime::flagutil::Bytes;
use esm_runtime::querytracer::Tracer;
use esm_runtime::{cgroup, counter, flag, gofmt, memory, warnf};
use esm_util::atomicutil::CachePadded;
use metricsql::{DurationExpr, Expr, MetricExpr};
use parking_lot::Mutex;

use super::instant::eval_instant_rollup;
use super::rollup::{ROWS_SCANNED_PER_QUERY, Rollup, SeriesByWorker, get_keep_metric_names};
use crate::gocompat::strconv::format_g;
use crate::product::ROLLUP_MEMORY_DIVISOR;
use crate::promql::aggr_incremental::IncrementalAggrFuncContext;
use crate::promql::errors::user_readable;
use crate::promql::eval_config::{EvalConfig, eval_number, get_timestamps, mul_no_overflow, sum_no_overflow};
use crate::promql::memory_limiter::MemoryLimiter;
use crate::promql::rollup::{
    MIN_STALENESS_INTERVAL, PreFunc, RollupConfig, RollupFunc, get_rollup_configs, need_silence_interval,
};
use crate::promql::rollup_result_cache;
use crate::promql::rollup_result_merge::merge_series;
use crate::promql::series_source::{SearchQuery, Series, SeriesSet};
use crate::promql::timeseries::Timeseries;
use crate::searchutil::{join_tag_filterss, to_tag_filterss};

flag!(pub MAX_MEMORY_PER_QUERY: Bytes, "search.maxMemoryPerQuery", Bytes::new(0),
    "The maximum amounts of memory a single query may consume. Queries requiring more memory are rejected. The total memory limit for concurrently executed queries can be estimated as -search.maxMemoryPerQuery multiplied by -search.maxConcurrentRequests . See also -search.logQueryMemoryUsage");
flag!(pub LOG_QUERY_MEMORY_USAGE: Bytes, "search.logQueryMemoryUsage", Bytes::new(0),
    "Log query and increment vm_memory_intensive_queries_total metric each time the query requires more memory than specified by this flag. This may help detecting and optimizing heavy queries. Query logging is disabled by default. See also -search.logSlowQueryDuration and -search.maxMemoryPerQuery");
flag!(pub NO_STALE_MARKERS: bool, "search.noStaleMarkers", false,
    "Set this flag to true if the database doesn't contain Prometheus stale markers, so there is no need in spending additional CPU time on its handling. Staleness markers may exist only in data obtained from Prometheus scrape targets");

counter!(MEMORY_INTENSIVE_QUERIES, "vm_memory_intensive_queries_total");

static ROLLUP_MEMORY_LIMITER: LazyLock<MemoryLimiter> =
    LazyLock::new(|| MemoryLimiter::new((memory::allowed() / ROLLUP_MEMORY_DIVISOR) as u64));

/// The reserved memory, returned on drop.
struct Reserved(u64);

impl Drop for Reserved {
    fn drop(&mut self) {
        ROLLUP_MEMORY_LIMITER.put(self.0);
    }
}

/// The interval in milliseconds after which a series without samples is considered gone.
pub(super) fn max_silence_interval() -> i64 {
    let d = i64::try_from(MIN_STALENESS_INTERVAL.get().as_millis()).unwrap_or(i64::MAX);
    if d <= 0 { Duration::from_secs(5 * 60).as_millis() as i64 } else { d }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn eval_rollup_func_with_metric_expr(
    qt: &Tracer,
    ec: &EvalConfig,
    func_name: &str,
    rf: RollupFunc,
    expr: &Expr,
    me: &MetricExpr,
    iafc: Option<&IncrementalAggrFuncContext>,
    window_expr: Option<&DurationExpr>,
) -> Result<Vec<Timeseries>> {
    let quoted = || gofmt::quote(&expr.to_string());
    let window = match window_expr {
        Some(w) => w
            .non_negative_duration(ec.step)
            .map_err(|err| err.context(format!("cannot parse lookbehind window in square brackets at {}", quoted())))?,
        None => 0,
    };
    if me.is_empty() {
        return Ok(eval_number(ec, f64::NAN));
    }
    if ec.start < i64::MIN.wrapping_add(window.max(ec.step)).wrapping_add(max_silence_interval()) {
        return Err(user_readable(anyhow!(
            "window={window}ms in square brackets at {} moves evaluation timestamps out of int64 range",
            quoted()
        )));
    }

    if ec.start == ec.end {
        return eval_instant_rollup(qt, ec, func_name, rf, expr, me, iafc, window).map_err(user_readable);
    }
    let points_per_series = 1 + (ec.end - ec.start) / ec.step;
    let eval_with_config = |ec: &EvalConfig| {
        eval_rollup_func_no_cache(qt, ec, func_name, rf.clone(), expr, me, iafc, window, points_per_series)
            .map_err(user_readable)
    };
    if !ec.may_cache() {
        qt.printf(format_args!("do not fetch series from cache, since it is disabled in the current context"));
        return eval_with_config(ec);
    }

    // Search for cached results.
    let cache = rollup_result_cache::global();
    let metrics = rollup_result_cache::metrics();
    metrics.requests.inc();
    let (tss_cached, start) = cache.get_series(qt, ec, expr, window);
    ec.add_series_fetched(tss_cached.len());
    if start > ec.end {
        qt.printf(format_args!("the result is fully cached"));
        metrics.full_hits.inc();
        return Ok(tss_cached);
    }
    if start > ec.start {
        qt.printf(format_args!("partial cache hit"));
        metrics.partial_hits.inc();
    } else {
        qt.printf(format_args!("cache miss"));
        metrics.misses.inc();
    }

    // Fetch the results which aren't cached yet. The series which are both cached and fetched
    // are counted twice in the query stats, which is acceptable for an informational value.
    let mut ec_new = None;
    if start != ec.start {
        let mut ec = ec.copy();
        ec.start = start;
        ec_new = Some(ec);
    }
    let mut ec_fetched = ec_new.as_ref().unwrap_or(ec);
    let tss = eval_with_config(ec_fetched)?;

    let mut rvs = match merge_series(qt, tss_cached, tss, start, ec) {
        Some(rvs) => rvs,
        None => {
            qt.printf(format_args!("fall back to non-caching querying"));
            ec_fetched = ec;
            eval_with_config(ec)?
        }
    };
    if !ec_fetched.partial.is_set() {
        cache.put_series(qt, ec, expr, window, &mut rvs);
    }
    Ok(rvs)
}

/// Calculates `rf` with the given lookbehind window.
///
/// `points_per_series` is used only for estimating the memory needed for the query.
#[allow(clippy::too_many_arguments)]
pub(super) fn eval_rollup_func_no_cache(
    qt: &Tracer,
    ec: &EvalConfig,
    func_name: &str,
    rf: RollupFunc,
    expr: &Expr,
    me: &MetricExpr,
    iafc: Option<&IncrementalAggrFuncContext>,
    window: i64,
    points_per_series: i64,
) -> Result<Vec<Timeseries>> {
    let qt = if qt.enabled() {
        qt.new_child(format_args!(
            "rollup {expr}: timeRange={}, step={}, window={window}",
            ec.time_range_string(),
            ec.step
        ))
    } else {
        qt.clone()
    };
    let rv = fetch_and_rollup(&qt, ec, func_name, rf, expr, me, iafc, window, points_per_series);
    qt.done();
    rv
}

#[allow(clippy::too_many_arguments)]
fn fetch_and_rollup(
    qt: &Tracer,
    ec: &EvalConfig,
    func_name: &str,
    rf: RollupFunc,
    expr: &Expr,
    me: &MetricExpr,
    iafc: Option<&IncrementalAggrFuncContext>,
    window: i64,
    points_per_series: i64,
) -> Result<Vec<Timeseries>> {
    if window < 0 {
        return Ok(Vec::new());
    }
    // Obtain the rollup configs before fetching data, so type errors are caught earlier.
    let shared_timestamps = get_timestamps(ec.start, ec.end, ec.step, ec.max_points_per_series);
    let (pre_func, rcs) = get_rollup_configs(
        func_name,
        rf,
        expr,
        ec.start,
        ec.end,
        ec.step,
        ec.max_points_per_series,
        window,
        ec.lookback_delta,
        shared_timestamps.clone(),
    )?;

    let tag_filterss = join_tag_filterss(to_tag_filterss(&me.label_filterss), ec.enforced_tag_filterss.clone());
    let mut min_timestamp = ec.start;
    if need_silence_interval(func_name) {
        min_timestamp = min_timestamp.wrapping_sub(max_silence_interval());
    }
    min_timestamp = min_timestamp.wrapping_sub(window.max(ec.step));
    let sq = SearchQuery {
        merge_label: Arc::clone(&ec.merge_latest_label),
        ..SearchQuery::new(ec.tenants.clone(), min_timestamp, ec.end, tag_filterss, ec.max_series)
    };
    let rss = ec.storage()?.search(qt, &sq, &ec.deadline, &ec.partial)?;
    let rss_len = rss.len();
    if rss_len == 0 {
        return Ok(Vec::new());
    }
    ec.add_series_fetched(rss_len);

    // Verify the series fit the available memory during the rollup calculations.
    let mut series_len = rss_len;
    if let Some(iafc) = iafc {
        // Incremental aggregates hold only one series per CPU in memory, besides the output
        // groups, whose number is guessed for a non-empty group list.
        series_len = cgroup::available_cpus();
        let ae = iafc.expr();
        if !ae.modifier.op.is_empty() {
            let groups = if ae.limit > 0 { usize::try_from(ae.limit).unwrap_or(usize::MAX) } else { 1000 };
            series_len = series_len.saturating_mul(groups);
        }
        // The number of output series is limited by the number of input series.
        series_len = series_len.min(rss_len);
    }
    let series_count = series_len.saturating_mul(rcs.len());
    let rollup_points = mul_no_overflow(points_per_series, series_count as i64);
    let memory_size = sum_no_overflow(mul_no_overflow(series_len as i64, 1000), mul_no_overflow(rollup_points, 16));
    let log_limit = LOG_QUERY_MEMORY_USAGE.get().n;
    if log_limit > 0 && memory_size > log_limit {
        MEMORY_INTENSIVE_QUERIES.inc();
        let request_uri = ec.get_request_uri.as_ref().map_or_else(String::new, |f| f());
        warnf!(
            "remoteAddr={}, requestURI={}: the {} requires {} bytes of memory for processing; logging this query, since it exceeds the -search.logQueryMemoryUsage={}; the query selects {} time series and generates {} points across all the time series; try reducing the number of selected time series",
            ec.quoted_remote_addr,
            request_uri,
            expr,
            memory_size,
            log_limit,
            series_count,
            rollup_points
        );
    }
    let step_secs = format_g(ec.step as f64 / 1e3);
    let max_memory = MAX_MEMORY_PER_QUERY.get().n;
    if max_memory > 0 && memory_size > max_memory {
        bail!(
            "not enough memory for processing {expr}, which returns {rollup_points} data points across {series_count} time series with {points_per_series} points in each time series according to -search.maxMemoryPerQuery={max_memory}; requested memory: {memory_size} bytes; possible solutions are: reducing the number of matching time series; increasing `step` query arg (step={step_secs}s); increasing -search.maxMemoryPerQuery"
        );
    }
    if !ROLLUP_MEMORY_LIMITER.get(memory_size as u64) {
        bail!(
            "not enough memory for processing {expr}, which returns {rollup_points} data points across {series_count} time series with {points_per_series} points in each time series; total available memory for concurrent requests: {} bytes; requested memory: {} bytes; possible solutions are: reducing the number of matching time series; increasing `step` query arg (step={step_secs}s); switching to node with more RAM; increasing -memory.allowedPercent",
            ROLLUP_MEMORY_LIMITER.max_size,
            memory_size as u64
        );
    }
    let _reserved = Reserved(memory_size as u64);
    if let Some(qs) = &ec.query_stats {
        qs.add_memory_usage(memory_size);
    }
    qt.printf(format_args!(
        "the rollup evaluation needs an estimated {memory_size} bytes of RAM for {series_len} series and {points_per_series} points per series (summary {rollup_points} points)"
    ));

    let rollup = Rollup {
        func_name,
        keep_metric_names: get_keep_metric_names(expr),
        rcs: &rcs,
        shared_timestamps: &shared_timestamps,
    };
    let workers = ec.max_workers()?;
    match iafc {
        Some(iafc) => rollup_with_incremental_aggregate(qt, &rollup, pre_func, iafc, rss, workers),
        None => rollup_no_incremental_aggregate(qt, &rollup, pre_func, rss, workers),
    }
}

/// Removes Prometheus staleness marks, so rollup functions don't see NaN values.
/// `default_rollup` needs them for staleness detection and `stale_samples_over_time` counts them.
fn drop_stale_nans(func_name: &str, series: &mut Series) {
    if *NO_STALE_MARKERS.get() || func_name == "default_rollup" || func_name == "stale_samples_over_time" {
        return;
    }
    let Some(first) = series.values.iter().position(|&v| is_stale_nan(v)) else { return };
    let mut n = first;
    for i in first + 1..series.values.len() {
        let v = series.values[i];
        if !is_stale_nan(v) {
            series.values[n] = v;
            series.timestamps[n] = series.timestamps[i];
            n += 1;
        }
    }
    series.values.truncate(n);
    series.timestamps.truncate(n);
}

fn describe(rcs: &[RollupConfig]) -> String {
    let parts: Vec<String> = rcs.iter().map(ToString::to_string).collect();
    format!("[{}]", parts.join(" "))
}

fn rollup_with_incremental_aggregate(
    qt: &Tracer,
    rollup: &Rollup,
    pre_func: PreFunc,
    iafc: &IncrementalAggrFuncContext,
    rss: Box<dyn SeriesSet>,
    workers: usize,
) -> Result<Vec<Timeseries>> {
    let name = &iafc.expr().name;
    let qt = if qt.enabled() {
        qt.new_child(format_args!(
            "rollup {}() with incremental aggregation {name}() over {} series; rollupConfigs={}",
            rollup.func_name,
            rss.len(),
            describe(rollup.rcs)
        ))
    } else {
        qt.clone()
    };
    let samples_scanned = AtomicU64::new(0);
    // The output of a single series, reused by the following series of the same worker.
    let scratch: Vec<CachePadded<Mutex<Timeseries>>> =
        (0..workers).map(|_| CachePadded(Mutex::new(Timeseries::default()))).collect();
    let rv = rss.run_parallel(&qt, &|series, worker_id| {
        drop_stale_nans(rollup.func_name, series);
        pre_func.apply(&mut series.values, &series.timestamps);
        let mut ts = scratch[worker_id].0.lock();
        let mut n = 0;
        for rc in rollup.rcs {
            if let Some(mut tsm) = rollup.timeseries_map(&series.metric_name) {
                n += rc.exec_timeseries_map(&mut tsm, &series.values, &series.timestamps);
                let mut tss = Vec::new();
                tsm.append_timeseries_to(&mut tss);
                for ts in &mut tss {
                    iafc.update_timeseries(ts, worker_id);
                }
                continue;
            }
            n += rollup.exec(rc, &mut ts, &series.metric_name, &series.values, &series.timestamps);
            iafc.update_timeseries(&mut ts, worker_id);
        }
        samples_scanned.fetch_add(n, Ordering::Relaxed);
        Ok(())
    });
    if let Err(err) = rv {
        qt.done();
        return Err(err);
    }
    let tss = iafc.finalize_timeseries();
    let samples_scanned = samples_scanned.into_inner();
    ROWS_SCANNED_PER_QUERY.update(samples_scanned as f64);
    qt.donef(format_args!("series after aggregation with {name}(): {}; samplesScanned={samples_scanned}", tss.len()));
    Ok(tss)
}

fn rollup_no_incremental_aggregate(
    qt: &Tracer,
    rollup: &Rollup,
    pre_func: PreFunc,
    rss: Box<dyn SeriesSet>,
    workers: usize,
) -> Result<Vec<Timeseries>> {
    let series_len = rss.len();
    let qt = if qt.enabled() {
        qt.new_child(format_args!(
            "rollup {}() over {series_len} series; rollupConfigs={}",
            rollup.func_name,
            describe(rollup.rcs)
        ))
    } else {
        qt.clone()
    };
    let samples_scanned = AtomicU64::new(0);
    let series_by_worker = SeriesByWorker::new(workers);
    let rv = rss.run_parallel(&qt, &|series, worker_id| {
        drop_stale_nans(rollup.func_name, series);
        pre_func.apply(&mut series.values, &series.timestamps);
        let mut dst = series_by_worker.lock(worker_id);
        let n = rollup.append(&mut dst, &series.metric_name, &series.values, &series.timestamps);
        samples_scanned.fetch_add(n, Ordering::Relaxed);
        Ok(())
    });
    if let Err(err) = rv {
        qt.done();
        return Err(err);
    }
    let tss = series_by_worker.into_series(series_len.saturating_mul(rollup.rcs.len()));
    let samples_scanned = samples_scanned.into_inner();
    ROWS_SCANNED_PER_QUERY.update(samples_scanned as f64);
    qt.donef(format_args!("samplesScanned={samples_scanned}"));
    Ok(tss)
}
