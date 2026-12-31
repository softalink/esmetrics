//! `topk`, `bottomk` and `outliersk`.
use anyhow::{Result, bail};
use metricsql::ModifierExpr;

use super::quantile::{per_point_medians, quantile};
use super::{AggrFuncArg, aggr_func_ext, remove_group_tags};
use crate::gocompat::sort::sort_slice;
use crate::promql::timeseries::{Timeseries, remove_empty_series};
use crate::promql::transform::{expect_args_num, float_to_int_bounded, get_scalar, get_string, skip_trailing_nans};

/// NaNs are smaller than non-NaNs.
pub(super) fn less_with_nans(a: f64, b: f64) -> bool {
    if a.is_nan() {
        return !b.is_nan();
    }
    !b.is_nan() && a < b
}

/// NaNs are bigger than non-NaNs.
pub(super) fn greater_with_nans(a: f64, b: f64) -> bool {
    if a.is_nan() {
        return !b.is_nan();
    }
    !b.is_nan() && a > b
}

fn less_func(is_reverse: bool) -> fn(f64, f64) -> bool {
    if is_reverse { greater_with_nans } else { less_with_nans }
}

pub(super) fn aggr_func_topk(afa: &mut AggrFuncArg, is_reverse: bool) -> Result<Vec<Timeseries>> {
    expect_args_num(&afa.args, 2)?;
    let ks = get_scalar(&afa.args[0], 0)?.to_vec();
    let less = less_func(is_reverse);
    let afe = |mut tss: Vec<Timeseries>| {
        for n in 0..tss[0].values.len() {
            sort_slice(&mut tss, |a, b| less(a.values[n], b.values[n]));
            fill_nans_at_idx(n, ks[n], &mut tss);
        }
        remove_empty_series(&mut tss);
        tss.reverse();
        tss
    };
    let tss = std::mem::take(&mut afa.args[1]);
    aggr_func_ext(afe, tss, &afa.ae.modifier, afa.ae.limit, true)
}

pub(super) fn aggr_func_range_topk(
    afa: &mut AggrFuncArg,
    f: fn(&[f64]) -> f64,
    is_reverse: bool,
) -> Result<Vec<Timeseries>> {
    let n_args = afa.args.len();
    if n_args < 2 {
        bail!("unexpected number of args; got {n_args}; want at least 2");
    }
    if n_args > 3 {
        bail!("unexpected number of args; got {n_args}; want no more than 3");
    }
    let ks = get_scalar(&afa.args[0], 0)?.to_vec();
    let remaining_sum_tag_name = if n_args == 3 { get_string(&afa.args[2], 2)?.to_vec() } else { Vec::new() };
    let modifier = &afa.ae.modifier;
    let afe = |tss: Vec<Timeseries>| range_topk_timeseries(tss, modifier, &ks, &remaining_sum_tag_name, f, is_reverse);
    let tss = std::mem::take(&mut afa.args[1]);
    aggr_func_ext(afe, tss, modifier, afa.ae.limit, true)
}

fn range_topk_timeseries(
    tss: Vec<Timeseries>,
    modifier: &ModifierExpr,
    ks: &[f64],
    remaining_sum_tag_name: &[u8],
    f: impl Fn(&[f64]) -> f64,
    is_reverse: bool,
) -> Vec<Timeseries> {
    let mut maxs: Vec<(f64, Timeseries)> = tss.into_iter().map(|ts| (f(&ts.values), ts)).collect();
    let less = less_func(is_reverse);
    sort_slice(&mut maxs, |a, b| less(a.0, b.0));
    let mut tss: Vec<Timeseries> = maxs.into_iter().map(|(_, ts)| ts).collect();

    let remaining_sum = remaining_sum_timeseries(&tss, modifier, ks, remaining_sum_tag_name);
    for (i, &k) in ks.iter().enumerate() {
        fill_nans_at_idx(i, k, &mut tss);
    }
    tss.extend(remaining_sum);
    remove_empty_series(&mut tss);
    tss.reverse();
    tss
}

fn remaining_sum_timeseries(
    tss: &[Timeseries],
    modifier: &ModifierExpr,
    ks: &[f64],
    tag_name: &[u8],
) -> Option<Timeseries> {
    if tag_name.is_empty() || tss.is_empty() {
        return None;
    }
    let mut dst = tss[0].clone();
    remove_group_tags(&mut dst.metric_name, modifier);
    let (name, value) = match tag_name.iter().position(|&c| c == b'=') {
        Some(n) => (&tag_name[..n], &tag_name[n + 1..]),
        None => (tag_name, tag_name),
    };
    dst.metric_name.remove_tag(name);
    dst.metric_name.add_tag(name, value);
    for (i, &k) in ks.iter().enumerate() {
        let kn = get_int_k(k, tss.len());
        let (mut sum, mut count) = (0.0, 0u64);
        for ts in &tss[..tss.len() - kn] {
            let v = ts.values[i];
            if v.is_nan() {
                continue;
            }
            sum += v;
            count += 1;
        }
        dst.values[i] = if count == 0 { f64::NAN } else { sum };
    }
    Some(dst)
}

fn fill_nans_at_idx(idx: usize, k: f64, tss: &mut [Timeseries]) {
    let n = tss.len() - get_int_k(k, tss.len());
    for ts in &mut tss[..n] {
        ts.values[idx] = f64::NAN;
    }
}

fn get_int_k(k: f64, max: usize) -> usize {
    if k.is_nan() {
        return 0;
    }
    usize::try_from(float_to_int_bounded(k)).map_or(0, |kn| kn.min(max))
}

pub(super) fn min_value(values: &[f64]) -> f64 {
    let mut min = f64::NAN;
    for &v in values {
        if min.is_nan() || v < min {
            min = v;
        }
    }
    min
}

pub(super) fn max_value(values: &[f64]) -> f64 {
    let mut max = f64::NAN;
    for &v in values {
        if max.is_nan() || v > max {
            max = v;
        }
    }
    max
}

pub(super) fn avg_value(values: &[f64]) -> f64 {
    let (mut sum, mut count) = (0.0, 0u64);
    for &v in values {
        if v.is_nan() {
            continue;
        }
        count += 1;
        sum += v;
    }
    if count == 0 { f64::NAN } else { sum / count as f64 }
}

pub(super) fn median_value(values: &[f64]) -> f64 {
    quantile(0.5, values)
}

pub(super) fn last_value(values: &[f64]) -> f64 {
    skip_trailing_nans(values).last().copied().unwrap_or(f64::NAN)
}

pub(super) fn aggr_func_outliersk(afa: &mut AggrFuncArg) -> Result<Vec<Timeseries>> {
    expect_args_num(&afa.args, 2)?;
    let ks = get_scalar(&afa.args[0], 0)?.to_vec();
    let modifier = &afa.ae.modifier;
    let afe = |tss: Vec<Timeseries>| {
        // Return the top K series with the highest variance from the median.
        let medians = per_point_medians(&tss);
        let f = |values: &[f64]| {
            let mut sum2 = 0.0;
            for (&v, &median) in values.iter().zip(&medians) {
                let d = v - median;
                sum2 += d * d;
            }
            sum2
        };
        range_topk_timeseries(tss, modifier, &ks, b"", f, false)
    };
    let tss = std::mem::take(&mut afa.args[1]);
    aggr_func_ext(afe, tss, modifier, afa.ae.limit, true)
}
