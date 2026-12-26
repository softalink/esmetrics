//! Quantiles, medians and median absolute deviations.
use std::cell::Cell;

use anyhow::{Result, bail};

use super::{AggrFuncArg, aggr_func_ext, get_aggr_timeseries};
use crate::gocompat::sort::sort_floats;
use crate::promql::eval_config::eval_number;
use crate::promql::timeseries::Timeseries;
use crate::promql::transform::{expect_args_num, get_scalar, get_string};

pub(crate) const IQR_PHIS: [f64; 2] = [0.25, 0.75];

const MAX_REUSED_CAPACITY: usize = 64 * 1024;

/// Calls `f` with the sorted non-NaN values of `src`, held in a buffer reused between calls,
/// since this runs for every output point.
fn with_sorted<T>(src: &[f64], f: impl FnOnce(&[f64]) -> T) -> T {
    thread_local!(static BUF: Cell<Vec<f64>> = const { Cell::new(Vec::new()) });
    let mut a = BUF.take();
    a.clear();
    a.extend(src.iter().copied().filter(|v| !v.is_nan()));
    sort_floats(&mut a);
    let result = f(&a);
    // Don't keep the memory of an unusually large input.
    if a.capacity() <= MAX_REUSED_CAPACITY {
        BUF.set(a);
    }
    result
}

/// Appends the quantiles `phis` of `values` to `qs`.
pub(crate) fn quantiles(qs: &mut Vec<f64>, phis: &[f64], values: &[f64]) {
    with_sorted(values, |a| qs.extend(phis.iter().map(|&phi| quantile_sorted(phi, a))));
}

/// Returns the quantile `phi` of `values`.
pub(crate) fn quantile(phi: f64, values: &[f64]) -> f64 {
    with_sorted(values, |a| quantile_sorted(phi, a))
}

/// `values` must be sorted and free of NaNs. This mimics Prometheus.
pub(crate) fn quantile_sorted(phi: f64, values: &[f64]) -> f64 {
    if values.is_empty() || phi.is_nan() {
        return f64::NAN;
    }
    if phi < 0.0 {
        return f64::NEG_INFINITY;
    }
    if phi > 1.0 {
        return f64::INFINITY;
    }
    let n = values.len() as f64;
    let rank = phi * (n - 1.0);
    let lower = rank.floor().max(0.0);
    let upper = (lower + 1.0).min(n - 1.0);
    let weight = rank - rank.floor();
    values[lower as usize] * (1.0 - weight) + values[upper as usize] * weight
}

/// Fills `buf` with the values of all the series at point `n`.
fn column(buf: &mut Vec<f64>, tss: &[Timeseries], n: usize) {
    buf.clear();
    buf.extend(tss.iter().map(|ts| ts.values[n]));
}

/// The median of the non-NaN values of the series at every point.
pub(super) fn per_point_medians(tss: &[Timeseries]) -> Vec<f64> {
    let mut buf = Vec::with_capacity(tss.len());
    (0..tss[0].values.len())
        .map(|n| {
            column(&mut buf, tss, n);
            quantile(0.5, &buf)
        })
        .collect()
}

/// The median absolute deviation from `medians` at every point.
fn per_point_mads(tss: &[Timeseries], medians: &[f64]) -> Vec<f64> {
    let mut buf = Vec::with_capacity(tss.len());
    medians
        .iter()
        .enumerate()
        .map(|(n, &median)| {
            buf.clear();
            buf.extend(tss.iter().map(|ts| ts.values[n]).filter(|v| !v.is_nan()).map(|v| (v - median).abs()));
            quantile(0.5, &buf)
        })
        .collect()
}

pub(super) fn aggr_func_mad(mut tss: Vec<Timeseries>) -> Vec<Timeseries> {
    let medians = per_point_medians(&tss);
    let mads = per_point_mads(&tss, &medians);
    tss[0].values = mads;
    tss.truncate(1);
    tss
}

