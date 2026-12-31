//! The functions over moving windows.

use std::sync::Arc;

use anyhow::{Context, Result, bail};

use super::{check_args, check_args_expecting, expr_of};
use crate::graphite::aggr::{AggrFunc, get_aggr_func};
use crate::graphite::args::{eval_series_list, get_arg, get_number, get_optional_number, get_optional_string};
use crate::graphite::eval::eval_expr;
use crate::graphite::series::{EvalConfig, go_int, points_len};
use crate::graphite::source::{NextSeries, for_each_series, map_series, peek_step};
use crate::graphite::time::parse_interval;
use crate::graphiteql::{ArgExpr, Expr, FuncExpr};

fn moving(ec: &EvalConfig, fe: &Arc<FuncExpr>, func_name: &str) -> Result<NextSeries> {
    check_args(fe, 2, 3, "2 or 3")?;
    let window_size = get_arg(&fe.args, "windowSize", 1)?;
    let x_files_factor = get_optional_number(&fe.args, "xFilesFactor", 2, ec.x_files_factor)?;
    let series_list = get_arg(&fe.args, "seriesList", 0)?;
    moving_window_generic(ec, fe, series_list, window_size, func_name, x_files_factor)
}

macro_rules! moving_functions {
    ($($ident:ident($func_name:literal),)*) => {
        $(pub(super) fn $ident(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
            moving(ec, fe, $func_name)
        })*
    };
}

moving_functions! {
    moving_average("average"),
    moving_max("max"),
    moving_median("median"),
    moving_min("min"),
    moving_sum("sum"),
}

pub(super) fn moving_window(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 2, 4, "from 2 to 4")?;
    let window_size = get_arg(&fe.args, "windowSize", 1)?;
    let func_name = get_optional_string(&fe.args, "func", 2, "avg")?;
    let x_files_factor = get_optional_number(&fe.args, "xFilesFactor", 3, ec.x_files_factor)?;
    let series_list = get_arg(&fe.args, "seriesList", 0)?;
    moving_window_generic(ec, fe, series_list, window_size, &func_name, x_files_factor)
}

/// Returns the window size in milliseconds and, for a number arg, in steps.
fn get_window_size(ec: &EvalConfig, arg: &ArgExpr) -> Result<(i64, f64)> {
    let (window_size, steps) = match &arg.expr {
        Expr::Number(n) => (go_int(n * ec.storage_step as f64), *n),
        Expr::String(s) => (parse_interval(s).context("cannot parse windowSize")?, 0.0),
        e => bail!("unexpected type for windowSize arg: {}; expecting number or string", e.type_name()),
    };
    if window_size <= 0 {
        bail!("windowSize must be positive; got {window_size}ms");
    }
    Ok((window_size, steps))
}

/// `strings.Title`
fn title(s: &str) -> String {
    let mut separator = true;
    s.chars()
        .flat_map(|c| {
            let upper = separator;
            separator = !(c.is_alphanumeric() || c == '_');
            if upper { c.to_uppercase().collect::<Vec<_>>() } else { vec![c] }
        })
        .collect()
}

