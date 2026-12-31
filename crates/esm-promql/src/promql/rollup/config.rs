//! Rollup configuration and the loop over output points.
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use esm_runtime::{flag, panicf};
use metricsql::Expr;

use super::extrema::{rollup_max, rollup_min};
use super::factories::NewRollupFunc;
use super::funcs::*;
use super::names::{CAN_ADJUST_WINDOW, REMOVE_COUNTER_RESETS, samples_scanned_per_call};
use super::{RollupFunc, RollupFuncArg, TimeseriesMap, get_rollup_aggr_func_names};
use crate::gocompat::math::float_to_int;
use crate::gocompat::sort::sort_floats;
use crate::promql::aggr::quantile_sorted;
use crate::promql::eval_config::{get_timestamps, sum_no_overflow, validate_max_points_per_series};
use crate::storage::timestamp_to_human_readable_format;

flag!(pub MIN_STALENESS_INTERVAL: Duration, "search.minStalenessInterval", Duration::ZERO,
    "The minimum interval for staleness calculations. This flag could be useful for removing gaps on graphs generated from time series with irregular intervals between samples. See also '-search.maxStalenessInterval'");

/// Returns the constructor of the rollup function, or `None` if there is no such function.
pub fn get_rollup_func(func_name: &str) -> Option<NewRollupFunc> {
    use super::factories as f;
    use NewRollupFunc::{Custom, OneArg, OneOrTwoArgs, TwoArgs};
    use RollupFunc::Plain;
    let name = func_name.to_lowercase();
    Some(match name.as_str() {
        "aggr_over_time" => TwoArgs(Plain(rollup_fake)),
        "changes_prometheus" => OneArg(Plain(rollup_changes_prometheus)),
        "count_eq_over_time" => Custom(f::new_count_eq),
        "count_gt_over_time" => Custom(f::new_count_gt),
        "count_le_over_time" => Custom(f::new_count_le),
        "count_ne_over_time" => Custom(f::new_count_ne),
        "count_values_over_time" => Custom(f::new_count_values),
        "delta_prometheus" => OneArg(Plain(rollup_delta_prometheus)),
        "duration_over_time" => Custom(f::new_duration_over_time),
        "histogram_over_time" => OneArg(Plain(rollup_histogram)),
        "hoeffding_bound_lower" => Custom(f::new_hoeffding_bound_lower),
        "hoeffding_bound_upper" => Custom(f::new_hoeffding_bound_upper),
        "holt_winters" => Custom(f::new_holt_winters),
        "increase_prometheus" => OneArg(Plain(rollup_delta_prometheus)),
        "outlier_iqr_over_time" => OneArg(Plain(rollup_outlier_iqr)),
        "predict_linear" => Custom(f::new_predict_linear),
        "quantile_over_time" => Custom(f::new_quantile),
        "quantiles_over_time" => Custom(f::new_quantiles),
        "rate_prometheus" => OneArg(Plain(rollup_deriv_fast_prometheus)),
        "rollup"
        | "rollup_candlestick"
        | "rollup_delta"
        | "rollup_deriv"
        | "rollup_increase"
        | "rollup_rate"
        | "rollup_scrape_interval" => OneOrTwoArgs(Plain(rollup_fake)),
        "share_eq_over_time" => Custom(f::new_share_eq),
        "share_gt_over_time" => Custom(f::new_share_gt),
        "share_le_over_time" => Custom(f::new_share_le),
        "sum_eq_over_time" => Custom(f::new_sum_eq),
        "sum_gt_over_time" => Custom(f::new_sum_gt),
        "sum_le_over_time" => Custom(f::new_sum_le),
        // Only `aggr_over_time` knows it by this name.
        "iqr_over_time" => return None,
        _ => OneArg(rollup_aggr_func(&name)?),
    })
}

