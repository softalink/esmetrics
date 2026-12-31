//! Aggregate functions which calculate a value per point from the series of a group.
use std::collections::HashMap;

use anyhow::{Result, bail};
use esm_runtime::metrics::Histogram;
use metricsql::ModifierExpr;

use super::{AggrFuncArg, MAX_SERIES_PER_AGGR_FUNC, aggr_func_ext, aggr_prepare_series, get_aggr_timeseries};
use crate::gocompat::math::pow;
use crate::gocompat::sort::{sort_floats, sort_slice};
use crate::gocompat::strconv::format_f;
use crate::promql::timeseries::Timeseries;
use crate::promql::transform::{expect_args_num, get_int_number, get_string, vmrange_buckets_to_le};

/// Stores `f(series, i)` into the first series for every point and returns it.
fn per_point(mut tss: Vec<Timeseries>, mut f: impl FnMut(&[Timeseries], usize) -> f64) -> Vec<Timeseries> {
    for i in 0..tss[0].values.len() {
        let v = f(&tss, i);
        tss[0].values[i] = v;
    }
    tss.truncate(1);
    tss
}

/// The non-NaN values of the series at point `i`.
fn values_at(tss: &[Timeseries], i: usize) -> impl Iterator<Item = f64> + '_ {
    tss.iter().map(move |ts| ts.values[i]).filter(|v| !v.is_nan())
}

pub(super) fn aggr_func_any(afa: &mut AggrFuncArg) -> Result<Vec<Timeseries>> {
    let tss = get_aggr_timeseries(&mut afa.args)?;
    let afe = |mut tss: Vec<Timeseries>| {
        tss.truncate(1);
        tss
    };
    // Only a single time series per group must be returned.
    let limit = afa.ae.limit.min(1);
    aggr_func_ext(afe, tss, &afa.ae.modifier, limit, true)
}

pub(super) fn aggr_func_group(tss: Vec<Timeseries>) -> Vec<Timeseries> {
    per_point(tss, |tss, i| if values_at(tss, i).next().is_some() { 1.0 } else { f64::NAN })
}

pub(super) fn aggr_func_sum(tss: Vec<Timeseries>) -> Vec<Timeseries> {
    if tss.len() == 1 {
        return tss;
    }
    per_point(tss, |tss, i| {
        let (mut sum, mut count) = (0.0, 0u64);
        for v in values_at(tss, i) {
            sum += v;
            count += 1;
        }
        if count == 0 { f64::NAN } else { sum }
    })
}

pub(super) fn aggr_func_sum2(tss: Vec<Timeseries>) -> Vec<Timeseries> {
    per_point(tss, |tss, i| {
        let (mut sum2, mut count) = (0.0, 0u64);
        for v in values_at(tss, i) {
            sum2 += v * v;
            count += 1;
        }
        if count == 0 { f64::NAN } else { sum2 }
    })
}

pub(super) fn aggr_func_geomean(tss: Vec<Timeseries>) -> Vec<Timeseries> {
    if tss.len() == 1 {
        return tss;
    }
    per_point(tss, |tss, i| {
        let (mut p, mut count) = (1.0, 0u64);
        for v in values_at(tss, i) {
            p *= v;
            count += 1;
        }
        if count == 0 {
            p = f64::NAN;
        }
        pow(p, 1.0 / count as f64)
    })
}

pub(super) fn aggr_func_histogram(tss: Vec<Timeseries>) -> Vec<Timeseries> {
    let h = Histogram::new();
    let mut m: HashMap<String, usize> = HashMap::new();
    let mut rvs: Vec<Timeseries> = Vec::new();
    for i in 0..tss[0].values.len() {
        h.reset();
        for ts in &tss {
            h.update(ts.values[i]);
        }
        h.visit_non_zero_buckets(|vmrange, count| {
            let idx = match m.get(vmrange) {
                Some(&idx) => idx,
                None => {
                    let mut ts = tss[0].clone();
                    ts.metric_name.remove_tag("vmrange");
                    ts.metric_name.add_tag("vmrange", vmrange);
                    ts.values.fill(0.0);
                    rvs.push(ts);
                    m.insert(vmrange.to_owned(), rvs.len() - 1);
                    rvs.len() - 1
                }
            };
            rvs[idx].values[i] = count as f64;
        });
    }
    vmrange_buckets_to_le(rvs)
}

fn extremum(tss: Vec<Timeseries>, is_better: fn(f64, f64) -> bool) -> Vec<Timeseries> {
    if tss.len() == 1 {
        return tss;
    }
    per_point(tss, |tss, i| {
        let mut best = tss[0].values[i];
        for ts in tss {
            if best.is_nan() || is_better(ts.values[i], best) {
                best = ts.values[i];
            }
        }
        best
    })
}

