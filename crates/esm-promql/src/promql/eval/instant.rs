//! Instant rollups (`start == end`) accelerated with cached results.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow};
use esm_runtime::querytracer::Tracer;
use esm_runtime::{clock, flag, gofmt, panicf};
use metricsql::{BinaryOpExpr, Expr, FuncExpr, MetricExpr, NumberExpr, RollupExpr};

use super::eval_expr;
use super::fetch::eval_rollup_func_no_cache;
use crate::product::CACHE_TIMESTAMP_OFFSET;
use crate::promql::aggr_incremental::IncrementalAggrFuncContext;
use crate::promql::eval_config::EvalConfig;
use crate::promql::rollup::RollupFunc;
use crate::promql::rollup_result_cache;
use crate::promql::timeseries::{Timeseries, marshal_metric_name_sorted};
use crate::storage::timestamp_to_human_readable_format as human;

flag!(pub MIN_WINDOW_FOR_INSTANT_ROLLUP_OPTIMIZATION: Duration, "search.minWindowForInstantRollupOptimization",
    Duration::from_secs(3 * 3600),
    "Enable cache-based optimization for repeated queries to /api/v1/query (aka instant queries), which contain rollup functions with lookbehind window exceeding the given value");

/// How the cached result of a window is combined with the results of the two short windows
/// at its ends.
#[derive(Clone, Copy)]
enum Combine {
    Max,
    Min,
    Sum,
}

struct InstantRollup<'a> {
    ec: &'a EvalConfig,
    func_name: &'a str,
    rf: RollupFunc,
    expr: &'a Expr,
    me: &'a MetricExpr,
    iafc: Option<&'a IncrementalAggrFuncContext<'a>>,
    window: i64,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn eval_instant_rollup(
    qt: &Tracer,
    ec: &EvalConfig,
    func_name: &str,
    rf: RollupFunc,
    expr: &Expr,
    me: &MetricExpr,
    iafc: Option<&IncrementalAggrFuncContext>,
    window: i64,
) -> Result<Vec<Timeseries>> {
    if ec.start != ec.end {
        panicf!("BUG: evalInstantRollup cannot be called on non-empty time range; got {}", ec.time_range_string());
    }
    let ir = InstantRollup { ec, func_name, rf, expr, me, iafc, window };
    if !qt.enabled() {
        return ir.eval(qt);
    }
    let qt = qt.new_child(format_args!("instant rollup {expr}; time={}, window={window}", human(ec.start)));
    let rv = ir.eval(&qt);
    qt.done();
    rv
}