/// The functions which can be passed to `aggr_over_time()`.
pub(super) fn rollup_aggr_func(name: &str) -> Option<RollupFunc> {
    use RollupFunc::Plain;
    Some(match name {
        "absent_over_time" => Plain(rollup_absent),
        "ascent_over_time" => Plain(rollup_ascent_over_time),
        "avg_over_time" => RollupFunc::Avg,
        "changes" => Plain(rollup_changes),
        "count_over_time" => RollupFunc::Count,
        // decreases_over_time is the same as resets.
        "decreases_over_time" | "resets" => Plain(rollup_resets),
        "default_rollup" | "last_over_time" => RollupFunc::Last,
        "delta" | "increase" => RollupFunc::Delta,
        "deriv" => Plain(rollup_deriv_slow),
        "deriv_fast" | "rate" => RollupFunc::DerivFast,
        "descent_over_time" => Plain(rollup_descent_over_time),
        "distinct_over_time" => Plain(rollup_distinct),
        "first_over_time" => Plain(rollup_first),
        "geomean_over_time" => Plain(rollup_geomean),
        "idelta" => Plain(rollup_idelta),
        "ideriv" | "irate" => Plain(rollup_ideriv),
        "increase_pure" => Plain(rollup_increase_pure),
        "increases_over_time" => Plain(rollup_increases),
        "integrate" => Plain(rollup_integrate),
        "iqr_over_time" => Plain(rollup_outlier_iqr),
        "lag" => Plain(rollup_lag),
        "lifetime" => Plain(rollup_lifetime),
        "mad_over_time" => Plain(rollup_mad),
        "max_over_time" => RollupFunc::Max,
        "median_over_time" => Plain(rollup_median),
        "min_over_time" => RollupFunc::Min,
        "mode_over_time" => Plain(rollup_mode_over_time),
        "present_over_time" => Plain(rollup_present),
        "range_over_time" => Plain(rollup_range),
        "rate_over_sum" => Plain(rollup_rate_over_sum),
        "scrape_interval" => Plain(rollup_scrape_interval),
        "stale_samples_over_time" => Plain(rollup_stale_samples),
        "stddev_over_time" => Plain(rollup_stddev),
        "stdvar_over_time" => Plain(rollup_stdvar),
        "sum_over_time" => RollupFunc::Sum,
        "sum2_over_time" => Plain(rollup_sum2),
        "tfirst_over_time" => Plain(rollup_tfirst),
        // `timestamp` returns the timestamp of the last sample in the window, which handles
        // offsets and timestamps unaligned to the step properly.
        "timestamp" | "timestamp_with_name" | "tlast_over_time" => Plain(rollup_tlast),
        "tlast_change_over_time" => Plain(rollup_tlast_change),
        "tmax_over_time" => Plain(rollup_tmax),
        "tmin_over_time" => Plain(rollup_tmin),
        "zscore_over_time" => Plain(rollup_zscore_over_time),
        _ => return None,
    })
}

type PlainFunc = fn(&mut RollupFuncArg) -> f64;

#[derive(Clone, Copy, PartialEq)]
enum PreTransform {
    None,
    Deriv,
    Delta,
    ScrapeInterval,
}

/// Modifies the raw samples of a series before the rollup functions see them.
#[derive(Clone, Copy)]
pub struct PreFunc {
    /// The staleness interval for removing counter resets, if they must be removed.
    remove_counter_resets: Option<i64>,
    transform: PreTransform,
}

impl PreFunc {
    pub fn apply(&self, values: &mut [f64], timestamps: &[i64]) {
        if let Some(staleness) = self.remove_counter_resets {
            remove_counter_resets(values, timestamps, staleness);
        }
        match self.transform {
            PreTransform::None => {}
            PreTransform::Deriv => deriv_values(values, timestamps),
            PreTransform::Delta => delta_values(values),
            PreTransform::ScrapeInterval => {
                // Calculate intervals in seconds between samples.
                let mut prev = f64::NAN;
                for (v, &ts) in values.iter_mut().zip(timestamps) {
                    let secs = ts as f64 / 1000.0;
                    *v = secs - prev;
                    prev = secs;
                }
                // Overwrite the first NaN interval with the second one, so min, max and avg
                // rollups work properly, since they don't expect NaNs.
                if values.len() > 1 {
                    values[0] = values[1];
                }
            }
        }
    }
}

/// Returns the possible second arg (`min`, `max`, ...) of `rollup_func(q, tag)`,
/// which may be wrapped into an aggregate function.
fn get_rollup_tag(expr: &Expr) -> Result<Vec<u8>> {
    let expr = match expr {
        Expr::AggrFunc(af) => {
            if af.args.len() != 1 {
                panicf!("BUG: unexpected number of args to {}; got {}; want 1", expr, af.args.len());
            }
            &af.args[0]
        }
        e => e,
    };
    let Expr::Func(fe) = expr else {
        panicf!("BUG: unexpected expression; want *metricsql.FuncExpr; value: {}", expr);
    };
    if fe.args.len() < 2 {
        return Ok(Vec::new());
    }
    if fe.args.len() != 2 {
        bail!("unexpected number of args; got {}; want 2", fe.args.len());
    }
    let Expr::String(se) = &fe.args[1] else {
        bail!("unexpected rollup tag type: {}; expecting string", fe.args[1]);
    };
    if se.s.is_empty() {
        bail!("rollup tag cannot be empty");
    }
    Ok(se.s.clone())
}

