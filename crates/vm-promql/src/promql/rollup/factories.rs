//! Rollup functions with scalar or string args.
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use metricsql::RollupExpr;

use super::extrema::{rollup_max, rollup_min};
use super::funcs::*;
use super::{RollupFunc, RollupFuncArg};
use crate::gocompat::math::{float_to_int, ln, pow};
use crate::gocompat::strconv::format_g;
use crate::promql::aggr::{quantile, quantiles};
use crate::promql::timeseries::Timeseries;

/// An evaluated argument of a rollup function.
pub enum RollupArg {
    Series(Vec<Timeseries>),
    /// The argument which is rolled up.
    Rollup(RollupExpr),
}

/// Builds a [`RollupFunc`] from the evaluated args.
#[derive(Clone)]
pub enum NewRollupFunc {
    OneArg(RollupFunc),
    TwoArgs(RollupFunc),
    OneOrTwoArgs(RollupFunc),
    Custom(fn(&[RollupArg]) -> Result<RollupFunc>),
}

impl NewRollupFunc {
    pub fn call(&self, args: &[RollupArg]) -> Result<RollupFunc> {
        match self {
            Self::OneArg(rf) => {
                expect_args_num(args, 1)?;
                Ok(rf.clone())
            }
            Self::TwoArgs(rf) => {
                expect_args_num(args, 2)?;
                Ok(rf.clone())
            }
            Self::OneOrTwoArgs(rf) => {
                if args.is_empty() || args.len() > 2 {
                    bail!("unexpected number of args; got {}; want 1...2", args.len());
                }
                Ok(rf.clone())
            }
            Self::Custom(f) => f(args),
        }
    }
}

fn expect_args_num(args: &[RollupArg], expected: usize) -> Result<()> {
    if args.len() != expected {
        bail!("unexpected number of args; got {}; want {expected}", args.len());
    }
    Ok(())
}

/// Returns the values of a scalar arg.
fn get_scalar(arg: &RollupArg, arg_num: usize) -> Result<&[f64]> {
    match arg {
        RollupArg::Series(tss) => crate::promql::transform::get_scalar(tss, arg_num),
        RollupArg::Rollup(_) => Err(anyhow!("arg #{} must be a scalar", arg_num + 1)),
    }
}

fn boxed(f: impl Fn(&mut RollupFuncArg) -> f64 + Send + Sync + 'static) -> RollupFunc {
    RollupFunc::Boxed(Arc::new(f))
}

pub(super) fn new_holt_winters(args: &[RollupArg]) -> Result<RollupFunc> {
    expect_args_num(args, 3)?;
    let sfs = get_scalar(&args[1], 1)?.to_vec();
    let tfs = get_scalar(&args[2], 2)?.to_vec();
    Ok(boxed(move |rfa| {
        let mut values = rfa.values;
        if values.is_empty() {
            return f64::NAN;
        }
        let sf = sfs[rfa.idx];
        if !(0.0..=1.0).contains(&sf) && !sf.is_nan() {
            return f64::NAN;
        }
        let tf = tfs[rfa.idx];
        if !(0.0..=1.0).contains(&tf) && !tf.is_nan() {
            return f64::NAN;
        }
        // Double exponential smoothing (Holt linear).
        let mut s0 = rfa.prev_value;
        if s0.is_nan() {
            s0 = values[0];
            values = &values[1..];
            if values.is_empty() {
                return s0;
            }
        }
        let mut b0 = values[0] - s0;
        for &v in values {
            let s1 = sf * v + (1.0 - sf) * (s0 + b0);
            let b1 = tf * (s1 - s0) + (1.0 - tf) * b0;
            s0 = s1;
            b0 = b1;
        }
        s0
    }))
}

pub(super) fn new_predict_linear(args: &[RollupArg]) -> Result<RollupFunc> {
    expect_args_num(args, 2)?;
    let secs = get_scalar(&args[1], 1)?.to_vec();
    Ok(boxed(move |rfa| {
        let (v, k) = linear_regression(rfa.values, rfa.timestamps, rfa.curr_timestamp);
        if v.is_nan() {
            return f64::NAN;
        }
        v + k * secs[rfa.idx]
    }))
}

