//! The functions which transform the values of every series on its own.

use std::sync::Arc;

use anyhow::{Result, bail};
use esm_runtime::gofmt::format_g as g;

use super::{check_args, check_args_expecting, expr_of};
use crate::graphite::aggr::AggrFunc;
use crate::graphite::args::{eval_series_list, get_number, get_optional_number, get_optional_string, get_string};
use crate::graphite::series::{EvalConfig, Series, go_int};
use crate::graphite::source::{NextSeries, filter_series, map_series, peek_step};
use crate::graphite::time::parse_interval;
use crate::graphiteql::{FuncExpr, quote_string};

/// Evaluates the `seriesList` arg and passes every series through `f` together with the
/// expression of `fe`.
fn each(
    ec: &EvalConfig,
    fe: &Arc<FuncExpr>,
    mut f: impl FnMut(&mut Series, &crate::graphiteql::Expr) + 'static,
) -> Result<NextSeries> {
    let next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    let expr = expr_of(fe);
    Ok(map_series(next, move |s| f(s, &expr)))
}

/// Replaces every value `v` by `f(v)` and names the series `name(<series name>)`, setting the
/// tag `name` to `tag`.
fn map_values(
    ec: &EvalConfig,
    fe: &Arc<FuncExpr>,
    name: &'static str,
    tag: Option<&'static str>,
    f: fn(f64) -> f64,
) -> Result<NextSeries> {
    each(ec, fe, move |s, expr| {
        s.values.iter_mut().for_each(|v| *v = f(*v));
        if let Some(tag) = tag {
            s.tag(name, tag);
        }
        s.rename(expr, format!("{name}({})", s.name));
    })
}

pub(super) fn absolute(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 1, 1, "1")?;
    map_values(ec, fe, "absolute", Some("1"), f64::abs)
}

/// The common part of the functions with a single number arg: `f(v, n)`, the name
/// `name(<series name>,n)` and the tag `name=n`.
fn map_with_number(
    ec: &EvalConfig,
    fe: &Arc<FuncExpr>,
    arg: &str,
    name: &'static str,
    f: fn(f64, f64) -> f64,
) -> Result<NextSeries> {
    check_args(fe, 2, 2, "2")?;
    let n = get_number(&fe.args, arg, 1)?;
    let n_str = g(n);
    each(ec, fe, move |s, expr| {
        s.values.iter_mut().for_each(|v| *v = f(*v, n));
        s.tag(name, n_str.clone());
        s.rename(expr, format!("{name}({},{n_str})", s.name));
    })
}

pub(super) fn add(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    map_with_number(ec, fe, "constant", "add", |v, n| v + n)
}

pub(super) fn offset(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    map_with_number(ec, fe, "factor", "offset", |v, n| if v.is_nan() { v } else { v + n })
}

pub(super) fn pow(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    map_with_number(ec, fe, "factor", "pow", f64::powf)
}

pub(super) fn changed(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    if fe.args.len() != 1 {
        bail!("expecting a single arg; got {} args", fe.args.len());
    }
    each(ec, fe, |s, expr| {
        let mut prev = f64::NAN;
        for v in &mut s.values {
            if prev.is_nan() {
                prev = *v;
                *v = 0.0;
            } else if !v.is_nan() && prev != *v {
                prev = *v;
                *v = 1.0;
            } else {
                *v = 0.0;
            }
        }
        s.rename(expr, format!("changed({})", s.name));
    })
}

pub(super) fn delay(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 2, 2, "2")?;
    let steps = go_int(get_number(&fe.args, "steps", 1)?);
    each(ec, fe, move |s, expr| {
        let len = s.values.len();
        let n = usize::try_from(steps.unsigned_abs()).map_or(len, |n| n.min(len));
        if steps < 0 {
            s.values.copy_within(n.., 0);
            s.values[len - n..].fill(f64::NAN);
        } else {
            s.values.copy_within(..len - n, n);
            s.values[..n].fill(f64::NAN);
        }
        s.tag("delay", steps.to_string());
        s.rename(expr, format!("delay({},{steps})", s.name));
    })
}

