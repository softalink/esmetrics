//! Transforms over all the points of a series.
use anyhow::Result;

use super::{TransformFuncArg, expect_args_num, get_scalar};
use crate::gocompat::sort::sort_floats;
use crate::promql::aggr::{quantile, quantile_sorted};
use crate::promql::rollup::{linear_regression, mad, stddev, stdvar};
use crate::promql::timeseries::Timeseries;

pub(super) fn running_sum(a: f64, b: f64, _: usize) -> f64 {
    a + b
}

pub(super) fn running_max(a: f64, b: f64, _: usize) -> f64 {
    if a > b { a } else { b }
}

pub(super) fn running_min(a: f64, b: f64, _: usize) -> f64 {
    if a < b { a } else { b }
}

pub(super) fn running_avg(a: f64, b: f64, idx: usize) -> f64 {
    a + (b - a) / (idx + 1) as f64
}

fn leading_nans(values: &[f64]) -> usize {
    values.iter().position(|v| !v.is_nan()).unwrap_or(values.len())
}

pub(crate) fn skip_trailing_nans(values: &[f64]) -> &[f64] {
    let n = values.iter().rposition(|v| !v.is_nan()).map_or(0, |i| i + 1);
    &values[..n]
}

/// Takes the single arg of a function which modifies it in place.
fn single_arg(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    expect_args_num(&tfa.args, 1)?;
    Ok(std::mem::take(&mut tfa.args[0]))
}

/// For `f(scalar, series)`: returns the scalar, if any, and the series.
fn scalar_and_series(tfa: &mut TransformFuncArg) -> Result<(Option<f64>, Vec<Timeseries>)> {
    expect_args_num(&tfa.args, 2)?;
    let scalar = get_scalar(&tfa.args[0], 0)?.first().copied();
    Ok((scalar, std::mem::take(&mut tfa.args[1])))
}

pub(super) fn transform_keep_last_value(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    let mut rvs = single_arg(tfa)?;
    for ts in &mut rvs {
        let Some(&first) = ts.values.first() else { continue };
        let mut last = first;
        for v in &mut ts.values {
            if v.is_nan() {
                *v = last;
            } else {
                last = *v;
            }
        }
    }
    Ok(rvs)
}

pub(super) fn transform_keep_next_value(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    let mut rvs = single_arg(tfa)?;
    for ts in &mut rvs {
        let Some(&last) = ts.values.last() else { continue };
        let mut next = last;
        for v in ts.values.iter_mut().rev() {
            if v.is_nan() {
                *v = next;
            } else {
                next = *v;
            }
        }
    }
    Ok(rvs)
}

pub(super) fn transform_interpolate(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    let mut rvs = single_arg(tfa)?;
    for ts in &mut rvs {
        let start = leading_nans(&ts.values);
        let end = skip_trailing_nans(&ts.values).len();
        if start >= end {
            continue;
        }
        let values = &mut ts.values[start..end];
        let mut prev_value = f64::NAN;
        let mut i = 0;
        while i < values.len() {
            if !values[i].is_nan() {
                i += 1;
                continue;
            }
            if i > 0 {
                prev_value = values[i - 1];
            }
            let mut j = i + 1;
            while j < values.len() && values[j].is_nan() {
                j += 1;
            }
            let next_value = if j >= values.len() { prev_value } else { values[j] };
            if prev_value.is_nan() {
                prev_value = next_value;
            }
            let delta = (next_value - prev_value) / (j - i + 1) as f64;
            while i < j {
                prev_value += delta;
                values[i] = prev_value;
                i += 1;
            }
        }
    }
    Ok(rvs)
}

pub(super) fn transform_running(tfa: &mut TransformFuncArg, rf: fn(f64, f64, usize) -> f64) -> Result<Vec<Timeseries>> {
    let mut rvs = single_arg(tfa)?;
    for ts in &mut rvs {
        ts.metric_name.reset_metric_group();
        let start = leading_nans(&ts.values);
        let values = &mut ts.values[start..];
        let Some((&mut mut prev, rest)) = values.split_first_mut() else { continue };
        // The number of non-NaN values folded into `prev`.
        let mut n = 1;
        for v in rest {
            if !v.is_nan() {
                prev = rf(prev, *v, n);
                n += 1;
            }
            *v = prev;
        }
    }
    Ok(rvs)
}

