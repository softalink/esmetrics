//! The handlers of `/api/v1/query` and `/api/v1/query_range`.
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use esm_http::httpserver::{self, Request, ResponseWriter, invalid_param_error};
use esm_http::httputil;
use esm_promql::product::PartialResponse;
use esm_promql::promql::parser::{RollupParts, is_metric_selector_with_rollup, is_rollup};
use esm_promql::promql::{
    EvalConfig, QueryStats, QueryStorage, Timeseries, adjust_start_end, exec, is_cacheable_time_range,
    validate_max_points_per_series,
};
use esm_promql::searchutil::{Deadline, get_deadline_for_export, get_deadline_for_query, join_tag_filterss};
use esm_promql::storage::TagFilter;
use esm_runtime::flag;
use esm_runtime::gofmt::Quoted;
use esm_runtime::querytracer::Tracer;

use super::errors::to_http_error;
use super::expand_with_exprs::check_query_len;
use super::export::{ExportArgs, export};
use super::params::{
    CommonParams, get_deadline, get_etfs, get_latency_offset_milliseconds, get_max_lookback, get_round_digits,
    get_tag_filterss_from_matches,
};
use super::responses::{Response, write_query_range_response, write_query_response};
use super::{DEFAULT_STEP, DurationUpdater, StartTime, series_limit, with_cancel};
use crate::metric::summary;
use crate::netstorage::NetStorage;
use crate::product::max_series_per_query;

flag!(MAX_STEP_FOR_POINTS_ADJUSTMENT: Duration, "search.maxStepForPointsAdjustment", Duration::from_secs(60),
    "The maximum step when /api/v1/query_range handler adjusts points with timestamps closer than -search.latencyOffset to the current time. The adjustment is needed because such points may contain incomplete data");
flag!(MAX_POINTS_PER_TIMESERIES: i64, "search.maxPointsPerTimeseries", 30_000,
    "The maximum points per a single timeseries returned from /api/v1/query_range. This option doesn't limit the number of scanned raw samples in the database. The main purpose of this option is to limit the number of per-series points returned to graphing UI such as VMUI or Grafana. There is no sense in setting this limit to values bigger than the horizontal resolution of the graph. See also -search.maxResponseSeries");