pub(super) fn derivative(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 1, 1, "1")?;
    each(ec, fe, |s, expr| {
        let mut prev = f64::NAN;
        for v in &mut s.values {
            let curr = *v;
            *v = curr - prev;
            prev = curr;
        }
        s.tag("derivative", "1");
        s.rename(expr, format!("derivative({})", s.name));
    })
}

pub(super) fn exp(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    if fe.args.len() != 1 {
        bail!("expecting one arg; got {} args", fe.args.len());
    }
    map_values(ec, fe, "exp", Some("e"), f64::exp)
}

pub(super) fn integral(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 1, 1, "1")?;
    each(ec, fe, |s, expr| {
        let mut sum = 0.0;
        for v in s.values.iter_mut().filter(|v| !v.is_nan()) {
            sum += *v;
            *v = sum;
        }
        s.tag("integral", "1");
        s.rename(expr, format!("integral({})", s.name));
    })
}

pub(super) fn integral_by_interval(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 2, 2, "2")?;
    let interval_unit = get_string(&fe.args, "intervalUnit", 1)?;
    let interval = parse_interval(&interval_unit)?;
    if interval == 0 {
        bail!("interval must be positive; got {interval}ms");
    }
    each(ec, fe, move |s, expr| {
        let mut sum = 0.0;
        let mut dt_prev = 0;
        for (v, ts) in s.values.iter_mut().zip(&s.timestamps) {
            if v.is_nan() {
                continue;
            }
            let dt = ts.wrapping_div(interval);
            if dt != dt_prev {
                sum = 0.0;
                dt_prev = dt;
            }
            sum += *v;
            *v = sum;
        }
        s.tag("integralByInterval", "1");
        s.rename(expr, format!("integralByInterval({},{})", s.name, quote_string(&interval_unit)));
    })
}

pub(super) fn interpolate(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 1, 2, "1 or 2")?;
    let limit = get_optional_number(&fe.args, "limit", 1, f64::INFINITY)?;
    each(ec, fe, move |s, expr| {
        let mut nans = 0usize;
        let mut prev = f64::NAN;
        for i in 0..s.values.len() {
            let v = s.values[i];
            if v.is_nan() {
                nans += 1;
                continue;
            }
            if nans > 0 && nans as f64 <= limit {
                let delta = (v - prev) / (nans as f64 + 1.0);
                for x in &mut s.values[i - nans..i] {
                    prev += delta;
                    *x = prev;
                }
            }
            nans = 0;
            prev = v;
        }
        s.rename(expr, format!("interpolate({})", s.name));
    })
}

pub(super) fn invert(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 1, 1, "1")?;
    map_values(ec, fe, "invert", Some("1"), |v| 1.0 / v)
}

pub(super) fn keep_last_value(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 1, 2, "1 or 2")?;
    let limit = get_optional_number(&fe.args, "limit", 1, f64::INFINITY)?;
    // Go has this typo in the arg name.
    let next = eval_series_list(ec, &fe.args, "serieslList", 0)?;
    let expr = expr_of(fe);
    Ok(map_series(next, move |s| {
        let mut nans = 0usize;
        let mut prev = f64::NAN;
        for v in &mut s.values {
            if !v.is_nan() {
                nans = 0;
                prev = *v;
                continue;
            }
            nans += 1;
            if nans as f64 <= limit {
                *v = prev;
            }
        }
        s.rename(&expr, format!("keepLastValue({})", s.name));
    }))
}

pub(super) fn logarithm(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 1, 2, "1 or 2")?;
    let base = get_optional_number(&fe.args, "base", 1, 10.0)?;
    let base_str = g(base);
    let base_log = base.ln();
    each(ec, fe, move |s, expr| {
        s.values.iter_mut().for_each(|v| *v = v.ln() / base_log);
        s.tag("log", base_str.clone());
        s.rename(expr, format!("log({},{base_str})", s.name));
    })
}

