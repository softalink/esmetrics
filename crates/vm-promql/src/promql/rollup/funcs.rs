//! Rollup functions without args. NaNs are removed from the samples before they are called,
//! except for staleness marks passed to `default_rollup` and `stale_samples_over_time`.
//!
//! `prev_value` is deliberately ignored by the functions which would otherwise be inconsistent
//! with Prometheus on broken series with irregular samples.
use vm_encoding::decimal;
use vm_runtime::panicf;

use super::RollupFuncArg;
pub(super) use super::factories::rollup_geomean;
use crate::gocompat::sort::sort_floats;
use crate::promql::aggr::{IQR_PHIS, mode_no_nans, quantile, quantiles};

pub(crate) fn linear_regression(values: &[f64], timestamps: &[i64], intercept_time: i64) -> (f64, f64) {
    if values.is_empty() {
        return (f64::NAN, f64::NAN);
    }
    if are_const_values(values) {
        return (values[0], 0.0);
    }
    // Simple linear regression.
    let (mut v_sum, mut t_sum, mut tv_sum, mut tt_sum) = (0.0, 0.0, 0.0, 0.0);
    let mut n = 0u64;
    for (i, &v) in values.iter().enumerate() {
        if v.is_nan() {
            continue;
        }
        let dt = timestamps[i].wrapping_sub(intercept_time) as f64 / 1e3;
        v_sum += v;
        t_sum += dt;
        tv_sum += dt * v;
        tt_sum += dt * dt;
        n += 1;
    }
    if n == 0 {
        return (f64::NAN, f64::NAN);
    }
    let mut k = 0.0;
    let t_diff = tt_sum - t_sum * t_sum / n as f64;
    if t_diff.abs() >= 1e-6 {
        // Prevent incorrect division by too small t_diff.
        k = (tv_sum - t_sum * v_sum / n as f64) / t_diff;
    }
    let v = v_sum / n as f64 - k * t_sum / n as f64;
    (v, k)
}

fn are_const_values(values: &[f64]) -> bool {
    values.windows(2).all(|w| w[0] == w[1])
}

pub(super) fn rollup_mad(rfa: &mut RollupFuncArg) -> f64 {
    mad(rfa.values)
}

/// Median absolute deviation.
pub(crate) fn mad(values: &[f64]) -> f64 {
    let median = quantile(0.5, values);
    let ds: Vec<f64> = values.iter().map(|&v| (v - median).abs()).collect();
    quantile(0.5, &ds)
}

pub(super) fn rollup_histogram(rfa: &mut RollupFuncArg) -> f64 {
    let idx = rfa.idx;
    let Some(tsm) = rfa.tsm.as_deref_mut() else { return f64::NAN };
    tsm.h.reset();
    for &v in rfa.values {
        tsm.h.update(v);
    }
    let mut buckets = Vec::new();
    tsm.h.visit_non_zero_buckets(|vmrange, count| buckets.push((vmrange.to_owned(), count)));
    for (vmrange, count) in buckets {
        tsm.get_or_create_timeseries(b"vmrange", &vmrange).values[idx] = count as f64;
    }
    f64::NAN
}

#[inline]
pub(super) fn rollup_avg(rfa: &mut RollupFuncArg) -> f64 {
    if rfa.values.is_empty() {
        return f64::NAN;
    }
    let mut sum = 0.0;
    for &v in rfa.values {
        sum += v;
    }
    sum / rfa.values.len() as f64
}

#[inline]
pub(super) fn rollup_min(rfa: &mut RollupFuncArg) -> f64 {
    let Some(&first) = rfa.values.first() else { return f64::NAN };
    let mut min = first;
    for &v in rfa.values {
        if v < min {
            min = v;
        }
    }
    min
}

#[inline]
pub(super) fn rollup_max(rfa: &mut RollupFuncArg) -> f64 {
    let Some(&first) = rfa.values.first() else { return f64::NAN };
    let mut max = first;
    for &v in rfa.values {
        if v > max {
            max = v;
        }
    }
    max
}

pub(super) fn rollup_median(rfa: &mut RollupFuncArg) -> f64 {
    quantile(0.5, rfa.values)
}