summary!(QUERY_DURATION, r#"vm_request_duration_seconds{path="/api/v1/query"}"#);
summary!(QUERY_RANGE_DURATION, r#"vm_request_duration_seconds{path="/api/v1/query_range"}"#);

/// What all the queries need.
struct QueryContext<'a> {
    ns: &'a Arc<NetStorage>,
    qt: &'a Tracer,
    start_time: StartTime,
}

/// The time grid of a query.
struct Grid {
    start: i64,
    end: i64,
    step: i64,
    lookback_delta: i64,
}

fn get_query(r: &mut Request) -> Result<String> {
    let query = r.form_value("query").to_owned();
    if query.is_empty() {
        return Err(invalid_param_error(anyhow!("missing `query` arg")));
    }
    Ok(query)
}

/// What [`EvalConfig`] takes from the request.
struct QueryArgs {
    request_uri: String,
    quoted_remote_addr: String,
    may_cache: bool,
    optimize_repeated_binary_op_subexprs: bool,
    round_digits: i32,
    merge_latest_label: Arc<str>,
}

impl QueryArgs {
    fn new(r: &mut Request) -> Self {
        Self {
            request_uri: httpserver::get_request_uri(r),
            quoted_remote_addr: httpserver::get_quoted_remote_addr(r),
            may_cache: !httputil::get_bool(r, "nocache"),
            optimize_repeated_binary_op_subexprs: false,
            round_digits: get_round_digits(r),
            merge_latest_label: r.form_value("merge_latest_label").into(),
        }
    }
}

/// Finds the tenants to query, which may take requests to the storage.
fn new_eval_config(
    ctx: &QueryContext,
    args: QueryArgs,
    deadline: &Deadline,
    grid: &Grid,
    etfs: Vec<Vec<TagFilter>>,
) -> Result<EvalConfig> {
    let may_cache = args.may_cache && is_cacheable_time_range(grid.start, grid.end, grid.step);
    let (tenants, enforced_tag_filterss) =
        ctx.ns.query_tenants(ctx.qt, deadline, (grid.start, grid.end), etfs.clone(), may_cache)?;
    Ok(EvalConfig {
        deadline: deadline.clone(),
        start: grid.start,
        end: grid.end,
        step: grid.step,
        max_series: max_series_per_query(),
        max_points_per_series: series_limit(*MAX_POINTS_PER_TIMESERIES.get()),
        quoted_remote_addr: args.quoted_remote_addr,
        may_cache: args.may_cache,
        optimize_repeated_binary_op_subexprs: args.optimize_repeated_binary_op_subexprs,
        lookback_delta: grid.lookback_delta,
        round_digits: args.round_digits,
        enforced_tag_filterss,
        cache_tag_filters: etfs,
        get_request_uri: Some(Arc::new(move || args.request_uri.clone())),
        query_stats: None,
        merge_latest_label: args.merge_latest_label,
        storage: Some(Arc::clone(ctx.ns) as Arc<dyn QueryStorage>),
        ..EvalConfig::new(tenants)
    })
}

/// The result of a query with what the response tells about it.
struct QueryResult {
    series: Vec<Timeseries>,
    stats: Arc<QueryStats>,
    partial: PartialResponse,
}

/// Executes the query, stopping it if the client disconnects. `context` describes the errors of the execution.
#[expect(clippy::too_many_arguments, reason = "the arguments of the two callers")]
fn exec_query(
    ctx: &QueryContext,
    args: QueryArgs,
    grid: &Grid,
    etfs: Vec<Vec<TagFilter>>,
    query: &str,
    is_first_point_only: bool,
    r: &mut Request,
    context: impl FnOnce(anyhow::Error) -> anyhow::Error,
) -> Result<QueryResult> {
    let deadline = get_deadline(r, ctx.start_time, get_deadline_for_query);
    with_cancel(r, &deadline, || {
        let mut ec = new_eval_config(ctx, args, &deadline, grid, etfs)?;
        let stats = Arc::new(QueryStats::new(query, &ec));
        ec.query_stats = Some(Arc::clone(&stats));
        let series = exec(ctx.qt, &ec, query, is_first_point_only);
        Ok(QueryResult { series: series.map_err(|e| context(to_http_error(e)))?, stats, partial: ec.partial })
    })
}

/// Handles `/api/v1/query`.
///
/// See <https://prometheus.io/docs/prometheus/latest/querying/api/#instant-queries>
pub fn query_handler(
    ns: &Arc<NetStorage>,
    qt: &Tracer,
    start_time: StartTime,
    w: &mut ResponseWriter,
    r: &mut Request,
) -> Result<()> {
    let _duration = DurationUpdater(&QUERY_DURATION, start_time);
    let ctx = QueryContext { ns, qt, start_time };
    let ct = start_time.millis();
    let query = get_query(r)?;
    let start = httputil::get_time(r, "time", ct).map_err(invalid_param_error)?;
    let lookback_delta = get_max_lookback(r).map_err(invalid_param_error)?;
    let mut step = httputil::get_duration(r, "step", lookback_delta).map_err(invalid_param_error)?;
    if step <= 0 {
        step = DEFAULT_STEP;
    }
    check_query_len(&query)?;
    let etfs = get_etfs(r).map_err(invalid_param_error)?;
    let grid = Grid { start, end: start, step, lookback_delta };
    if let Some(parts) = is_metric_selector_with_rollup(&query) {
        return export_selector(&ctx, w, r, &query, &parts, &grid, etfs);
    }
    if let Some(parts) = is_rollup(&query) {
        return query_rollup(&ctx, w, r, &query, &parts, grid, etfs);
    }
    instant_query(&ctx, w, r, &query, grid, etfs)
}

fn window_error(query: &str) -> impl Fn(anyhow::Error) -> anyhow::Error {
    move |e| invalid_param_error(e.context(format!("cannot parse lookbehind window in square brackets at {query}")))
}

/// Returns raw samples for `selector[window] offset offset`.
fn export_selector(
    ctx: &QueryContext,
    w: &mut ResponseWriter,
    r: &mut Request,
    query: &str,
    parts: &RollupParts,
    grid: &Grid,
    etfs: Vec<Vec<TagFilter>>,
) -> Result<()> {
    let window = parts.window.non_negative_duration(grid.step).map_err(window_error(query))?;
    let offset = parts.offset.as_ref().map_or(0, |offset| offset.duration(grid.step));
    let end = grid.start.wrapping_sub(offset);
    // Do not include the sample at the lower boundary of the window, as Prometheus does.
    let start = end.wrapping_sub(window).wrapping_add(1);
    let end = end.max(start);
    let child_query = &parts.child_query;
    let filterss = get_tag_filterss_from_matches(&[child_query]).map_err(invalid_param_error)?;
    let filterss = join_tag_filterss(filterss, etfs);
    let cp = CommonParams { start, end, current_timestamp: 0, filterss };
    let deadline = get_deadline(r, ctx.start_time, get_deadline_for_export);
    let args = ExportArgs { format: "promapi".to_owned(), ..ExportArgs::default() };
    with_cancel(r, &deadline, || export(ctx.ns, ctx.qt, &deadline, w, &cp, &args)).with_context(|| {
        format!(
            "error when exporting data for query={} on the time range (start={start}, end={end})",
            Quoted(child_query)
        )
    })
}

/// Evaluates `query[window:step] offset offset` as a range query.
fn query_rollup(
    ctx: &QueryContext,
    w: &mut ResponseWriter,
    r: &mut Request,
    query: &str,
    parts: &RollupParts,
    mut grid: Grid,
    etfs: Vec<Vec<TagFilter>>,
) -> Result<()> {
    let child_query = &parts.child_query;
    check_query_len(child_query)?;
    if let Some(step) = &parts.step {
        let new_step = step
            .non_negative_duration(grid.step)
            .map_err(|e| invalid_param_error(e.context(format!("cannot parse step in square brackets at {query}"))))?;
        if new_step > 0 {
            grid.step = new_step;
        }
    }
    let window = parts.window.non_negative_duration(grid.step).map_err(window_error(query))?;
    let offset = parts.offset.as_ref().map_or(0, |offset| offset.duration(grid.step));
    grid.end = grid.start.wrapping_sub(offset);
    grid.start = grid.end.wrapping_sub(window);
    let (start, end, step) = (grid.start, grid.end, grid.step);
    range_query(ctx, w, r, child_query, grid, etfs).with_context(|| {
        format!(
            "error when executing query={} on the time range (start={start}, end={end}, step={step})",
            Quoted(child_query)
        )
    })
}

fn instant_query(
    ctx: &QueryContext,
    w: &mut ResponseWriter,
    r: &mut Request,
    query: &str,
    mut grid: Grid,
    etfs: Vec<Vec<TagFilter>>,
) -> Result<()> {
    let ct = ctx.start_time.millis();
    let mut query_offset = get_latency_offset_milliseconds(r).map_err(invalid_param_error)?;
    let start = grid.start;
    if !httputil::get_bool(r, "nocache") && ct - start < query_offset && start - ct < query_offset {
        // Adjust the time only if the `nocache` arg isn't set.
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/241
        grid.start = ct - query_offset;
        query_offset = start - grid.start;
    } else {
        query_offset = 0;
    }
    grid.end = grid.start;
    let (start, step) = (grid.start, grid.step);
    let context = |e: anyhow::Error| {
        e.context(format!("error when executing query={} for (time={start}, step={step})", Quoted(query)))
    };
    let args = QueryArgs::new(r);
    let mut result = exec_query(ctx, args, &grid, etfs, query, true, r, context)?;
    let series = &mut result.series;
    if query_offset > 0
        && let Some(first) = series.first()
    {
        // All the series have the same single timestamp.
        let timestamps: Arc<[i64]> = first.timestamps.iter().map(|ts| ts + query_offset).collect();
        series.iter_mut().for_each(|ts| ts.timestamps = Arc::clone(&timestamps));
    }
    let mut rw = Response::json(w);
    let qt_done = || ctx.qt.donef(format_args!("query={query}, time={start}: series={}", result.series.len()));
    write_query_response(&mut rw, &result.partial, &result.series, ctx.qt, qt_done, &result.stats);
    rw.finish().context("cannot flush query response to remote client")
}

/// Handles `/api/v1/query_range`.
///
/// See <https://prometheus.io/docs/prometheus/latest/querying/api/#range-queries>
pub fn query_range_handler(
    ns: &Arc<NetStorage>,
    qt: &Tracer,
    start_time: StartTime,
    w: &mut ResponseWriter,
    r: &mut Request,
) -> Result<()> {
    let _duration = DurationUpdater(&QUERY_RANGE_DURATION, start_time);
    let ctx = QueryContext { ns, qt, start_time };
    let ct = start_time.millis();
    let query = get_query(r)?;
    check_query_len(&query)?;
    let start = httputil::get_time(r, "start", ct - DEFAULT_STEP).map_err(invalid_param_error)?;
    let end = httputil::get_time(r, "end", ct).map_err(invalid_param_error)?;
    let step = httputil::get_duration(r, "step", DEFAULT_STEP).map_err(invalid_param_error)?;
    let etfs = get_etfs(r).map_err(invalid_param_error)?;
    let lookback_delta = get_max_lookback(r).map_err(invalid_param_error)?;
    range_query(&ctx, w, r, &query, Grid { start, end, step, lookback_delta }, etfs).with_context(|| {
        format!(
            "error when executing query={} on the time range (start={start}, end={end}, step={step})",
            Quoted(&query)
        )
    })
}

/// `queryRangeHandler`
fn range_query(
    ctx: &QueryContext,
    w: &mut ResponseWriter,
    r: &mut Request,
    query: &str,
    mut grid: Grid,
    etfs: Vec<Vec<TagFilter>>,
) -> Result<()> {
    let ct = ctx.start_time.millis();
    if grid.start > grid.end {
        grid.end = grid.start.wrapping_add(DEFAULT_STEP);
    }
    let max_points = series_limit(*MAX_POINTS_PER_TIMESERIES.get());
    validate_max_points_per_series(grid.start, grid.end, grid.step, max_points)
        .map_err(|e| anyhow!("{e:#}; (see -search.maxPointsPerTimeseries command-line flag)"))?;
    if !httputil::get_bool(r, "nocache") {
        (grid.start, grid.end) = adjust_start_end(grid.start, grid.end, grid.step);
    }
    let Grid { start, end, step, .. } = grid;
    let optimize_repeated_binary_op_subexprs = httputil::get_bool(r, "optimize_repeated_binary_op_subexprs");
    let args = QueryArgs { optimize_repeated_binary_op_subexprs, ..QueryArgs::new(r) };
    let mut result = exec_query(ctx, args, &grid, etfs, query, false, r, |e| e)?;
    if i128::from(step) < MAX_STEP_FOR_POINTS_ADJUSTMENT.get().as_millis() as i128 {
        let query_offset = get_latency_offset_milliseconds(r).map_err(invalid_param_error)?;
        if ct - query_offset < end {
            adjust_last_points(&mut result.series, ct - query_offset, ct + step);
        }
    }
    // Remove NaN values as Prometheus does.
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/153
    remove_empty_values_and_timeseries(&mut result.series);

    let mut rw = Response::json(w);
    let qt_done = || {
        ctx.qt.donef(format_args!(
            "start={start}, end={end}, step={step}, query={}: series={}",
            Quoted(query),
            result.series.len()
        ));
    };
    write_query_range_response(&mut rw, &result.partial, &result.series, ctx.qt, qt_done, &result.stats);
    rw.finish().context("cannot send query range response to remote client")
}

fn remove_empty_values_and_timeseries(tss: &mut Vec<Timeseries>) {
    for ts in tss.iter_mut() {
        if !ts.values.iter().any(|v| v.is_nan()) {
            continue;
        }
        // The timestamps may be shared among multiple series, so they aren't modified in place.
        ts.timestamps = ts.timestamps.iter().zip(&ts.values).filter(|(_, v)| !v.is_nan()).map(|(&t, _)| t).collect();
        ts.values.retain(|v| !v.is_nan());
    }
    tss.retain(|ts| !ts.values.is_empty());
}

/// Substitutes the values on the time range `(start..end]` with the previous value, since they may
/// be calculated from incomplete data.
fn adjust_last_points(tss: &mut [Timeseries], start: i64, end: i64) {
    for ts in tss {
        if ts.timestamps.last().is_some_and(|&t| t > end) {
            // It looks like the `offset` is used in the query, which shifts the time range beyond the `end`.
            // It is unclear which points may be incomplete then.
            // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/625
            continue;
        }
        let i = ts.timestamps.iter().rposition(|&t| t <= start).map_or(0, |i| i + 1);
        let last_value = if i > 0 { ts.values[i - 1] } else { f64::NAN };
        ts.values[i..].fill(last_value);
    }
}

#[cfg(test)]
#[path = "query_tests.rs"]
mod tests;