pub(super) fn aggr_func_min(tss: Vec<Timeseries>) -> Vec<Timeseries> {
    extremum(tss, |v, best| v < best)
}

pub(super) fn aggr_func_max(tss: Vec<Timeseries>) -> Vec<Timeseries> {
    extremum(tss, |v, best| v > best)
}

pub(super) fn aggr_func_avg(tss: Vec<Timeseries>) -> Vec<Timeseries> {
    if tss.len() == 1 {
        return tss;
    }
    per_point(tss, |tss, i| {
        let (mut sum, mut count) = (0.0, 0u64);
        for v in values_at(tss, i) {
            count += 1;
            sum += v;
        }
        if count > 0 { sum / count as f64 } else { f64::NAN }
    })
}

/// Zeroes the non-NaN values of a single series, whose deviation is zero.
fn zero_single(mut tss: Vec<Timeseries>) -> Vec<Timeseries> {
    for v in &mut tss[0].values {
        if !v.is_nan() {
            *v = 0.0;
        }
    }
    tss
}

/// Welford's mean, sum of squared differences and count of the non-NaN values at point `i`.
fn welford(tss: &[Timeseries], i: usize) -> (f64, f64, f64) {
    let (mut avg, mut count, mut q) = (0.0, 0.0, 0.0);
    for v in values_at(tss, i) {
        count += 1.0;
        let avg_new = avg + (v - avg) / count;
        q += (v - avg) * (v - avg_new);
        avg = avg_new;
    }
    (avg, q, count)
}

pub(super) fn aggr_func_stddev(tss: Vec<Timeseries>) -> Vec<Timeseries> {
    if tss.len() == 1 {
        return zero_single(tss);
    }
    let mut rvs = aggr_func_stdvar(tss);
    for v in &mut rvs[0].values {
        *v = v.sqrt();
    }
    rvs
}

pub(super) fn aggr_func_stdvar(tss: Vec<Timeseries>) -> Vec<Timeseries> {
    if tss.len() == 1 {
        return zero_single(tss);
    }
    per_point(tss, |tss, i| {
        let (_, mut q, count) = welford(tss, i);
        if count == 0.0 {
            q = f64::NAN;
        }
        q / count
    })
}

pub(super) fn aggr_func_count(tss: Vec<Timeseries>) -> Vec<Timeseries> {
    per_point(tss, |tss, i| {
        let count = values_at(tss, i).count();
        if count == 0 { f64::NAN } else { count as f64 }
    })
}

pub(super) fn aggr_func_distinct(tss: Vec<Timeseries>) -> Vec<Timeseries> {
    let mut a = Vec::with_capacity(tss.len());
    per_point(tss, move |tss, i| {
        a.clear();
        a.extend(values_at(tss, i));
        sort_floats(&mut a);
        a.dedup_by(|x, y| x == y);
        if a.is_empty() { f64::NAN } else { a.len() as f64 }
    })
}

pub(super) fn aggr_func_mode(tss: Vec<Timeseries>) -> Vec<Timeseries> {
    let mut a = Vec::with_capacity(tss.len());
    per_point(tss, move |tss, i| {
        a.clear();
        a.extend(values_at(tss, i));
        mode_no_nans(f64::NAN, &mut a)
    })
}

pub(super) fn aggr_func_share(afa: &mut AggrFuncArg) -> Result<Vec<Timeseries>> {
    let tss = get_aggr_timeseries(&mut afa.args)?;
    let afe = |mut tss: Vec<Timeseries>| {
        for i in 0..tss[0].values.len() {
            // The sum of the non-negative points.
            let mut sum = 0.0;
            for v in values_at(&tss, i) {
                if v >= 0.0 {
                    sum += v;
                }
            }
            for ts in &mut tss {
                let v = ts.values[i];
                ts.values[i] = if v.is_nan() || v < 0.0 { f64::NAN } else { v / sum };
            }
        }
        tss
    };
    aggr_func_ext(afe, tss, &afa.ae.modifier, afa.ae.limit, true)
}

pub(super) fn aggr_func_zscore(afa: &mut AggrFuncArg) -> Result<Vec<Timeseries>> {
    let tss = get_aggr_timeseries(&mut afa.args)?;
    let afe = |mut tss: Vec<Timeseries>| {
        for i in 0..tss[0].values.len() {
            let (avg, q, count) = welford(&tss, i);
            if count == 0.0 {
                continue;
            }
            let stddev = (q / count).sqrt();
            for ts in &mut tss {
                let v = ts.values[i];
                if !v.is_nan() {
                    ts.values[i] = (v - avg) / stddev;
                }
            }
        }
        tss
    };
    aggr_func_ext(afe, tss, &afa.ae.modifier, afa.ae.limit, true)
}