fn quote_bytes(b: &[u8]) -> String {
    esm_runtime::gofmt::quote(&String::from_utf8_lossy(b))
}

/// Returns the pre-function and the rollup configs for the rollup function `func_name` in `expr`.
#[allow(clippy::too_many_arguments)]
pub fn get_rollup_configs(
    func_name: &str,
    rf: RollupFunc,
    expr: &Expr,
    start: i64,
    end: i64,
    step: i64,
    max_points_per_series: usize,
    window: i64,
    lookback_delta: i64,
    shared_timestamps: Arc<[i64]>,
) -> Result<(PreFunc, Vec<RollupConfig>)> {
    let func_name = func_name.to_lowercase();
    let func_name = func_name.as_str();

    // If set, the staleness interval must additionally account for the window, both for
    // window > stalenessInterval and because the window captures prevValue in doInternal
    // while removeCounterResets doesn't.
    let mut staleness_interval = lookback_delta;
    if staleness_interval != 0 {
        staleness_interval = sum_no_overflow(staleness_interval, window);
    }

    let mut pre_func = PreFunc {
        remove_counter_resets: REMOVE_COUNTER_RESETS.contains(&func_name).then_some(staleness_interval),
        transform: PreTransform::None,
    };
    let scanned = samples_scanned_per_call(func_name);
    let new_config = |rf: RollupFunc, tag_value: &str| RollupConfig {
        tag_value: tag_value.to_owned(),
        func: rf,
        start,
        end,
        step,
        window,
        max_points_per_series,
        may_adjust_window: CAN_ADJUST_WINDOW.contains(&func_name),
        lookback_delta,
        timestamps: shared_timestamps.clone(),
        is_default_rollup: func_name == "default_rollup",
        samples_scanned_per_call: scanned,
    };
    let invalid_args = || format!("invalid args for {expr}");

    let append_min_max_avg = |rcs: &mut Vec<RollupConfig>| -> Result<()> {
        let tag = get_rollup_tag(expr).with_context(invalid_args)?;
        match tag.as_slice() {
            b"min" => rcs.push(new_config(RollupFunc::Min, "")),
            b"max" => rcs.push(new_config(RollupFunc::Max, "")),
            b"avg" => rcs.push(new_config(RollupFunc::Avg, "")),
            b"" => {
                rcs.push(new_config(RollupFunc::Min, "min"));
                rcs.push(new_config(RollupFunc::Max, "max"));
                rcs.push(new_config(RollupFunc::Avg, "avg"));
            }
            _ => bail!("unexpected second arg for {expr}: {}; want `min`, `max` or `avg`", quote_bytes(&tag)),
        }
        Ok(())
    };
    let mut rcs = Vec::new();
    match func_name {
        "rollup" => append_min_max_avg(&mut rcs)?,
        "rollup_rate" | "rollup_deriv" => {
            pre_func.transform = PreTransform::Deriv;
            append_min_max_avg(&mut rcs)?;
        }
        "rollup_increase" | "rollup_delta" => {
            pre_func.transform = PreTransform::Delta;
            append_min_max_avg(&mut rcs)?;
        }
        "rollup_candlestick" => {
            let tag = get_rollup_tag(expr).with_context(invalid_args)?;
            let all: [(&str, PlainFunc); 4] =
                [("open", rollup_open), ("close", rollup_close), ("low", rollup_low), ("high", rollup_high)];
            if !tag.is_empty() && !all.iter().any(|(n, _)| n.as_bytes() == tag) {
                bail!("unexpected second arg for {expr}: {}; want `min`, `max` or `avg`", quote_bytes(&tag));
            }
            for (name, f) in all {
                if tag.is_empty() || name.as_bytes() == tag {
                    rcs.push(new_config(RollupFunc::Plain(f), name));
                }
            }
        }
        "rollup_scrape_interval" => {
            pre_func.transform = PreTransform::ScrapeInterval;
            append_min_max_avg(&mut rcs)?;
        }
        "aggr_over_time" => {
            let names = get_rollup_aggr_func_names(expr).with_context(|| format!("invalid args to {expr}"))?;
            for name in &names {
                if REMOVE_COUNTER_RESETS.contains(&name.as_str()) {
                    pre_func.remove_counter_resets = Some(staleness_interval);
                }
                let Some(rf) = rollup_aggr_func(name) else { bail!("BUG: unknown aggr func {name}") };
                rcs.push(new_config(rf, name));
            }
        }
        _ => rcs.push(new_config(rf, "")),
    }
    Ok((pre_func, rcs))
}