pub(super) fn new_duration_over_time(args: &[RollupArg]) -> Result<RollupFunc> {
    expect_args_num(args, 2)?;
    let d_maxs = get_scalar(&args[1], 1)?.to_vec();
    Ok(boxed(move |rfa| {
        let Some(&first) = rfa.timestamps.first() else { return f64::NAN };
        let mut t_prev = first;
        let mut d_sum: i64 = 0;
        let d_max = float_to_int(d_maxs[rfa.idx] * 1000.0);
        for &t in rfa.timestamps {
            let d = t.wrapping_sub(t_prev);
            if d <= d_max {
                d_sum = d_sum.wrapping_add(d);
            }
            t_prev = t;
        }
        d_sum as f64 / 1000.0
    }))
}

fn new_filter(args: &[RollupArg], f: fn(&[f64], f64) -> f64) -> Result<RollupFunc> {
    expect_args_num(args, 2)?;
    let limits = get_scalar(&args[1], 1)?.to_vec();
    Ok(boxed(move |rfa| {
        if rfa.values.is_empty() {
            return f64::NAN;
        }
        f(rfa.values, limits[rfa.idx])
    }))
}

/// Like [`new_filter`], but returns the share of the matching samples.
fn new_share_filter(args: &[RollupArg], f: fn(&[f64], f64) -> f64) -> Result<RollupFunc> {
    let rf = new_filter(args, f)?;
    Ok(boxed(move |rfa| {
        let n = rf.call(rfa);
        n / rfa.values.len() as f64
    }))
}

fn count_if(values: &[f64], pred: impl Fn(f64) -> bool) -> f64 {
    values.iter().filter(|&&v| pred(v)).count() as f64
}

fn sum_if(values: &[f64], pred: impl Fn(f64) -> bool) -> f64 {
    let mut sum = 0.0;
    for &v in values {
        if pred(v) {
            sum += v;
        }
    }
    sum
}

fn count_le(values: &[f64], le: f64) -> f64 {
    count_if(values, |v| v <= le)
}

fn count_gt(values: &[f64], gt: f64) -> f64 {
    count_if(values, |v| v > gt)
}

fn count_eq(values: &[f64], eq: f64) -> f64 {
    count_if(values, |v| v == eq)
}

pub(super) fn new_share_le(args: &[RollupArg]) -> Result<RollupFunc> {
    new_share_filter(args, count_le)
}

pub(super) fn new_share_gt(args: &[RollupArg]) -> Result<RollupFunc> {
    new_share_filter(args, count_gt)
}

pub(super) fn new_share_eq(args: &[RollupArg]) -> Result<RollupFunc> {
    new_share_filter(args, count_eq)
}

pub(super) fn new_count_eq(args: &[RollupArg]) -> Result<RollupFunc> {
    new_filter(args, count_eq)
}

pub(super) fn new_count_le(args: &[RollupArg]) -> Result<RollupFunc> {
    new_filter(args, count_le)
}

pub(super) fn new_count_gt(args: &[RollupArg]) -> Result<RollupFunc> {
    new_filter(args, count_gt)
}

pub(super) fn new_count_ne(args: &[RollupArg]) -> Result<RollupFunc> {
    new_filter(args, |values, ne| count_if(values, |v| v != ne))
}

pub(super) fn new_sum_eq(args: &[RollupArg]) -> Result<RollupFunc> {
    new_filter(args, |values, eq| sum_if(values, |v| v == eq))
}

pub(super) fn new_sum_le(args: &[RollupArg]) -> Result<RollupFunc> {
    new_filter(args, |values, le| sum_if(values, |v| v <= le))
}

pub(super) fn new_sum_gt(args: &[RollupArg]) -> Result<RollupFunc> {
    new_filter(args, |values, gt| sum_if(values, |v| v > gt))
}

fn new_hoeffding(args: &[RollupArg], sign: fn(f64, f64) -> f64) -> Result<RollupFunc> {
    expect_args_num(args, 2)?;
    let phis = get_scalar(&args[0], 0)?.to_vec();
    Ok(boxed(move |rfa| {
        let (bound, avg) = hoeffding_bound(rfa, &phis);
        sign(avg, bound)
    }))
}