fn moving_window_generic(
    ec: &EvalConfig,
    fe: &Arc<FuncExpr>,
    series_list: &ArgExpr,
    window_size_arg: &ArgExpr,
    func_name: &str,
    x_files_factor: f64,
) -> Result<NextSeries> {
    let (mut window_size, steps) = get_window_size(ec, window_size_arg)?;
    let window_size_str = window_size_arg.expr.to_string();
    let func = get_aggr_func(func_name)?;
    let mut shifted = ec.clone();
    shifted.start_time = ec.start_time.wrapping_sub(window_size);
    let mut next = eval_expr(&shifted, &series_list.expr)?;
    let step = peek_step(&mut next, ec.storage_step)?;
    if steps > 0.0 && step != ec.storage_step {
        // The inner function changes the step and the moving* function refers to it. Adjust
        // the start time and evaluate the inner function on the adjusted time range.
        for_each_series(next, |_| Ok(()))?;
        window_size = go_int(steps * step as f64);
        shifted = ec.clone();
        shifted.start_time = ec.start_time.wrapping_sub(window_size);
        next = eval_expr(&shifted, &series_list.expr)?;
    }
    let tag_name = format!("moving{}", title(func_name));
    let (start, end) = (shifted.start_time.saturating_add(window_size), shifted.end_time);
    // Go loops forever on a step which isn't positive, if there are series.
    let step = step.max(1);
    points_len(start, end, step)?;
    let expr = expr_of(fe);
    Ok(map_series(next, move |s| {
        let len = s.timestamps.len().min(s.values.len());
        let mut timestamps = Vec::new();
        let mut values = Vec::new();
        let mut ts_end = start;
        let (mut i, mut j) = (0, 0);
        while ts_end <= end {
            let ts_start = ts_end.saturating_sub(window_size);
            while i < len && s.timestamps[i] < ts_start {
                i += 1;
            }
            j = j.max(i);
            while j < len && s.timestamps[j] < ts_end {
                j += 1;
            }
            values.push(func.apply(x_files_factor, &s.values[i..j]));
            timestamps.push(ts_end);
            let Some(next_end) = ts_end.checked_add(step) else { break };
            ts_end = next_end;
        }
        s.timestamps = timestamps;
        s.values = values;
        s.tag(tag_name.clone(), window_size_str.clone());
        s.rename(&expr, format!("{tag_name}({},{window_size_str})", s.name));
    }))
}

pub(super) fn exponential_moving_average(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 2, 2, "2")?;
    let arg = get_arg(&fe.args, "windowSize", 1)?;
    let window_size_str = arg.expr.to_string();
    let (c, window_size) = match &arg.expr {
        Expr::String(s) => {
            let ws = parse_interval(s).context("cannot parse windowSize")?;
            (2.0 / (ws as f64 / 1000.0 + 1.0), ws)
        }
        Expr::Number(n) => (2.0 / (n + 1.0), go_int(n * ec.storage_step as f64)),
        e => bail!("windowSize must be either string or number; got {}", e.type_name()),
    };
    let mut shifted = ec.clone();
    shifted.start_time = ec.start_time.wrapping_sub(window_size.wrapping_abs());
    let next = eval_series_list(&shifted, &fe.args, "seriesList", 0)?;
    let start = ec.start_time;
    let expr = expr_of(fe);
    Ok(map_series(next, move |s| {
        let i = s.timestamps.iter().position(|&ts| ts >= start).unwrap_or(s.timestamps.len());
        let i = i.min(s.values.len());
        let mut ema = AggrFunc::Avg.call(&s.values[..i]);
        if ema.is_nan() {
            ema = 0.0;
        }
        s.values.drain(..i);
        s.timestamps.drain(..i);
        for v in &mut s.values {
            ema = c * *v + (1.0 - c) * ema;
            *v = ema;
        }
        s.tag("exponentialMovingAverage", window_size_str.clone());
        s.rename(&expr, format!("exponentialMovingAverage({},{window_size_str})", s.name));
    }))
}

pub(super) fn stdev(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args_expecting(fe, 2, 3, "from 2 to 3 args")?;
    let points_f = get_number(&fe.args, "points", 1)?;
    let points = go_int(points_f);
    let points_str = points.to_string();
    let window_tolerance = get_optional_number(&fe.args, "windowTolerance", 2, 0.1)?;
    let next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    let expr = expr_of(fe);
    Ok(map_series(next, move |s| {
        let (mut sum, mut sum2, mut n) = (0.0, 0.0, 0i64);
        let values = &s.values;
        let dst = values
            .iter()
            .enumerate()
            .map(|(i, &v)| {
                if !v.is_nan() {
                    n += 1;
                    sum += v;
                    sum2 += v * v;
                }
                let i = i as i64;
                if i >= points {
                    let old = usize::try_from(i.saturating_sub(points)).ok().and_then(|j| values.get(j));
                    if let Some(&old) = old.filter(|v| !v.is_nan()) {
                        n -= 1;
                        sum -= old;
                        sum2 -= old * old;
                    }
                }
                if n > 0 && n as f64 / points_f >= window_tolerance {
                    (n as f64 * sum2 - sum * sum).sqrt() / n as f64
                } else {
                    f64::NAN
                }
            })
            .collect();
        s.values = dst;
        s.tag("stdev", points_str.clone());
        s.set_name(&expr, format!("stdev({},{points_str})", s.name));
    }))
}