/// The configuration of a single rollup over a time grid.
#[derive(Clone)]
pub struct RollupConfig {
    /// Added as the `rollup` tag if non-empty.
    pub tag_value: String,

    pub func: RollupFunc,
    pub start: i64,
    pub end: i64,
    pub step: i64,
    pub window: i64,

    /// The maximum number of points per each series.
    pub max_points_per_series: usize,

    /// Whether the window may be adjusted to the interval between samples. This is needed for
    /// functions with `dt` in the denominator such as rate and deriv.
    pub may_adjust_window: bool,

    /// The output timestamps.
    pub timestamps: Arc<[i64]>,

    /// The analog to `-query.lookback-delta` from Prometheus.
    pub lookback_delta: i64,

    pub is_default_rollup: bool,

    /// The estimated number of samples scanned per call; 0 if all the passed samples are scanned.
    pub samples_scanned_per_call: u64,
}

impl Default for RollupConfig {
    fn default() -> Self {
        Self {
            tag_value: String::new(),
            func: RollupFunc::Last,
            start: 0,
            end: 0,
            step: 0,
            window: 0,
            max_points_per_series: 0,
            may_adjust_window: false,
            timestamps: Arc::default(),
            lookback_delta: 0,
            is_default_rollup: false,
            samples_scanned_per_call: 0,
        }
    }
}

impl fmt::Display for RollupConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "timeRange=[{}..{}], step={}, window={}, points={}",
            timestamp_to_human_readable_format(self.start),
            timestamp_to_human_readable_format(self.end),
            self.step,
            self.window,
            self.timestamps.len()
        )
    }
}

/// Returns the first index after `from` whose timestamp exceeds `t`, given that all the
/// timestamps before `from` don't exceed it. `hint` is the expected distance from `from`,
/// which is exact for regularly scraped series.
#[inline]
pub(super) fn advance(timestamps: &[i64], from: usize, t: i64, hint: usize) -> usize {
    let n = timestamps.len();
    let guess = (from + hint).min(n);
    if guess > from && timestamps[guess - 1] > t {
        return from + timestamps[from..guess - 1].partition_point(|&x| x <= t);
    }
    // Gallop forward from the guess.
    let mut lo = guess;
    let mut step = 1;
    while lo < n && timestamps[lo] <= t {
        let probe = lo + step;
        if probe >= n || timestamps[probe] > t {
            let end = probe.min(n);
            return lo + 1 + timestamps[lo + 1..end].partition_point(|&x| x <= t);
        }
        lo = probe + 1;
        step *= 2;
    }
    lo
}

impl RollupConfig {
    /// Returns the output timestamps for the time range and step of the config.
    pub fn get_timestamps(&self) -> Arc<[i64]> {
        get_timestamps(self.start, self.end, self.step, self.max_points_per_series)
    }

    /// Appends the rollups of the samples at `self.timestamps` to `dst` and returns the number
    /// of scanned samples.
    ///
    /// `timestamps` must be sorted and cover `[start - window ... end]`.
    pub fn exec(&self, dst: &mut Vec<f64>, values: &[f64], timestamps: &[i64]) -> u64 {
        self.do_internal(dst, None, values, timestamps)
    }

    /// Calculates the rollups and puts them into `tsm`.
    pub fn exec_timeseries_map(&self, tsm: &mut TimeseriesMap, values: &[f64], timestamps: &[i64]) -> u64 {
        let mut unused = Vec::new();
        self.do_internal(&mut unused, Some(tsm), values, timestamps)
    }

