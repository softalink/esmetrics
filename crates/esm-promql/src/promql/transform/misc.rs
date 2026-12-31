//! The remaining transform functions.
use anyhow::{Result, bail};
use metricsql::Expr;

use super::{TransformFuncArg, expect_args_num, get_int_number, get_scalar};
use crate::gocompat::math::float_to_int;
use crate::gocompat::rand::Rand;
use crate::gocompat::strconv::parse_float;
use crate::promql::eval_config::{EvalConfig, eval_number};
use crate::promql::timeseries::{Timeseries, marshal_metric_name_sorted, remove_empty_series};
use crate::searchutil::to_tag_filterss;

pub(super) fn transform_absent(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    expect_args_num(&tfa.args, 1)?;
    let tss = &tfa.args[0];
    let mut rvs = absent_timeseries(tfa.ec, &tfa.fe.args[0]);
    if tss.is_empty() {
        return Ok(rvs);
    }
    for i in 0..tss[0].values.len() {
        if tss.iter().any(|ts| !ts.values[i].is_nan()) {
            rvs[0].values[i] = f64::NAN;
        }
    }
    Ok(rvs)
}

/// The result of `absent(arg)`: ones with the labels of the exact filters of `arg`.
/// Used by `eval.go` as well.
pub(crate) fn absent_timeseries(ec: &EvalConfig, arg: &Expr) -> Vec<Timeseries> {
    let mut rvs = eval_number(ec, 1.0);
    let Expr::Metric(me) = arg else { return rvs };
    let tfss = to_tag_filterss(&me.label_filterss);
    let [tfs] = tfss.as_slice() else { return rvs };
    for tf in tfs {
        if tf.key.is_empty() || tf.is_regexp || tf.is_negative {
            continue;
        }
        rvs[0].metric_name.add_tag(&tf.key, &tf.value);
    }
    rvs
}

pub(super) fn transform_union(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    let args = std::mem::take(&mut tfa.args);
    if args.is_empty() {
        return Ok(eval_number(tfa.ec, f64::NAN));
    }
    if args.iter().all(|arg| crate::promql::binary_op::is_scalar(arg)) {
        // All the scalars are returned as series. This is needed for `q == (v1,...,vN)`.
        return Ok(args.into_iter().flatten().collect());
    }
    let mut rvs = Vec::with_capacity(args[0].len());
    let mut seen = std::collections::HashSet::with_capacity(args[0].len());
    let mut key = Vec::new();
    for mut ts in args.into_iter().flatten() {
        key.clear();
        marshal_metric_name_sorted(&mut key, &mut ts.metric_name);
        if !seen.contains(&key) {
            seen.insert(key.clone());
            rvs.push(ts);
        }
    }
    Ok(rvs)
}

pub(super) fn transform_drop_empty_series(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    expect_args_num(&tfa.args, 1)?;
    let mut rvs = std::mem::take(&mut tfa.args[0]);
    remove_empty_series(&mut rvs);
    Ok(rvs)
}

pub(super) fn transform_limit_offset(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    expect_args_num(&tfa.args, 3)?;
    let limit = get_int_number(&tfa.args[0], 0).map_err(|err| err.context("cannot obtain limit arg"))?;
    if limit < 0 {
        bail!("limit must not be negative; got {limit}");
    }
    let offset = get_int_number(&tfa.args[1], 1).map_err(|err| err.context("cannot obtain offset arg"))?;
    if offset < 0 {
        bail!("offset must not be negative; got {offset}");
    }
    // Empty series are removed first, so they don't count towards the offset.
    let mut rvs = std::mem::take(&mut tfa.args[2]);
    remove_empty_series(&mut rvs);
    let offset = usize::try_from(offset).unwrap_or(usize::MAX);
    let limit = usize::try_from(limit).unwrap_or(usize::MAX);
    Ok(rvs.into_iter().skip(offset).take(limit).collect())
}

pub(super) fn transform_scalar(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    expect_args_num(&tfa.args, 1)?;
    // A string arg is converted to a number.
    if let Some(Expr::String(se)) = tfa.fe.args.first() {
        let n = std::str::from_utf8(&se.s).ok().and_then(|s| parse_float(s).ok()).unwrap_or(f64::NAN);
        return Ok(eval_number(tfa.ec, n));
    }
    let mut arg = std::mem::take(&mut tfa.args[0]);
    if arg.len() != 1 {
        return Ok(eval_number(tfa.ec, f64::NAN));
    }
    arg[0].metric_name.reset();
    Ok(arg)
}

pub(super) fn transform_vector(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    expect_args_num(&tfa.args, 1)?;
    Ok(std::mem::take(&mut tfa.args[0]))
}

/// `rand`, `rand_normal` and `rand_exponential`.
pub(super) fn transform_rand(tfa: &mut TransformFuncArg, f: fn(&mut Rand) -> f64) -> Result<Vec<Timeseries>> {
    if tfa.args.len() > 1 {
        bail!("unexpected number of args; got {}; want 0 or 1", tfa.args.len());
    }
    let seed = match tfa.args.first() {
        Some(arg) => get_scalar(arg, 0)?.first().map_or(0, |&v| float_to_int(v)),
        None => esm_runtime::clock::now_nanos(),
    };
    let mut r = Rand::new(seed);
    let mut tss = eval_number(tfa.ec, 0.0);
    for v in &mut tss[0].values {
        *v = f(&mut r);
    }
    Ok(tss)
}