impl InstantRollup<'_> {
    fn eval_at(&self, qt: &Tracer, timestamp: i64, window: i64) -> Result<Vec<Timeseries>> {
        let mut ec = self.ec.copy();
        ec.start = timestamp;
        ec.end = timestamp;
        eval_rollup_func_no_cache(qt, &ec, self.func_name, self.rf.clone(), self.expr, self.me, self.iafc, window, 1)
    }

    fn eval_without_cache(&self, qt: &Tracer) -> Result<Vec<Timeseries>> {
        self.eval_at(qt, self.ec.start, self.window)
    }

    fn too_big_offset(&self, offset: i64) -> bool {
        offset >= (self.window / 2).min(1800 * 1000)
    }

    fn delete_cached_series(&self, qt: &Tracer) {
        rollup_result_cache::global().delete_instant_values(qt, self.ec, self.expr, self.window);
    }

    /// Returns the cached values of the window ending `offset` before the requested time,
    /// populating the cache if needed. The offset is 0 if the values are the final result.
    fn get_cached_series(&self, qt: &Tracer) -> Result<(Vec<Timeseries>, i64)> {
        let (ec, expr, window) = (self.ec, self.expr, self.window);
        let timestamp = ec.start;
        let cache = rollup_result_cache::global();
        let metrics = rollup_result_cache::metrics();
        metrics.requests.inc();
        loop {
            let tss_cached = cache.get_instant_values(qt, ec, expr, window);
            let Some(cached_timestamp) = tss_cached.first().map(|ts| ts.timestamps[0]) else {
                metrics.misses.inc();
                // Re-populate the missing data.
                let cache_timestamp_offset = *CACHE_TIMESTAMP_OFFSET.get();
                let mut start = (clock::now_secs() * 1000) as i64 - cache_timestamp_offset.as_millis() as i64;
                let mut offset = timestamp.wrapping_sub(start);
                if offset < 0 {
                    start = timestamp;
                    offset = 0;
                }
                if self.too_big_offset(offset) {
                    qt.printf(format_args!(
                        "cannot apply instant rollup optimization because the -search.cacheTimestampOffset={} is too big for the requested time={} and window={window}",
                        gofmt::format_duration(cache_timestamp_offset),
                        human(timestamp)
                    ));
                    return Ok((self.eval_without_cache(qt)?, 0));
                }
                qt.printf(format_args!(
                    "calculating the rollup at time={}, because it is missing in the cache",
                    human(start)
                ));
                let mut tss = self.eval_at(qt, start, window)?;
                if has_duplicate_series(&mut tss) {
                    qt.printf(format_args!(
                        "cannot apply instant rollup optimization because the result contains duplicate series"
                    ));
                    return Ok((self.eval_without_cache(qt)?, 0));
                }
                // Go caches incomplete values here, and then takes them for complete ones.
                if !ec.partial.is_set() {
                    cache.put_instant_values(qt, ec, expr, window, &mut tss);
                }
                return Ok((tss, offset));
            };
            // Verify whether it is OK to use the cached data.
            let offset = timestamp.wrapping_sub(cached_timestamp);
            if offset < 0 {
                qt.printf(format_args!(
                    "do not apply instant rollup optimization because the cached values have bigger timestamp={} than the requested one={}",
                    human(cached_timestamp),
                    human(timestamp)
                ));
                // Delete the outdated values, so the cache is re-populated with newer ones.
                self.delete_cached_series(qt);
                continue;
            }
            if self.too_big_offset(offset) {
                qt.printf(format_args!(
                    "do not apply instant rollup optimization because the offset={offset} between the requested timestamp and the cached values is too big comparing to window={window}"
                ));
                self.delete_cached_series(qt);
                continue;
            }
            metrics.partial_hits.inc();
            ec.add_series_fetched(tss_cached.len());
            return Ok((tss_cached, offset));
        }
    }

    fn eval(&self, qt: &Tracer) -> Result<Vec<Timeseries>> {
        let (ec, window) = (self.ec, self.window);
        if !ec.may_cache() {
            qt.printf(format_args!("do not apply instant rollup optimization because of disabled cache"));
            return self.eval_without_cache(qt);
        }
        let min_window = MIN_WINDOW_FOR_INSTANT_ROLLUP_OPTIMIZATION.get().as_millis() as i64;
        if window < min_window {
            qt.printf(format_args!(
                "do not apply instant rollup optimization because of too small window={window}; must be equal or bigger than {min_window}"
            ));
            return self.eval_without_cache(qt);
        }
        let aggr_name = self.iafc.map(|iafc| iafc.expr().name.as_str());
        let other_aggr = |wanted: &str| aggr_name.filter(|name| !name.eq_ignore_ascii_case(wanted));
        let skip = |what: &str, name: &str| {
            qt.printf(format_args!(
                "do not apply instant rollup optimization for {what}incremental aggregate {name}()"
            ));
            self.eval_without_cache(qt)
        };
        match self.func_name {
            "avg_over_time" => {
                if let Some(name) = aggr_name {
                    return skip("", name);
                }
                qt.printf(format_args!(
                    "optimized calculation for instant rollup avg_over_time(m[d]) as (sum_over_time(m[d]) / count_over_time(m[d]))"
                ));
                eval_expr(qt, ec, &self.avg_as_sum_by_count()?)
            }
            // The cached rate could be inaccurate in edge cases, so it is calculated from increase.
            "rate" => {
                if let Some(name) = other_aggr("sum") {
                    return skip("", name);
                }
                let how = if self.iafc.is_some() {
                    "optimized calculation for sum(rate(m[d])) as (sum(increase(m[d])) / d)"
                } else {
                    "optimized calculation for instant rollup rate(m[d]) as (increase(m[d]) / d)"
                };
                qt.printf(format_args!("{how}"));
                eval_expr(qt, ec, &self.rate_as_increase()?)
            }
            "max_over_time" => match other_aggr("max") {
                Some(name) => skip("non-max ", name),
                None => self.combine(qt, Combine::Max),
            },
            "min_over_time" => match other_aggr("min") {
                Some(name) => skip("non-min ", name),
                None => self.combine(qt, Combine::Min),
            },
            "count_eq_over_time" | "count_gt_over_time" | "count_le_over_time" | "count_ne_over_time"
            | "count_over_time" | "increase" | "increase_pure" | "sum_over_time" => match other_aggr("sum") {
                Some(name) => skip("non-sum ", name),
                None => self.combine(qt, Combine::Sum),
            },
            func_name => {
                qt.printf(format_args!("instant rollup optimization isn't implemented for {func_name}()"));
                self.eval_without_cache(qt)
            }
        }
    }

    /// Calculates `rf(m[window] @ timestamp)` from the cached `rf(m[window] @ (timestamp-offset))`
    /// and the cheaper `rf(m[offset] @ timestamp)` and `rf(m[offset] @ (timestamp-window))`.
    fn combine(&self, qt: &Tracer, combine: Combine) -> Result<Vec<Timeseries>> {
        let qt_child = qt.new_child(format_args!(
            "optimized calculation for instant rollup {} at time={} with lookbehind window={}",
            self.expr,
            human(self.ec.start),
            self.window
        ));
        let rv = self.combine_traced(qt, &qt_child, combine);
        qt_child.done();
        rv
    }

    fn combine_traced(&self, qt: &Tracer, qt_child: &Tracer, combine: Combine) -> Result<Vec<Timeseries>> {
        let timestamp = self.ec.start;
        let window = self.window;
        let (tss_cached, offset) = self.get_cached_series(qt_child)?;
        if offset == 0 {
            return Ok(tss_cached);
        }
        let mut tss_start = self.eval_at(qt_child, timestamp, offset)?;
        if has_duplicate_series(&mut tss_start) {
            qt_child.printf(format_args!(
                "cannot apply instant rollup optimization, since tssStart contains duplicate series"
            ));
            return self.eval_without_cache(qt_child);
        }
        let mut tss_end = self.eval_at(qt_child, timestamp.wrapping_sub(window), offset)?;
        if has_duplicate_series(&mut tss_end) {
            qt_child.printf(format_args!(
                "cannot apply instant rollup optimization, since tssEnd contains duplicate series"
            ));
            return self.eval_without_cache(qt_child);
        }
        let (tss, what) = match combine {
            Combine::Sum => return Ok(get_sum_instant_values(qt_child, tss_cached, tss_start, tss_end, timestamp)),
            Combine::Max => (get_max_instant_values(qt_child, tss_cached, tss_start, tss_end, timestamp), "bigger"),
            Combine::Min => (get_min_instant_values(qt_child, tss_cached, tss_start, tss_end, timestamp), "smaller"),
        };
        match tss {
            Some(tss) => Ok(tss),
            None => {
                qt_child.printf(format_args!(
                    "cannot apply instant rollup optimization, since tssEnd contains {what} values than tssCached"
                ));
                self.delete_cached_series(qt_child);
                self.eval_without_cache(qt)
            }
        }
    }

    fn func_and_rollup<'e>(&self, e: &'e Expr) -> Result<(&'e FuncExpr, RollupExpr)> {
        if let Expr::Func(fe) = e
            && let Some(Expr::Rollup(re)) = fe.args.first()
        {
            // Drop a possible offset from the rollup, since it is already applied.
            let mut re = re.clone();
            re.offset = None;
            return Ok((fe, re));
        }
        Err(anyhow!("BUG: unexpected expression for instant rollup optimization: {e}"))
    }

    fn avg_as_sum_by_count(&self) -> Result<Expr> {
        let (fe, arg) = self.func_and_rollup(self.expr)?;
        let func = |name: &str| {
            Expr::Func(FuncExpr {
                name: name.to_owned(),
                args: vec![Expr::Rollup(arg.clone())],
                keep_metric_names: fe.keep_metric_names,
            })
        };
        let mut be = BinaryOpExpr::new("/", func("sum_over_time"), func("count_over_time"));
        be.keep_metric_names = fe.keep_metric_names;
        Ok(Expr::BinaryOp(be))
    }

    fn rate_as_increase(&self) -> Result<Expr> {
        let (inner, afe) = match (self.iafc, self.expr) {
            (Some(_), Expr::AggrFunc(afe)) if !afe.args.is_empty() => (&afe.args[0], Some(afe)),
            (_, e) => (e, None),
        };
        let (fe, arg) = self.func_and_rollup(inner)?;
        let mut d = arg.window.as_ref().map_or(0, |w| w.duration(self.ec.step));
        if d == 0 {
            d = self.ec.step;
        }
        let increase = Expr::Func(FuncExpr {
            name: "increase".to_owned(),
            args: vec![Expr::Rollup(arg)],
            keep_metric_names: fe.keep_metric_names,
        });
        let (left, keep_metric_names) = match afe {
            Some(afe) => {
                let mut afe = afe.clone();
                afe.args = vec![increase];
                (Expr::AggrFunc(afe), true)
            }
            None => (increase, fe.keep_metric_names),
        };
        let mut be = BinaryOpExpr::new("/", left, Expr::Number(NumberExpr::new(d as f64 / 1000.0)));
        be.keep_metric_names = keep_metric_names;
        Ok(Expr::BinaryOp(be))
    }
}