/// Returns the timestamp of the last sample for which `is_new(sample, best)` holds.
fn extremum_timestamp(rfa: &RollupFuncArg, is_new: fn(f64, f64) -> bool) -> f64 {
    let Some(&first) = rfa.values.first() else { return f64::NAN };
    let mut best = first;
    let mut best_ts = rfa.timestamps[0];
    for (&v, &t) in rfa.values.iter().zip(rfa.timestamps) {
        // Get the last timestamp for the extremum as most users expect.
        if is_new(v, best) {
            best = v;
            best_ts = t;
        }
    }
    best_ts as f64 / 1e3
}

pub(super) fn rollup_tmin(rfa: &mut RollupFuncArg) -> f64 {
    extremum_timestamp(rfa, |v, best| v <= best)
}

pub(super) fn rollup_tmax(rfa: &mut RollupFuncArg) -> f64 {
    extremum_timestamp(rfa, |v, best| v >= best)
}

pub(super) fn rollup_tfirst(rfa: &mut RollupFuncArg) -> f64 {
    rfa.timestamps.first().map_or(f64::NAN, |&t| t as f64 / 1e3)
}

pub(super) fn rollup_tlast(rfa: &mut RollupFuncArg) -> f64 {
    rfa.timestamps.last().map_or(f64::NAN, |&t| t as f64 / 1e3)
}

pub(super) fn rollup_tlast_change(rfa: &mut RollupFuncArg) -> f64 {
    let Some((&last, head)) = rfa.values.split_last() else { return f64::NAN };
    let timestamps = rfa.timestamps;
    for i in (0..head.len()).rev() {
        if head[i] != last {
            return timestamps[i + 1] as f64 / 1e3;
        }
    }
    if rfa.prev_value.is_nan() || rfa.prev_value != last {
        return timestamps[0] as f64 / 1e3;
    }
    f64::NAN
}

#[inline]
pub(super) fn rollup_sum(rfa: &mut RollupFuncArg) -> f64 {
    if rfa.values.is_empty() {
        return f64::NAN;
    }
    let mut sum = 0.0;
    for &v in rfa.values {
        sum += v;
    }
    sum
}

pub(super) fn rollup_rate_over_sum(rfa: &mut RollupFuncArg) -> f64 {
    if rfa.timestamps.is_empty() {
        return f64::NAN;
    }
    let mut sum = 0.0;
    for &v in rfa.values {
        sum += v;
    }
    sum / (rfa.window as f64 / 1e3)
}

pub(super) fn rollup_range(rfa: &mut RollupFuncArg) -> f64 {
    let max = rollup_max(rfa);
    let min = rollup_min(rfa);
    max - min
}

pub(super) fn rollup_sum2(rfa: &mut RollupFuncArg) -> f64 {
    if rfa.values.is_empty() {
        return f64::NAN;
    }
    let mut sum2 = 0.0;
    for &v in rfa.values {
        sum2 += v * v;
    }
    sum2
}

pub(super) fn rollup_absent(rfa: &mut RollupFuncArg) -> f64 {
    if rfa.values.is_empty() { 1.0 } else { f64::NAN }
}

pub(super) fn rollup_present(rfa: &mut RollupFuncArg) -> f64 {
    if rfa.values.is_empty() { f64::NAN } else { 1.0 }
}

#[inline]
pub(super) fn rollup_count(rfa: &mut RollupFuncArg) -> f64 {
    if rfa.values.is_empty() { f64::NAN } else { rfa.values.len() as f64 }
}

pub(super) fn rollup_stale_samples(rfa: &mut RollupFuncArg) -> f64 {
    if rfa.values.is_empty() {
        return f64::NAN;
    }
    rfa.values.iter().filter(|&&v| decimal::is_stale_nan(v)).count() as f64
}

pub(super) fn rollup_stddev(rfa: &mut RollupFuncArg) -> f64 {
    stddev(rfa.values)
}

pub(super) fn rollup_stdvar(rfa: &mut RollupFuncArg) -> f64 {
    stdvar(rfa.values)
}