pub(super) fn logit(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 1, 1, "1")?;
    map_values(ec, fe, "logit", Some("logit"), |v| (v / (1.0 - v)).ln())
}

pub(super) fn min_max(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 1, 1, "1")?;
    each(ec, fe, |s, expr| {
        let or_zero = |v: f64| if v.is_nan() { 0.0 } else { v };
        let min = or_zero(AggrFunc::Min.call(&s.values));
        let range = or_zero(AggrFunc::Max.call(&s.values)) - min;
        for v in &mut s.values {
            *v = (*v - min) / range;
            if v.is_infinite() {
                *v = 0.0;
            }
        }
        s.rename(expr, format!("minMax({})", s.name));
    })
}

/// Returns the delta and the new previous value of a counter which may wrap at `max_v` or
/// reset to `min_v`.
fn non_negative_delta(curr: f64, prev: f64, max_v: f64, min_v: f64) -> (f64, f64) {
    if !max_v.is_nan() && curr > max_v || !min_v.is_nan() && curr < min_v {
        return (f64::NAN, f64::NAN);
    }
    if curr.is_nan() || prev.is_nan() {
        return (f64::NAN, curr);
    }
    if curr >= prev {
        return (curr - prev, curr);
    }
    if !max_v.is_nan() {
        let min_v = if min_v.is_nan() { 0.0 } else { min_v };
        return (max_v + 1.0 + curr - prev - min_v, curr);
    }
    if !min_v.is_nan() {
        return (curr - min_v, curr);
    }
    (f64::NAN, curr)
}

pub(super) fn non_negative_derivative(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 1, 3, "from 1 to 3")?;
    let max_value = get_optional_number(&fe.args, "maxValue", 1, f64::NAN)?;
    let min_value = get_optional_number(&fe.args, "minValue", 2, f64::NAN)?;
    each(ec, fe, move |s, expr| {
        let mut prev = f64::NAN;
        for v in &mut s.values {
            (*v, prev) = non_negative_delta(*v, prev, max_value, min_value);
        }
        s.tag("nonNegativeDerivative", "1");
        s.rename(expr, format!("nonNegativeDerivative({})", s.name));
    })
}

pub(super) fn per_second(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args_expecting(fe, 1, 3, "from 1 to 3 args")?;
    let max_value = get_optional_number(&fe.args, "maxValue", 1, f64::NAN)?;
    let min_value = get_optional_number(&fe.args, "minValue", 2, f64::NAN)?;
    each(ec, fe, move |s, expr| {
        let mut prev = f64::NAN;
        let mut prev_ts = None;
        for (v, &ts) in s.values.iter_mut().zip(&s.timestamps) {
            let delta;
            (delta, prev) = non_negative_delta(*v, prev, max_value, min_value);
            let step_secs = prev_ts.map_or(f64::NAN, |p| (ts - p) as f64 / 1000.0);
            prev_ts = Some(ts);
            *v = delta / step_secs;
        }
        s.tag("perSecond", "1");
        s.rename(expr, format!("perSecond({})", s.name));
    })
}

pub(super) fn offset_to_zero(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 1, 1, "1")?;
    each(ec, fe, |s, expr| {
        let min = AggrFunc::Min.call(&s.values);
        s.values.iter_mut().for_each(|v| *v -= min);
        s.tag("offsetToZero", g(min));
        s.rename(expr, format!("offsetToZero({})", s.name));
    })
}