/// Whether two series have the same name. The tags of the series are sorted.
pub(crate) fn has_duplicate_series(tss: &mut [Timeseries]) -> bool {
    if tss.len() <= 1 {
        return false;
    }
    let mut m = HashSet::with_capacity(tss.len());
    let mut key = Vec::new();
    tss.iter_mut().any(|ts| {
        key.clear();
        marshal_metric_name_sorted(&mut key, &mut ts.metric_name);
        !m.insert(key.clone())
    })
}

/// Series keyed by their names, kept in the order of insertion, so the output is deterministic.
#[derive(Default)]
struct ByName {
    index: HashMap<Vec<u8>, usize>,
    tss: Vec<Timeseries>,
    key: Vec<u8>,
}

impl ByName {
    fn find(&mut self, ts: &mut Timeseries) -> Option<usize> {
        self.key.clear();
        marshal_metric_name_sorted(&mut self.key, &mut ts.metric_name);
        self.index.get(&self.key).copied()
    }

    /// Stores `ts` under the key of the last [`Self::find`], replacing the series found by it.
    fn put(&mut self, found: Option<usize>, ts: Timeseries) {
        match found {
            Some(i) => self.tss[i] = ts,
            None => {
                self.index.insert(self.key.clone(), self.tss.len());
                self.tss.push(ts);
            }
        }
    }