pub(crate) fn stddev(values: &[f64]) -> f64 {
    stdvar(values).sqrt()
}

pub(crate) fn stdvar(values: &[f64]) -> f64 {
    // Welford's method.
    if values.is_empty() {
        return f64::NAN;
    }
    if values.len() == 1 {
        return 0.0;
    }
    let (mut avg, mut count, mut q) = (0.0, 0.0, 0.0);
    for &v in values {
        if v.is_nan() {
            continue;
        }
        count += 1.0;
        let avg_new = avg + (v - avg) / count;
        q += (v - avg) * (v - avg_new);
        avg = avg_new;
    }
    if count == 0.0 {
        return f64::NAN;
    }
    q / count
}

pub(super) fn rollup_increase_pure(rfa: &mut RollupFuncArg) -> f64 {
    let values = rfa.values;
    let mut prev = rfa.prev_value;
    if prev.is_nan() {
        if values.is_empty() {
            return f64::NAN;
        }
        // Assume the counter starts from 0, unless it didn't change during the current gap.
        prev = 0.0;
        if !rfa.real_prev_value.is_nan() {
            prev = rfa.real_prev_value;
        }
    }
    let Some(&last) = values.last() else { return 0.0 };
    last - prev
}

#[inline]
pub(super) fn rollup_delta(rfa: &mut RollupFuncArg) -> f64 {
    let mut values = rfa.values;
    let mut prev = rfa.prev_value;
    if prev.is_nan() {
        let Some(&first) = values.first() else { return f64::NAN };
        if !rfa.real_prev_value.is_nan() {
            // Assume that the value didn't change during the current gap. This prevents high
            // delta() and increase() values at the end of gaps.
            return values[values.len() - 1] - rfa.real_prev_value;
        }
        // Assume that the previous non-existing value was 0 only if the first value doesn't
        // exceed too much the delta with the next one. This avoids improper increase() results
        // for counters which started long before their first sample in the database.
        let mut d = 0.0;
        if values.len() > 1 {
            d = values[1] - values[0];
        } else if !rfa.real_next_value.is_nan() {
            d = rfa.real_next_value - values[0];
        }
        if first.abs() < 10.0 * (d.abs() + 1.0) {
            prev = 0.0;
        } else {
            prev = first;
            values = &values[1..];
        }
    }
    let Some(&last) = values.last() else { return 0.0 };
    last - prev
}

pub(super) fn rollup_delta_prometheus(rfa: &mut RollupFuncArg) -> f64 {
    // The difference between the last and the first sample, like Prometheus does.
    let values = rfa.values;
    if values.len() < 2 {
        return f64::NAN;
    }
    values[values.len() - 1] - values[0]
}

pub(super) fn rollup_idelta(rfa: &mut RollupFuncArg) -> f64 {
    let Some((&last, head)) = rfa.values.split_last() else {
        if rfa.prev_value.is_nan() {
            return f64::NAN;
        }
        return 0.0;
    };
    let Some(&before_last) = head.last() else {
        if rfa.prev_value.is_nan() {
            // Assume that the previous non-existing value was 0.
            return last;
        }
        return last - rfa.prev_value;
    };
    last - before_last
}

pub(super) fn rollup_deriv_slow(rfa: &mut RollupFuncArg) -> f64 {
    // Linear regression like Prometheus does.
    linear_regression(rfa.values, rfa.timestamps, rfa.curr_timestamp).1
}

pub(super) fn rollup_deriv_fast_prometheus(rfa: &mut RollupFuncArg) -> f64 {
    let delta = rollup_delta_prometheus(rfa);
    if delta.is_nan() || rfa.window == 0 {
        return f64::NAN;
    }
    delta / (rfa.window as f64 / 1e3)
}