    fn do_internal(
        &self,
        dst: &mut Vec<f64>,
        tsm: Option<&mut TimeseriesMap>,
        values: &[f64],
        timestamps: &[i64],
    ) -> u64 {
        // The dispatch happens once per series, so each of these loops is monomorphized.
        match &self.func {
            RollupFunc::Avg => self.run(dst, tsm, values, timestamps, rollup_avg),
            RollupFunc::Min => self.run(dst, tsm, values, timestamps, rollup_min),
            RollupFunc::Max => self.run(dst, tsm, values, timestamps, rollup_max),
            RollupFunc::Sum => self.run(dst, tsm, values, timestamps, rollup_sum),
            RollupFunc::Count => self.run(dst, tsm, values, timestamps, rollup_count),
            RollupFunc::Last => self.run(dst, tsm, values, timestamps, rollup_default),
            RollupFunc::Delta => self.run(dst, tsm, values, timestamps, rollup_delta),
            RollupFunc::DerivFast => self.run(dst, tsm, values, timestamps, rollup_deriv_fast),
            RollupFunc::Plain(f) => self.run(dst, tsm, values, timestamps, f),
            RollupFunc::Boxed(f) => self.run(dst, tsm, values, timestamps, |rfa| f(rfa)),
        }
    }

    #[inline]
    fn run<'a>(
        &self,
        dst: &mut Vec<f64>,
        tsm: Option<&'a mut TimeseriesMap>,
        values: &'a [f64],
        timestamps: &'a [i64],
        f: impl Fn(&mut RollupFuncArg<'a>) -> f64,
    ) -> u64 {
        if self.step <= 0 {
            panicf!("BUG: Step must be bigger than 0; got {}", self.step);
        }
        if self.start > self.end {
            panicf!("BUG: Start cannot exceed End; got {} vs {}", self.start, self.end);
        }
        if self.window < 0 {
            panicf!("BUG: Window must be non-negative; got {}", self.window);
        }
        if let Err(err) = validate_max_points_per_series(self.start, self.end, self.step, self.max_points_per_series) {
            panicf!("BUG: {}; this must be validated before the call to rollupConfig.Do", err);
        }
        assert_eq!(values.len(), timestamps.len(), "BUG: values and timestamps differ in length");
        dst.reserve(self.timestamps.len());

        let (window, max_prev_interval) = self.effective_window(timestamps);
        let mut rfa = RollupFuncArg { window, tsm, ..Default::default() };

        let n = timestamps.len();
        let (mut i, mut j) = (0, 0);
        let (mut ni, mut nj) = (0, 0);
        let mut samples_scanned = n as u64;
        let per_call = self.samples_scanned_per_call;
        for &t_end in self.timestamps.iter() {
            let t_start = t_end.wrapping_sub(window);
            // The bounds only move forward, since the output timestamps increase.
            let next = advance(timestamps, i, t_start, ni);
            ni = next - i;
            i = next;
            j = j.max(i);
            let next = advance(timestamps, j, t_end, nj);
            nj = next - j;
            j = next;

            rfa.prev_value = f64::NAN;
            rfa.prev_timestamp = t_start.wrapping_sub(max_prev_interval);
            if i < n && i > 0 && timestamps[i - 1] > rfa.prev_timestamp {
                rfa.prev_value = values[i - 1];
                rfa.prev_timestamp = timestamps[i - 1];
            }
            rfa.values = &values[i..j];
            rfa.timestamps = &timestamps[i..j];
            rfa.real_prev_value = f64::NAN;
            if i > 0 {
                // Set realPrevValue if lookbackDelta isn't set or if the distance between the
                // previous sample and the first sample of the window doesn't exceed it.
                let curr = rfa.timestamps.first().copied().unwrap_or(t_start);
                if self.lookback_delta == 0 || curr.wrapping_sub(timestamps[i - 1]) < self.lookback_delta {
                    rfa.real_prev_value = values[i - 1];
                }
            }
            rfa.real_next_value = if j < n { values[j] } else { f64::NAN };
            rfa.curr_timestamp = t_end;
            let value = f(&mut rfa);
            rfa.idx += 1;
            samples_scanned += if per_call > 0 { per_call } else { (j - i) as u64 };
            dst.push(value);
        }
        samples_scanned
    }