pub(super) fn transform_range(tfa: &mut TransformFuncArg, rf: fn(f64, f64, usize) -> f64) -> Result<Vec<Timeseries>> {
    let mut rvs = transform_running(tfa, rf)?;
    set_last_values(&mut rvs);
    Ok(rvs)
}

fn set_last_values(tss: &mut [Timeseries]) {
    for ts in tss {
        let Some(&last) = skip_trailing_nans(&ts.values).last() else { continue };
        ts.values.fill(last);
    }
}

pub(super) fn transform_range_normalize(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    let mut rvs = Vec::new();
    for mut ts in std::mem::take(&mut tfa.args).into_iter().flatten() {
        let (mut min, mut max) = (f64::INFINITY, f64::NEG_INFINITY);
        for &v in &ts.values {
            if v.is_nan() {
                continue;
            }
            if v < min {
                min = v;
            }
            if v > max {
                max = v;
            }
        }
        let d = max - min;
        if d.is_infinite() {
            continue;
        }
        for v in &mut ts.values {
            *v = (*v - min) / d;
        }
        rvs.push(ts);
    }
    Ok(rvs)
}

/// The mean of the non-NaN values.
fn mean(values: &[f64]) -> f64 {
    let mut sum = 0.0;
    let mut n = 0u64;
    for &v in values {
        if !v.is_nan() {
            sum += v;
            n += 1;
        }
    }
    sum / n as f64
}

pub(super) fn transform_range_trim_zscore(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    let (z, mut rvs) = scalar_and_series(tfa)?;
    let z = z.map_or(0.0, f64::abs);
    // Trim the samples with a z-score above z.
    for ts in &mut rvs {
        let stddev = stddev(&ts.values);
        let avg = mean(&ts.values);
        for v in &mut ts.values {
            if (*v - avg).abs() / stddev > z {
                *v = f64::NAN;
            }
        }
    }
    Ok(rvs)
}

pub(super) fn transform_range_zscore(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    let mut rvs = single_arg(tfa)?;
    for ts in &mut rvs {
        let stddev = stddev(&ts.values);
        let avg = mean(&ts.values);
        for v in &mut ts.values {
            *v = (*v - avg) / stddev;
        }
    }
    Ok(rvs)
}

pub(super) fn transform_range_trim_outliers(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    let (k, mut rvs) = scalar_and_series(tfa)?;
    let k = k.unwrap_or(0.0);
    // Trim the samples with `abs(v - range_median(q)) > k*range_mad(q)`.
    for ts in &mut rvs {
        let d_max = k * mad(&ts.values);
        let median = quantile(0.5, &ts.values);
        for v in &mut ts.values {
            if (*v - median).abs() > d_max {
                *v = f64::NAN;
            }
        }
    }
    Ok(rvs)
}

pub(super) fn transform_range_trim_spikes(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    let (phi, mut rvs) = scalar_and_series(tfa)?;
    // Trim 100% * (phi / 2) samples with the lowest and the highest values of each series.
    let phi = phi.unwrap_or(0.0) / 2.0;
    let (phi_upper, phi_lower) = (1.0 - phi, phi);
    let mut sorted = Vec::new();
    for ts in &mut rvs {
        sorted.clear();
        sorted.extend(ts.values.iter().copied().filter(|v| !v.is_nan()));
        sort_floats(&mut sorted);
        let max = quantile_sorted(phi_upper, &sorted);
        let min = quantile_sorted(phi_lower, &sorted);
        for v in &mut ts.values {
            if *v > max || *v < min {
                *v = f64::NAN;
            }
        }
    }
    Ok(rvs)
}