#[inline]
pub(super) fn rollup_deriv_fast(rfa: &mut RollupFuncArg) -> f64 {
    let values = rfa.values;
    let timestamps = rfa.timestamps;
    let mut prev_value = rfa.prev_value;
    let mut prev_timestamp = rfa.prev_timestamp;
    if prev_value.is_nan() {
        // With less than two samples it is impossible to determine the duration during which
        // the value changed from 0 to the current one.
        if values.len() < 2 {
            return f64::NAN;
        }
        prev_value = values[0];
        prev_timestamp = timestamps[0];
    } else if values.is_empty() {
        // Assume that the value didn't change on the given interval.
        return 0.0;
    }
    let v_end = values[values.len() - 1];
    let t_end = timestamps[timestamps.len() - 1];
    let dv = v_end - prev_value;
    let dt = t_end.wrapping_sub(prev_timestamp) as f64 / 1e3;
    dv / dt
}

pub(super) fn rollup_ideriv(rfa: &mut RollupFuncArg) -> f64 {
    let values = rfa.values;
    let mut timestamps = rfa.timestamps;
    if values.len() < 2 {
        if values.is_empty() || rfa.prev_value.is_nan() {
            return f64::NAN;
        }
        return (values[0] - rfa.prev_value) / (timestamps[0].wrapping_sub(rfa.prev_timestamp) as f64 / 1e3);
    }
    let v_end = values[values.len() - 1];
    let t_end = timestamps[timestamps.len() - 1];
    timestamps = &timestamps[..timestamps.len() - 1];
    // Skip samples with duplicate timestamps.
    while timestamps.last().is_some_and(|&t| t >= t_end) {
        timestamps = &timestamps[..timestamps.len() - 1];
    }
    let (t_start, v_start) = match timestamps.last() {
        Some(&t) => (t, values[timestamps.len() - 1]),
        None => {
            if rfa.prev_value.is_nan() {
                return 0.0;
            }
            (rfa.prev_timestamp, rfa.prev_value)
        }
    };
    let dv = v_end - v_start;
    let dt = t_end.wrapping_sub(t_start);
    dv / (dt as f64 / 1e3)
}

pub(super) fn rollup_lifetime(rfa: &mut RollupFuncArg) -> f64 {
    let timestamps = rfa.timestamps;
    if rfa.prev_value.is_nan() {
        if timestamps.len() < 2 {
            return f64::NAN;
        }
        return timestamps[timestamps.len() - 1].wrapping_sub(timestamps[0]) as f64 / 1e3;
    }
    timestamps.last().map_or(f64::NAN, |&t| t.wrapping_sub(rfa.prev_timestamp) as f64 / 1e3)
}

pub(super) fn rollup_lag(rfa: &mut RollupFuncArg) -> f64 {
    let Some(&last) = rfa.timestamps.last() else {
        if rfa.prev_value.is_nan() {
            return f64::NAN;
        }
        return rfa.curr_timestamp.wrapping_sub(rfa.prev_timestamp) as f64 / 1e3;
    };
    rfa.curr_timestamp.wrapping_sub(last) as f64 / 1e3
}

/// The average interval between samples.
pub(super) fn rollup_scrape_interval(rfa: &mut RollupFuncArg) -> f64 {
    let timestamps = rfa.timestamps;
    if rfa.prev_value.is_nan() {
        if timestamps.len() < 2 {
            return f64::NAN;
        }
        let d = timestamps[timestamps.len() - 1].wrapping_sub(timestamps[0]);
        return (d as f64 / 1e3) / (timestamps.len() - 1) as f64;
    }
    let Some(&last) = timestamps.last() else { return f64::NAN };
    (last.wrapping_sub(rfa.prev_timestamp) as f64 / 1e3) / timestamps.len() as f64
}

/// Whether the change between the two values may be a precision error.
fn is_precision_error(v: f64, prev: f64) -> bool {
    (v - prev).abs() < 1e-12 * v.abs()
}

pub(super) fn rollup_changes_prometheus(rfa: &mut RollupFuncArg) -> f64 {
    // prevValue is ignored like Prometheus does.
    let Some((&first, rest)) = rfa.values.split_first() else { return f64::NAN };
    let mut prev = first;
    let mut n = 0u64;
    for &v in rest {
        if v != prev {
            if is_precision_error(v, prev) {
                continue;
            }
            n += 1;
            prev = v;
        }
    }
    n as f64
}