    fn insert_unique(&mut self, mut ts: Timeseries) {
        if self.find(&mut ts).is_some() {
            panicf!("BUG: duplicate series found: {}", ts.metric_name);
        }
        self.put(None, ts);
    }

    /// Returns the series with the given timestamp set.
    fn into_instant_series(mut self, timestamp: i64) -> Vec<Timeseries> {
        let timestamps: Arc<[i64]> = Arc::from([timestamp]);
        for ts in &mut self.tss {
            ts.timestamps = timestamps.clone();
        }
        self.tss
    }
}

fn assert_instant_values(tss: &[Timeseries]) {
    for ts in tss {
        if ts.values.len() != 1 {
            panicf!("BUG: instant series must contain a single value; got {} values", ts.values.len());
        }
        if ts.timestamps.len() != 1 {
            panicf!("BUG: instant series must contain a single timestamp; got {} timestamps", ts.timestamps.len());
        }
    }
}

fn new_instant_trace(qt: &Tracer, what: &str, lens: [usize; 3], timestamp: i64) -> Tracer {
    let [cached, start, end] = lens;
    qt.new_child(format_args!(
        "calculate the {what} for instant values across series; cached={cached}, start={start}, end={end}, timestamp={timestamp}"
    ))
}

fn get_min_instant_values(
    qt: &Tracer,
    cached: Vec<Timeseries>,
    start: Vec<Timeseries>,
    end: Vec<Timeseries>,
    timestamp: i64,
) -> Option<Vec<Timeseries>> {
    let qt = new_instant_trace(qt, "minimum", [cached.len(), start.len(), end.len()], timestamp);
    let tss = get_min_max_instant_values(cached, start, end, timestamp, |a, b| if a < b { a } else { b });
    qt.printf(format_args!("resulting series={}; ok={}", tss.as_ref().map_or(0, Vec::len), tss.is_some()));
    qt.done();
    tss
}