    /// Returns the lookbehind window and the maximum distance to the previous sample.
    fn effective_window(&self, timestamps: &[i64]) -> (i64, i64) {
        // For instant queries `step` is the maximum distance. For range queries it is too small
        // for that, so it is estimated from the scrape interval with some room for jitter.
        let mut max_prev_interval = self.step;
        if self.start < self.end {
            max_prev_interval = get_max_prev_interval(get_scrape_interval(timestamps, self.step));
        }
        if self.lookback_delta > 0 && max_prev_interval > self.lookback_delta {
            max_prev_interval = self.lookback_delta;
        }
        let min_staleness = *MIN_STALENESS_INTERVAL.get();
        if !min_staleness.is_zero() {
            let msi = min_staleness.as_millis() as i64;
            if msi > 0 && max_prev_interval < msi {
                max_prev_interval = msi;
            }
        }
        let mut window = self.window;
        // Adjust the window only if it isn't set explicitly, e.g. rate(foo), so that the graph
        // isn't empty when the window doesn't cover two raw samples.
        if window <= 0 {
            window = self.step;
            if self.may_adjust_window && window < max_prev_interval {
                window = max_prev_interval;
            }
            // The artificial window cannot exceed an explicit lookbackDelta.
            if self.is_default_rollup && self.lookback_delta > 0 && window > self.lookback_delta {
                window = self.lookback_delta;
            }
        }
        (window, max_prev_interval)
    }
}

/// Estimates the scrape interval as the 0.6 quantile of the last 20 intervals.
pub(super) fn get_scrape_interval(timestamps: &[i64], default_interval: i64) -> i64 {
    if timestamps.len() < 2 {
        return default_interval;
    }
    let tail = &timestamps[timestamps.len().saturating_sub(21)..];
    let mut intervals = [0.0; 20];
    let n = tail.len() - 1;
    for (dst, w) in intervals.iter_mut().zip(tail.windows(2)) {
        *dst = w[1].wrapping_sub(w[0]) as f64;
    }
    sort_floats(&mut intervals[..n]);
    let scrape_interval = float_to_int(quantile_sorted(0.6, &intervals[..n]));
    if scrape_interval <= 0 { default_interval } else { scrape_interval }
}

pub(super) fn get_max_prev_interval(scrape_interval: i64) -> i64 {
    // Increase scrapeInterval more for smaller intervals in order to hide possible gaps
    // when high jitter is present.
    let extra = if scrape_interval <= 2_000 {
        scrape_interval.wrapping_mul(4)
    } else if scrape_interval <= 4_000 {
        scrape_interval * 2
    } else if scrape_interval <= 8_000 {
        scrape_interval
    } else if scrape_interval <= 16_000 {
        scrape_interval / 2
    } else if scrape_interval <= 32_000 {
        scrape_interval / 4
    } else {
        scrape_interval / 8
    };
    scrape_interval.wrapping_add(extra)
}

pub(super) fn remove_counter_resets(values: &mut [f64], timestamps: &[i64], max_staleness_interval: i64) {
    // NaNs are impossible in values from storage.
    let Some(&first) = values.first() else { return };
    let mut correction = 0.0;
    let mut prev_value = first;
    for i in 0..values.len() {
        let v = values[i];
        let d = v - prev_value;
        if d < 0.0 {
            if (-d * 8.0) < prev_value {
                // This is likely a partial counter reset.
                correction += prev_value - v;
            } else {
                correction += prev_value;
            }
        }
        if i > 0 && max_staleness_interval > 0 {
            let gap = timestamps[i].wrapping_sub(timestamps[i - 1]);
            if gap > max_staleness_interval {
                // Reset the correction if the gap between samples exceeds the staleness interval.
                correction = 0.0;
                prev_value = v;
                continue;
            }
        }
        prev_value = v;
        values[i] = v + correction;
        // There could be a precision error in float operations.
        if i > 0 && values[i] < values[i - 1] {
            values[i] = values[i - 1];
        }
    }
}

pub(super) fn delta_values(values: &mut [f64]) {
    let Some(&first) = values.first() else { return };
    let mut prev_delta = 0.0;
    let mut prev_value = first;
    for i in 1..values.len() {
        let v = values[i];
        prev_delta = v - prev_value;
        values[i - 1] = prev_delta;
        prev_value = v;
    }
    values[values.len() - 1] = prev_delta;
}

pub(super) fn deriv_values(values: &mut [f64], timestamps: &[i64]) {
    let Some(&first) = values.first() else { return };
    let mut prev_deriv = 0.0;
    let mut prev_value = first;
    let mut prev_ts = timestamps[0];
    for i in 1..values.len() {
        let v = values[i];
        let ts = timestamps[i];
        if ts == prev_ts {
            // Use the previous value for duplicate timestamps.
            values[i - 1] = prev_deriv;
            continue;
        }
        let dt = ts.wrapping_sub(prev_ts) as f64 / 1e3;
        prev_deriv = (v - prev_value) / dt;
        values[i - 1] = prev_deriv;
        prev_value = v;
        prev_ts = ts;
    }
    values[values.len() - 1] = prev_deriv;
}
