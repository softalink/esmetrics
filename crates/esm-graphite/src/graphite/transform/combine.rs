//! The functions which combine, shift and substitute series lists.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use esm_runtime::gofmt::format_g as g;

use super::{check_args, check_args_expecting, expr_of};
use crate::graphite::args::{
    eval_series_list, get_number, get_optional_arg, get_optional_bool, get_optional_number, get_optional_string,
    get_regexp, get_regexp_replacement, get_string, replace_all,
};
use crate::graphite::eval::{eval_expr, exec_expr};
use crate::graphite::names::get_path_from_name;
use crate::graphite::series::{EvalConfig, go_int};
use crate::graphite::source::{
    NextSeries, fetch_normalized_series, filter_series, for_each_series, map_series, series_group, zero_series,
};
use crate::graphite::time::{parse_interval, parse_time};
use crate::graphiteql::{ArgExpr, Expr, FuncExpr, quote_string};

pub(super) fn group(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    group_series_lists(ec, &fe.args, Some(expr_of(fe)))
}

pub(super) fn group_series_lists(ec: &EvalConfig, args: &[ArgExpr], expr: Option<Expr>) -> Result<NextSeries> {
    let streams = (0..args.len()).map(|i| eval_series_list(ec, args, "seriesList", i)).collect::<Result<Vec<_>>>()?;
    Ok(series_group(streams, expr))
}

pub(super) fn apply_by_node(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 3, 4, "from 3 to 4")?;
    let node_num = go_int(get_number(&fe.args, "nodeNum", 1)?);
    let template = get_string(&fe.args, "templateFunction", 2)?;
    let new_name = get_optional_string(&fe.args, "newName", 3, "")?;
    let mut next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    let mut next_template = zero_series();
    let mut prefix = String::new();
    let mut visited = HashSet::new();
    let expr = expr_of(fe);
    let ec = ec.clone();
    Ok(Box::new(move || {
        loop {
            if let Some(mut s) = next_template()? {
                if !new_name.is_empty() {
                    s.name = new_name.replace('%', &prefix);
                }
                s.expr = expr.clone();
                s.path_expression.clone_from(&prefix);
                return Ok(Some(s));
            }
            loop {
                let Some(s) = next()? else { return Ok(None) };
                prefix = get_path_from_name(&s.name);
                let nodes: Vec<&str> = prefix.split('.').collect();
                if let Ok(n) = usize::try_from(node_num)
                    && n < nodes.len()
                {
                    prefix = nodes[..=n].join(".");
                }
                if visited.insert(prefix.clone()) {
                    break;
                }
            }
            next_template = exec_expr(&ec, &template.replace('%', &prefix))?;
        }
    }))
}

pub(super) fn fallback_series(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    if fe.args.len() != 2 {
        bail!("unexpected number of arg; got {}; want 2", fe.args.len());
    }
    let mut next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    let mut fetched = false;
    let mut fallback_used = false;
    let expr = expr_of(fe);
    let fe = Arc::clone(fe);
    let ec = ec.clone();
    Ok(Box::new(move || {
        loop {
            if let Some(mut s) = next()? {
                fetched = true;
                s.expr = expr.clone();
                return Ok(Some(s));
            }
            if fallback_used || fetched {
                return Ok(None);
            }
            next = eval_series_list(&ec, &fe.args, "fallback", 1)?;
            fallback_used = true;
        }
    }))
}

pub(super) fn set_x_files_factor(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 2, 2, "2")?;
    let x_files_factor = get_number(&fe.args, "xFilesFactor", 1)?;
    let mut ec = ec.clone();
    ec.x_files_factor = x_files_factor;
    let next = eval_series_list(&ec, &fe.args, "seriesList", 0)?;
    let x_files_factor_str = g(x_files_factor);
    let expr = expr_of(fe);
    Ok(map_series(next, move |s| {
        s.x_files_factor = x_files_factor;
        s.tag("xFilesFactor", x_files_factor_str.clone());
        s.expr = expr.clone();
    }))
}

/// Go adds the minus sign to positive shifts without an explicit plus sign.
fn signed_shift(s: &str) -> Result<i64> {
    let delta = parse_interval(s)?;
    Ok(if delta > 0 && !s.starts_with('+') { -delta } else { delta })
}

fn shifted(ec: &EvalConfig, delta: i64) -> EvalConfig {
    let mut ec = ec.clone();
    ec.start_time = ec.start_time.wrapping_add(delta);
    ec.end_time = ec.end_time.wrapping_add(delta);
    ec
}

pub(super) fn time_shift(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args_expecting(fe, 2, 4, "from 2 to 4 args")?;
    let shift_str = get_string(&fe.args, "timeShift", 1)?;
    let shift = signed_shift(&shift_str)?;
    let reset_end = get_optional_bool(&fe.args, "resetEnd", 2, true)?;
    // Go doesn't use `alignDST` yet.
    get_optional_bool(&fe.args, "alignDST", 3, false)?;
    let next = eval_series_list(&shifted(ec, shift), &fe.args, "seriesList", 0)?;
    let end = ec.end_time;
    let expr = expr_of(fe);
    Ok(map_series(next, move |s| {
        if reset_end && let Some(n) = s.timestamps.iter().position(|&ts| ts > end) {
            s.timestamps.truncate(n);
            s.values.truncate(n);
        }
        s.timestamps.iter_mut().for_each(|ts| *ts = ts.wrapping_sub(shift));
        s.tag("timeShift", &*shift_str);
        s.set_name(&expr, format!("timeShift({},{})", s.name, quote_string(&shift_str)));
    }))
}