/// Returns the mode of `a`, which mustn't contain NaNs. `a` gets sorted.
pub fn mode_no_nans(mut prev_value: f64, a: &mut [f64]) -> f64 {
    if a.is_empty() {
        return prev_value;
    }
    sort_floats(a);
    let mut j: i64 = -1;
    let mut d_max: i64 = 0;
    let mut mode = prev_value;
    for (i, &v) in a.iter().enumerate() {
        if prev_value == v {
            continue;
        }
        let d = i as i64 - j;
        if d > d_max || mode.is_nan() {
            d_max = d;
            mode = prev_value;
        }
        j = i as i64;
        prev_value = v;
    }
    let d = a.len() as i64 - j;
    if d > d_max || mode.is_nan() {
        mode = prev_value;
    }
    mode
}

pub(super) fn aggr_func_count_values(afa: &mut AggrFuncArg) -> Result<Vec<Timeseries>> {
    expect_args_num(&afa.args, 2)?;
    let dst_label = get_string(&afa.args[0], 0)?.to_vec();
    let dst_label_str = String::from_utf8_lossy(&dst_label).into_owned();

    // Remove dstLabel from grouping like Prometheus does.
    let orig = &afa.ae.modifier;
    let mut modifier = ModifierExpr { op: orig.op.clone(), args: orig.args.clone() };
    match orig.op.to_lowercase().as_str() {
        "without" => modifier.args.push(dst_label_str),
        "by" => modifier.args.retain(|arg| arg.as_bytes() != dst_label),
        _ => {}
    }

    let too_many = || {
        format!(
            "more than -search.maxSeriesPerAggrFunc={} are generated by count_values()",
            MAX_SERIES_PER_AGGR_FUNC.get()
        )
    };
    let max_series = usize::try_from(*MAX_SERIES_PER_AGGR_FUNC.get()).unwrap_or(0);
    let tss = std::mem::take(&mut afa.args[1]);
    let m = aggr_prepare_series(tss, &modifier, afa.ae.limit, false);
    let mut rvs = Vec::with_capacity(m.len());
    for tss in m.groups {
        // Keyed by value; -0 and 0 are the same value.
        let mut values: HashMap<u64, usize> = HashMap::new();
        let mut group: Vec<Timeseries> = Vec::new();
        for ts in &tss {
            for (i, &v) in ts.values.iter().enumerate() {
                if v.is_nan() {
                    continue;
                }
                let key = if v == 0.0 { 0 } else { v.to_bits() };
                let idx = match values.get(&key) {
                    Some(&idx) => idx,
                    None => {
                        if group.len() >= max_series {
                            bail!(too_many());
                        }
                        let mut dst = tss[0].clone();
                        dst.metric_name.remove_tag(&dst_label);
                        dst.metric_name.add_tag(&dst_label, format_f(v));
                        dst.values.fill(f64::NAN);
                        group.push(dst);
                        values.insert(key, group.len() - 1);
                        group.len() - 1
                    }
                };
                let slot = &mut group[idx].values[i];
                *slot = if slot.is_nan() { 1.0 } else { *slot + 1.0 };
            }
        }
        rvs.append(&mut group);
        if rvs.len() > max_series {
            bail!(too_many());
        }
    }
    Ok(rvs)
}

pub(super) fn aggr_func_limitk(afa: &mut AggrFuncArg) -> Result<Vec<Timeseries>> {
    expect_args_num(&afa.args, 2)?;
    let limit = get_int_number(&afa.args[0], 0).map_err(|err| err.context("cannot obtain limit arg"))?;
    let limit = usize::try_from(limit).unwrap_or(0);
    let afe = |tss: Vec<Timeseries>| {
        // Sorting by the hash of the metric name gives a uniform and consistent selection
        // of series across calls.
        let mut hss: Vec<(u64, Timeseries)> = tss.into_iter().map(|ts| (get_hash(&ts), ts)).collect();
        sort_slice(&mut hss, |a, b| a.0 < b.0);
        hss.into_iter().take(limit).map(|(_, ts)| ts).collect()
    };
    let tss = std::mem::take(&mut afa.args[1]);
    aggr_func_ext(afe, tss, &afa.ae.modifier, afa.ae.limit, true)
}

fn get_hash(ts: &Timeseries) -> u64 {
    let mut d = xxhash_rust::xxh64::Xxh64::new(0);
    d.update(&ts.metric_name.metric_group);
    for tag in &ts.metric_name.tags {
        d.update(&tag.key);
        d.update(&tag.value);
    }
    d.digest()
}