fn remove_values(
    ec: &EvalConfig,
    fe: &Arc<FuncExpr>,
    name: &'static str,
    remove: fn(f64, f64) -> bool,
) -> Result<NextSeries> {
    check_args(fe, 2, 2, "2")?;
    let n = get_number(&fe.args, "n", 1)?;
    each(ec, fe, move |s, expr| {
        s.values.iter_mut().filter(|v| remove(**v, n)).for_each(|v| *v = f64::NAN);
        s.rename(expr, format!("{name}({},{})", s.name, g(n)));
    })
}

pub(super) fn remove_above_value(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    remove_values(ec, fe, "removeAboveValue", |v, n| v > n)
}

pub(super) fn remove_below_value(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    remove_values(ec, fe, "removeBelowValue", |v, n| v < n)
}

pub(super) fn round_function(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 1, 2, "1 or 2")?;
    let precision = get_optional_number(&fe.args, "precision", 1, 0.0)?;
    // `math.Pow10`
    let product: f64 = format!("1e{}", go_int(precision).clamp(-400, 400)).parse().unwrap_or(1.0);
    each(ec, fe, move |s, expr| {
        s.values.iter_mut().for_each(|v| *v = (*v * product).round() / product);
        let name =
            if precision == 0.0 { format!("round({})", s.name) } else { format!("round({},{})", s.name, g(precision)) };
        s.rename(expr, name);
    })
}

pub(super) fn scale(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 2, 2, "2")?;
    let factor = get_number(&fe.args, "factor", 1)?;
    each(ec, fe, move |s, expr| {
        s.values.iter_mut().for_each(|v| *v *= factor);
        s.rename(expr, format!("scale({},{})", s.name, g(factor)));
    })
}

pub(super) fn scale_to_seconds(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 2, 2, "2")?;
    let seconds = get_number(&fe.args, "seconds", 1)?;
    let seconds_str = g(seconds);
    each(ec, fe, move |s, expr| {
        let secs = |a: i64, b: i64| (b - a) as f64 / 1000.0;
        let ts = &s.timestamps;
        let mut step = if ts.len() > 1 { secs(ts[0], ts[1]) } else { f64::NAN };
        for (i, v) in s.values.iter_mut().enumerate() {
            if i > 0 && i < ts.len() {
                step = secs(ts[i - 1], ts[i]);
            }
            *v *= seconds / step;
        }
        s.tag("scaleToSeconds", seconds_str.clone());
        s.rename(expr, format!("scaleToSeconds({},{seconds_str})", s.name));
    })
}

pub(super) fn is_non_null(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 1, 1, "1")?;
    map_values(ec, fe, "isNonNull", Some("1"), |v| if v.is_nan() { 0.0 } else { 1.0 })
}

pub(super) fn sigmoid(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args_expecting(fe, 1, 1, "1 arg")?;
    map_values(ec, fe, "sigmoid", Some("sigmoid"), |v| 1.0 / (1.0 + (-v).exp()))
}

pub(super) fn square_root(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args_expecting(fe, 1, 1, "1 arg")?;
    map_values(ec, fe, "squareRoot", Some("1"), |v| v.powf(0.5))
}

pub(super) fn stacked(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args_expecting(fe, 1, 2, "from 1 to 2 args")?;
    let stack_name = get_optional_string(&fe.args, "stackName", 1, "__DEFAULT__")?;
    let mut next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    let step = peek_step(&mut next, ec.storage_step)?;
    let mut total = vec![0.0; ec.points_len(step)?];
    let expr = expr_of(fe);
    let ec = ec.clone();
    Ok(filter_series(next, move |s| {
        // Consolidation aligns the points in time. Otherwise stacking has little sense.
        s.consolidate(&ec, step)?;
        for (v, total) in s.values.iter_mut().zip(&mut total) {
            if !v.is_nan() {
                *total += *v;
                *v = *total;
            }
        }
        if &*stack_name == "__DEFAULT__" {
            s.tag("stacked", &*stack_name);
            s.name = format!("stacked({})", s.name);
        }
        s.expr = expr.clone();
        s.path_expression.clone_from(&s.name);
        Ok(true)
    }))
}