pub(super) fn rollup_changes(rfa: &mut RollupFuncArg) -> f64 {
    let mut values = rfa.values;
    let mut prev = rfa.prev_value;
    let mut n = 0u64;
    if prev.is_nan() {
        if values.is_empty() {
            return f64::NAN;
        }
        // Assume that the value didn't change during the current gap if realPrevValue exists.
        if !rfa.real_prev_value.is_nan() {
            prev = rfa.real_prev_value;
        } else {
            n += 1;
            prev = values[0];
            values = &values[1..];
        }
    }
    for &v in values {
        if v != prev {
            if is_precision_error(v, prev) {
                continue;
            }
            n += 1;
            prev = v;
        }
    }
    n as f64
}

/// Returns the previous value and the remaining samples, or the value to return immediately.
fn prev_and_rest<'a>(rfa: &RollupFuncArg<'a>) -> Result<(f64, &'a [f64]), f64> {
    let mut values = rfa.values;
    let mut prev = rfa.prev_value;
    if values.is_empty() {
        return Err(if prev.is_nan() { f64::NAN } else { 0.0 });
    }
    if prev.is_nan() {
        prev = values[0];
        values = &values[1..];
    }
    if values.is_empty() {
        return Err(0.0);
    }
    Ok((prev, values))
}

pub(super) fn rollup_increases(rfa: &mut RollupFuncArg) -> f64 {
    let (mut prev, values) = match prev_and_rest(rfa) {
        Ok(v) => v,
        Err(v) => return v,
    };
    let mut n = 0u64;
    for &v in values {
        if v > prev {
            if is_precision_error(v, prev) {
                continue;
            }
            n += 1;
        }
        prev = v;
    }
    n as f64
}

pub(super) fn rollup_resets(rfa: &mut RollupFuncArg) -> f64 {
    let (mut prev, values) = match prev_and_rest(rfa) {
        Ok(v) => v,
        Err(v) => return v,
    };
    let mut n = 0u64;
    for &v in values {
        if v < prev {
            if is_precision_error(v, prev) {
                continue;
            }
            n += 1;
        }
        prev = v;
    }
    n as f64
}

/// The samples before `curr_timestamp`, which candlesticks are built from.
fn candlestick_values<'a>(rfa: &RollupFuncArg<'a>) -> &'a [f64] {
    let mut n = rfa.timestamps.len();
    while n > 0 && rfa.timestamps[n - 1] >= rfa.curr_timestamp {
        n -= 1;
    }
    &rfa.values[..n]
}

fn candlestick_first_value(rfa: &RollupFuncArg) -> f64 {
    if rfa.prev_timestamp.wrapping_add(rfa.window) >= rfa.curr_timestamp { rfa.prev_value } else { f64::NAN }
}

pub(super) fn rollup_open(rfa: &mut RollupFuncArg) -> f64 {
    let v = candlestick_first_value(rfa);
    if !v.is_nan() {
        return v;
    }
    candlestick_values(rfa).first().copied().unwrap_or(f64::NAN)
}

pub(super) fn rollup_close(rfa: &mut RollupFuncArg) -> f64 {
    match candlestick_values(rfa).last() {
        Some(&v) => v,
        None => candlestick_first_value(rfa),
    }
}

fn candlestick_extremum(rfa: &RollupFuncArg, is_new: fn(f64, f64) -> bool) -> f64 {
    let mut values = candlestick_values(rfa);
    let mut best = candlestick_first_value(rfa);
    if best.is_nan() {
        let Some((&first, rest)) = values.split_first() else { return f64::NAN };
        best = first;
        values = rest;
    }
    for &v in values {
        if is_new(v, best) {
            best = v;
        }
    }
    best
}

pub(super) fn rollup_high(rfa: &mut RollupFuncArg) -> f64 {
    candlestick_extremum(rfa, |v, best| v > best)
}

pub(super) fn rollup_low(rfa: &mut RollupFuncArg) -> f64 {
    candlestick_extremum(rfa, |v, best| v < best)
}

pub(super) fn rollup_mode_over_time(rfa: &mut RollupFuncArg) -> f64 {
    mode_no_nans(rfa.prev_value, &mut rfa.values.to_vec())
}