pub(super) fn aggr_func_outliers_iqr(afa: &mut AggrFuncArg) -> Result<Vec<Timeseries>> {
    expect_args_num(&afa.args, 1)?;
    let afe = |mut tss: Vec<Timeseries>| {
        // The bounds of the interquartile range at every point.
        let points = tss.first().map_or(0, |ts| ts.values.len());
        let (mut lower, mut upper) = (vec![0.0; points], vec![0.0; points]);
        let mut buf = Vec::with_capacity(tss.len());
        let mut qs = Vec::with_capacity(2);
        for i in 0..points {
            column(&mut buf, &tss, i);
            qs.clear();
            quantiles(&mut qs, &IQR_PHIS, &buf);
            let iqr = 1.5 * (qs[1] - qs[0]);
            lower[i] = qs[0] - iqr;
            upper[i] = qs[1] + iqr;
        }
        // Leave only the series with outliers.
        tss.retain(|ts| ts.values.iter().enumerate().any(|(i, &v)| v > upper[i] || v < lower[i]));
        tss
    };
    let tss = std::mem::take(&mut afa.args[0]);
    aggr_func_ext(afe, tss, &afa.ae.modifier, afa.ae.limit, true)
}

pub(super) fn aggr_func_outliers_mad(afa: &mut AggrFuncArg) -> Result<Vec<Timeseries>> {
    expect_args_num(&afa.args, 2)?;
    let tolerances = get_scalar(&afa.args[0], 0)?.to_vec();
    let afe = |mut tss: Vec<Timeseries>| {
        let medians = per_point_medians(&tss);
        let mut mads = per_point_mads(&tss, &medians);
        for (mad, &tolerance) in mads.iter_mut().zip(&tolerances) {
            *mad *= tolerance;
        }
        // Leave only the series with at least a single peak above the tolerated MAD.
        tss.retain(|ts| ts.values.iter().enumerate().any(|(n, &v)| (v - medians[n]).abs() > mads[n]));
        tss
    };
    let tss = std::mem::take(&mut afa.args[1]);
    aggr_func_ext(afe, tss, &afa.ae.modifier, afa.ae.limit, true)
}

pub(super) fn aggr_func_quantiles(afa: &mut AggrFuncArg) -> Result<Vec<Timeseries>> {
    let n_args = afa.args.len();
    if n_args < 3 {
        bail!("unexpected number of args: {n_args}; expecting at least 3 args");
    }
    let dst_label = get_string(&afa.args[0], 0).map_err(|err| err.context("cannot obtain dstLabel"))?.to_vec();
    let mut phis = Vec::new();
    for (i, arg) in afa.args[1..n_args - 1].iter().enumerate() {
        phis.push(get_scalar(arg, i + 1)?[0]);
    }
    let afe = |tss: Vec<Timeseries>| {
        let mut dst: Vec<Timeseries> = phis
            .iter()
            .map(|&phi| {
                let mut ts = tss[0].clone();
                ts.metric_name.remove_tag(&dst_label);
                ts.metric_name.add_tag(&dst_label, crate::gocompat::strconv::format_g(phi));
                ts
            })
            .collect();
        let mut buf = Vec::with_capacity(tss.len());
        let mut qs = Vec::with_capacity(phis.len());
        for n in 0..tss[0].values.len() {
            column(&mut buf, &tss, n);
            qs.clear();
            quantiles(&mut qs, &phis, &buf);
            for (ts, &q) in dst.iter_mut().zip(&qs) {
                ts.values[n] = q;
            }
        }
        dst
    };
    let tss = std::mem::take(&mut afa.args[n_args - 1]);
    aggr_func_ext(afe, tss, &afa.ae.modifier, afa.ae.limit, false)
}

fn quantile_per_point(mut tss: Vec<Timeseries>, phis: &[f64]) -> Vec<Timeseries> {
    let mut buf = Vec::with_capacity(tss.len());
    for n in 0..tss[0].values.len() {
        column(&mut buf, &tss, n);
        tss[0].values[n] = quantile(phis[n], &buf);
    }
    tss.truncate(1);
    tss
}

pub(super) fn aggr_func_quantile(afa: &mut AggrFuncArg) -> Result<Vec<Timeseries>> {
    expect_args_num(&afa.args, 2)?;
    let phis = get_scalar(&afa.args[0], 0)?.to_vec();
    let tss = std::mem::take(&mut afa.args[1]);
    aggr_func_ext(|tss| quantile_per_point(tss, &phis), tss, &afa.ae.modifier, afa.ae.limit, false)
}

pub(super) fn aggr_func_median(afa: &mut AggrFuncArg) -> Result<Vec<Timeseries>> {
    let tss = get_aggr_timeseries(&mut afa.args)?;
    let phis = eval_number(afa.ec, 0.5).remove(0).values;
    aggr_func_ext(|tss| quantile_per_point(tss, &phis), tss, &afa.ae.modifier, afa.ae.limit, false)
}