pub(super) fn new_hoeffding_bound_lower(args: &[RollupArg]) -> Result<RollupFunc> {
    new_hoeffding(args, |avg, bound| avg - bound)
}

pub(super) fn new_hoeffding_bound_upper(args: &[RollupArg]) -> Result<RollupFunc> {
    new_hoeffding(args, |avg, bound| avg + bound)
}

fn hoeffding_bound(rfa: &mut RollupFuncArg, phis: &[f64]) -> (f64, f64) {
    let n = rfa.values.len();
    if n == 0 {
        return (f64::NAN, f64::NAN);
    }
    if n == 1 {
        return (0.0, rfa.values[0]);
    }
    let v_max = rollup_max(rfa);
    let v_min = rollup_min(rfa);
    let v_avg = rollup_avg(rfa);
    let v_range = v_max - v_min;
    if v_range <= 0.0 {
        return (0.0, v_avg);
    }
    let phi = phis[rfa.idx];
    if phi >= 1.0 {
        return (f64::INFINITY, v_avg);
    }
    if phi <= 0.0 {
        return (0.0, v_avg);
    }
    // Hoeffding's inequality.
    let bound = v_range * (ln(1.0 / (1.0 - phi)) / (2.0 * n as f64)).sqrt();
    (bound, v_avg)
}

fn get_label_name(arg: &RollupArg, what: &str) -> Result<Vec<u8>> {
    let RollupArg::Series(tss) = arg else { bail!("unexpected type for {what} arg; want string") };
    Ok(crate::promql::transform::get_string(tss, 0)?.to_vec())
}

pub(super) fn new_quantiles(args: &[RollupArg]) -> Result<RollupFunc> {
    if args.len() < 3 {
        bail!("unexpected number of args: {}; want at least 3 args", args.len());
    }
    let phi_label = get_label_name(&args[0], "phi")?;
    let mut phis = Vec::new();
    for (i, arg) in args[1..args.len() - 1].iter().enumerate() {
        let values = get_scalar(arg, i + 1).with_context(|| format!("cannot obtain phi from arg #{}", i + 1))?;
        phis.push(values[0]);
    }
    let phi_strs: Vec<String> = phis.iter().map(|&phi| format_g(phi)).collect();
    Ok(boxed(move |rfa| {
        if rfa.values.is_empty() {
            return f64::NAN;
        }
        let mut qs = Vec::with_capacity(phis.len());
        quantiles(&mut qs, &phis, rfa.values);
        let idx = rfa.idx;
        let Some(tsm) = rfa.tsm.as_deref_mut() else { return f64::NAN };
        for (phi_str, q) in phi_strs.iter().zip(qs) {
            tsm.get_or_create_timeseries(&phi_label, phi_str).values[idx] = q;
        }
        f64::NAN
    }))
}

pub(super) fn new_quantile(args: &[RollupArg]) -> Result<RollupFunc> {
    expect_args_num(args, 2)?;
    let phis = get_scalar(&args[0], 0)?.to_vec();
    Ok(boxed(move |rfa| quantile(phis[rfa.idx], rfa.values)))
}

pub(super) fn new_count_values(args: &[RollupArg]) -> Result<RollupFunc> {
    expect_args_num(args, 2)?;
    let label_name = get_label_name(&args[0], "labelName").context("cannot get labelName")?;
    Ok(boxed(move |rfa| {
        let idx = rfa.idx;
        let Some(tsm) = rfa.tsm.as_deref_mut() else { return f64::NAN };
        // This may create a very big number of series if there are many unique values.
        for &v in rfa.values {
            let ts = tsm.get_or_create_timeseries(&label_name, &format_g(v));
            let count = ts.values[idx];
            ts.values[idx] = if count.is_nan() { 1.0 } else { count + 1.0 };
        }
        f64::NAN
    }))
}

pub(super) fn rollup_geomean(rfa: &mut RollupFuncArg) -> f64 {
    if rfa.values.is_empty() {
        return f64::NAN;
    }
    let mut p = 1.0;
    for &v in rfa.values {
        p *= v;
    }
    pow(p, 1.0 / rfa.values.len() as f64)
}