fn sum_of_changes(rfa: &RollupFuncArg, change: fn(f64, f64) -> f64) -> f64 {
    let mut values = rfa.values;
    let mut prev = rfa.prev_value;
    if prev.is_nan() {
        let Some((&first, rest)) = values.split_first() else { return f64::NAN };
        prev = first;
        values = rest;
    }
    let mut s = 0.0;
    for &v in values {
        let d = change(prev, v);
        if d > 0.0 {
            s += d;
        }
        prev = v;
    }
    s
}

pub(super) fn rollup_ascent_over_time(rfa: &mut RollupFuncArg) -> f64 {
    sum_of_changes(rfa, |prev, v| v - prev)
}

pub(super) fn rollup_descent_over_time(rfa: &mut RollupFuncArg) -> f64 {
    sum_of_changes(rfa, |prev, v| prev - v)
}

pub(super) fn rollup_zscore_over_time(rfa: &mut RollupFuncArg) -> f64 {
    let scrape_interval = rollup_scrape_interval(rfa);
    let lag = rollup_lag(rfa);
    if scrape_interval.is_nan() || lag.is_nan() || lag > scrape_interval {
        return f64::NAN;
    }
    let d = rollup_default(rfa) - rollup_avg(rfa);
    if d == 0.0 {
        return 0.0;
    }
    d / rollup_stddev(rfa)
}

pub(super) fn rollup_first(rfa: &mut RollupFuncArg) -> f64 {
    rfa.values.first().copied().unwrap_or(f64::NAN)
}

#[inline]
pub(super) fn rollup_default(rfa: &mut RollupFuncArg) -> f64 {
    // The last Prometheus staleness mark is intentionally not skipped.
    rfa.values.last().copied().unwrap_or(f64::NAN)
}

pub(super) fn rollup_distinct(rfa: &mut RollupFuncArg) -> f64 {
    if rfa.values.is_empty() {
        return f64::NAN;
    }
    // Every NaN is distinct, as in a Go map.
    let mut a: Vec<f64> = rfa.values.iter().copied().filter(|v| !v.is_nan()).collect();
    let nans = rfa.values.len() - a.len();
    sort_floats(&mut a);
    a.dedup_by(|x, y| x == y);
    (a.len() + nans) as f64
}

pub(super) fn rollup_outlier_iqr(rfa: &mut RollupFuncArg) -> f64 {
    let values = rfa.values;
    if values.len() < 2 {
        return f64::NAN;
    }
    let mut qs = Vec::with_capacity(2);
    quantiles(&mut qs, &IQR_PHIS, values);
    let (q25, q75) = (qs[0], qs[1]);
    let iqr = 1.5 * (q75 - q25);
    let v = values[values.len() - 1];
    if v > q75 + iqr || v < q25 - iqr { v } else { f64::NAN }
}

pub(super) fn rollup_integrate(rfa: &mut RollupFuncArg) -> f64 {
    let mut values = rfa.values;
    let mut timestamps = rfa.timestamps;
    let mut prev_value = rfa.prev_value;
    let mut prev_timestamp = rfa.curr_timestamp.wrapping_sub(rfa.window);
    if prev_value.is_nan() {
        if values.is_empty() {
            return f64::NAN;
        }
        prev_value = values[0];
        prev_timestamp = timestamps[0];
        values = &values[1..];
        timestamps = &timestamps[1..];
    }
    let mut sum = 0.0;
    for (&v, &timestamp) in values.iter().zip(timestamps) {
        let dt = timestamp.wrapping_sub(prev_timestamp) as f64 / 1e3;
        sum += prev_value * dt;
        prev_timestamp = timestamp;
        prev_value = v;
    }
    // Extrapolate the last value to currTimestamp only if the series has a sample after the
    // window; otherwise it has effectively ended and the integral would be overcounted.
    if !rfa.real_next_value.is_nan() {
        let dt = rfa.curr_timestamp.wrapping_sub(prev_timestamp) as f64 / 1e3;
        sum += prev_value * dt;
    }
    sum
}

pub(super) fn rollup_fake(_: &mut RollupFuncArg) -> f64 {
    panicf!("BUG: rollupFake shouldn't be called");
}