fn get_max_instant_values(
    qt: &Tracer,
    cached: Vec<Timeseries>,
    start: Vec<Timeseries>,
    end: Vec<Timeseries>,
    timestamp: i64,
) -> Option<Vec<Timeseries>> {
    let qt = new_instant_trace(qt, "maximum", [cached.len(), start.len(), end.len()], timestamp);
    let tss = get_min_max_instant_values(cached, start, end, timestamp, |a, b| if a > b { a } else { b });
    qt.printf(format_args!("resulting series={}", tss.as_ref().map_or(0, Vec::len)));
    qt.done();
    tss
}

/// Returns `None` if the value at the end of the cached window could have been removed from it.
fn get_min_max_instant_values(
    cached: Vec<Timeseries>,
    start: Vec<Timeseries>,
    end: Vec<Timeseries>,
    timestamp: i64,
    f: impl Fn(f64, f64) -> f64,
) -> Option<Vec<Timeseries>> {
    assert_instant_values(&cached);
    assert_instant_values(&start);
    assert_instant_values(&end);

    let mut m = ByName::default();
    cached.into_iter().for_each(|ts| m.insert_unique(ts));

    // The values of the start series by their names.
    let mut m_start: HashMap<Vec<u8>, f64> = HashMap::with_capacity(start.len());
    for mut ts in start {
        let found = m.find(&mut ts);
        if m_start.insert(m.key.clone(), ts.values[0]).is_some() {
            panicf!("BUG: duplicate series found: {}", ts.metric_name);
        }
        match found {
            Some(i) if !m.tss[i].values[0].is_nan() => {
                if !ts.values[0].is_nan() {
                    m.tss[i].values[0] = f(ts.values[0], m.tss[i].values[0]);
                }
            }
            found => m.put(found, ts),
        }
    }

    for mut ts in end {
        let Some(i) = m.find(&mut ts) else { continue };
        let (cached, v) = (m.tss[i].values[0], ts.values[0]);
        if !cached.is_nan() && !v.is_nan() && v == f(v, cached) {
            match m_start.get(&m.key) {
                Some(&s) if !s.is_nan() && s == f(v, s) => {}
                _ => return None,
            }
        }
    }

    Some(m.into_instant_series(timestamp))
}

/// Returns `cached + start - end` per series.
pub(super) fn get_sum_instant_values(
    qt: &Tracer,
    cached: Vec<Timeseries>,
    start: Vec<Timeseries>,
    end: Vec<Timeseries>,
    timestamp: i64,
) -> Vec<Timeseries> {
    let qt = new_instant_trace(qt, "sum", [cached.len(), start.len(), end.len()], timestamp);

    assert_instant_values(&cached);
    assert_instant_values(&start);
    assert_instant_values(&end);

    let mut m = ByName::default();
    cached.into_iter().for_each(|ts| m.insert_unique(ts));

    for mut ts in start {
        match m.find(&mut ts) {
            Some(i) if !m.tss[i].values[0].is_nan() => {
                if !ts.values[0].is_nan() {
                    m.tss[i].values[0] += ts.values[0];
                }
            }
            found => m.put(found, ts),
        }
    }

    for mut ts in end {
        if let Some(i) = m.find(&mut ts)
            && !m.tss[i].values[0].is_nan()
            && !ts.values[0].is_nan()
        {
            m.tss[i].values[0] -= ts.values[0];
        }
    }

    let rvs = m.into_instant_series(timestamp);
    qt.printf(format_args!("resulting series={}", rvs.len()));
    qt.done();
    rvs
}