/// The maximum number of series lists of `timeStack`; Go has no limit and runs out of memory.
const MAX_TIME_SHIFTS: i64 = 10_000;

pub(super) fn time_stack(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args_expecting(fe, 1, 4, "from 1 to 4 args")?;
    let unit = get_optional_string(&fe.args, "timeShiftUnit", 1, "1d")?;
    let delta = signed_shift(&unit)?;
    let start = get_optional_number(&fe.args, "timeShiftStart", 2, 0.0)?;
    let end = get_optional_number(&fe.args, "timeShiftEnd", 3, 7.0)?;
    if end < start {
        bail!("timeShiftEnd={} cannot be smaller than timeShiftStart={}", g(end), g(start));
    }
    let (start, end) = (go_int(start), go_int(end));
    if end.saturating_sub(start) >= MAX_TIME_SHIFTS {
        bail!("too many time shifts; mustn't exceed {MAX_TIME_SHIFTS}");
    }
    let expr = expr_of(fe);
    let mut streams = Vec::new();
    for shift in start..=end {
        let delta = delta.wrapping_mul(shift);
        let next = eval_series_list(&shifted(ec, delta), &fe.args, "seriesList", 0)?;
        let unit = Arc::clone(&unit);
        let shift = shift.to_string();
        let expr = expr.clone();
        streams.push(map_series(next, move |s| {
            s.timestamps.iter_mut().for_each(|ts| *ts = ts.wrapping_sub(delta));
            s.tag("timeShiftUnit", &*unit);
            s.tag("timeShift", shift.clone());
            s.rename(&expr, format!("timeShift({},{unit},{shift})", s.name));
        }));
    }
    Ok(series_group(streams, Some(expr)))
}

pub(super) fn time_slice(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args_expecting(fe, 2, 3, "2 or 3 args")?;
    let start = parse_time(ec.current_time, &get_string(&fe.args, "startSliceAt", 1)?)?;
    let end = parse_time(ec.current_time, &get_optional_string(&fe.args, "endSliceAt", 2, "now")?)?;
    let next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    let start_secs = (start / 1000).to_string();
    let end_secs = (end / 1000).to_string();
    let expr = expr_of(fe);
    Ok(map_series(next, move |s| {
        for (v, &ts) in s.values.iter_mut().zip(&s.timestamps) {
            if ts < start || ts > end {
                *v = f64::NAN;
            }
        }
        s.tag("timeSliceStart", start_secs.clone());
        s.tag("timeSliceEnd", end_secs.clone());
        s.set_name(&expr, format!("timeSlice({},{start_secs},{end_secs})", s.name));
    }))
}

pub(super) fn transform_null(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args_expecting(fe, 1, 3, "1,2 or 3 args")?;
    let default = get_optional_number(&fe.args, "default", 1, 0.0)?;
    let default_str = g(default);
    let expr = expr_of(fe);
    let Some(reference) = get_optional_arg(&fe.args, "referenceSeries", 2) else {
        // Replace all NaNs with the default value.
        let next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
        return Ok(map_series(next, move |s| {
            s.values.iter_mut().filter(|v| v.is_nan()).for_each(|v| *v = default);
            s.tag("transformNull", default_str.clone());
            s.rename(&expr, format!("transformNull({},{default_str})", s.name));
        }));
    };
    // Replace NaNs only at the points where referenceSeries has a non-NaN value. The series
    // must be normalized in order to match the points.
    let next_reference = eval_expr(ec, &reference.expr).context("cannot evaluate referenceSeries")?;
    let (references, step) = fetch_normalized_series(ec, next_reference)?;
    let mut replace = vec![false; ec.points_len(step)?];
    for s in &references {
        replace.iter_mut().zip(&s.values).for_each(|(r, v)| *r |= !v.is_nan());
    }
    let next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    let ec = ec.clone();
    Ok(filter_series(next, move |s| {
        s.consolidate(&ec, step)?;
        for (v, &replace) in s.values.iter_mut().zip(&replace) {
            if replace && v.is_nan() {
                *v = default;
            }
        }
        s.tag("transformNull", default_str.clone());
        s.tag("referenceSeries", "1");
        s.rename(&expr, format!("transformNull({},{default_str},referenceSeries)", s.name));
        Ok(true)
    }))
}

pub(super) fn unique(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    let seen = Rc::new(RefCell::new(HashSet::new()));
    let mut streams = Vec::new();
    for i in 0..fe.args.len() {
        let next = eval_series_list(ec, &fe.args, "seriesList", i)?;
        let seen = Rc::clone(&seen);
        streams.push(filter_series(next, move |s| Ok(seen.borrow_mut().insert(s.name.clone()))));
    }
    Ok(series_group(streams, Some(expr_of(fe))))
}

pub(super) fn use_series_above(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    if fe.args.len() != 4 {
        return Err(anyhow!("unexpected number of args: {}; expecting 4 args", fe.args.len()));
    }
    let value = get_number(&fe.args, "value", 1)?;
    let search = get_regexp(&fe.args, "search", 2)?;
    let replace = get_regexp_replacement(&fe.args, "replace", 3)?;
    let next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    let mut names = Vec::new();
    for_each_series(next, |s| {
        // Go skips a value only if `v <= value`, so NaN on either side selects the series.
        if s.values.iter().any(|v| !matches!(v.partial_cmp(&value), Some(Ordering::Less | Ordering::Equal))) {
            names.push(replace_all(&search, &s.name, &replace));
        }
        Ok(())
    })?;
    exec_expr(ec, &format!("group({})", names.join(",")))
}