pub(super) fn transform_range_linear_regression(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    let mut rvs = single_arg(tfa)?;
    for ts in &mut rvs {
        let Some(&intercept) = ts.timestamps.first() else { continue };
        let (v, k) = linear_regression(&ts.values, &ts.timestamps, intercept);
        for (value, &t) in ts.values.iter_mut().zip(ts.timestamps.iter()) {
            *value = v + k * t.wrapping_sub(intercept) as f64 / 1e3;
        }
    }
    Ok(rvs)
}

/// Sets all the points of every series to `f(values)`.
fn fill_with(tfa: &mut TransformFuncArg, f: fn(&[f64]) -> f64) -> Result<Vec<Timeseries>> {
    let mut rvs = single_arg(tfa)?;
    for ts in &mut rvs {
        let v = f(&ts.values);
        ts.values.fill(v);
    }
    Ok(rvs)
}

pub(super) fn transform_range_mad(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    fill_with(tfa, mad)
}

pub(super) fn transform_range_stddev(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    fill_with(tfa, stddev)
}

pub(super) fn transform_range_stdvar(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    fill_with(tfa, stdvar)
}

pub(super) fn transform_range_quantile(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    let (phi, mut rvs) = scalar_and_series(tfa)?;
    let phi = phi.unwrap_or(0.0);
    let mut sorted = Vec::new();
    for ts in &mut rvs {
        sorted.clear();
        let mut last_idx = None;
        for (i, &v) in ts.values.iter().enumerate() {
            if !v.is_nan() {
                sorted.push(v);
                last_idx = Some(i);
            }
        }
        if let Some(last_idx) = last_idx {
            sort_floats(&mut sorted);
            ts.values[last_idx] = quantile_sorted(phi, &sorted);
        }
    }
    set_last_values(&mut rvs);
    Ok(rvs)
}

pub(super) fn transform_range_first(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    let mut rvs = single_arg(tfa)?;
    for ts in &mut rvs {
        let start = leading_nans(&ts.values);
        let Some(&first) = ts.values.get(start) else { continue };
        ts.values.fill(first);
    }
    Ok(rvs)
}

pub(super) fn transform_range_last(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    let mut rvs = single_arg(tfa)?;
    set_last_values(&mut rvs);
    Ok(rvs)
}

pub(super) fn transform_smooth_exponential(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    expect_args_num(&tfa.args, 2)?;
    let sfs = get_scalar(&tfa.args[1], 1)?.to_vec();
    let mut rvs = std::mem::take(&mut tfa.args[0]);
    for ts in &mut rvs {
        let n = ts.values.len();
        let mut start = leading_nans(&ts.values);
        if let Some(i) = ts.values[start..].iter().position(|v| !v.is_infinite()) {
            start += i;
        }
        let Some((&mut mut avg, rest)) = ts.values[start..].split_first_mut() else { continue };
        let sfs = &sfs[n - rest.len()..];
        for (i, v) in rest.iter_mut().enumerate() {
            if v.is_nan() {
                continue;
            }
            if v.is_infinite() {
                *v = avg;
                continue;
            }
            let mut sf = sfs[i];
            if sf.is_nan() {
                sf = 1.0;
            }
            sf = sf.clamp(0.0, 1.0);
            avg = avg * (1.0 - sf) + *v * sf;
            *v = avg;
        }
    }
    Ok(rvs)
}

/// Removes counter resets from values which may contain NaNs.
pub(super) fn remove_counter_resets_maybe_nans(values: &mut [f64]) {
    let start = leading_nans(values);
    let values = &mut values[start..];
    let Some(&first) = values.first() else { return };
    let mut correction = 0.0;
    let mut prev_value = first;
    for value in values {
        let v = *value;
        if v.is_nan() {
            continue;
        }
        let d = v - prev_value;
        if d < 0.0 {
            if (-d * 8.0) < prev_value {
                // This is likely a partial counter reset.
                correction += prev_value - v;
            } else {
                correction += prev_value;
            }
        }
        prev_value = v;
        *value = v + correction;
    }
}

pub(super) fn transform_remove_resets(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    let mut rvs = single_arg(tfa)?;
    for ts in &mut rvs {
        remove_counter_resets_maybe_nans(&mut ts.values);
    }
    Ok(rvs)
}
