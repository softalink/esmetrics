//! The functions which create series.

use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use esm_runtime::gofmt::format_g as g;

use super::{check_args, check_args_expecting, expr_of};
use crate::graphite::args::{get_number, get_optional_number, get_optional_string, get_string};
use crate::graphite::eval::safe_path_expression;
use crate::graphite::names::Tags;
use crate::graphite::series::{EvalConfig, Series, go_int, max_graphite_series};
use crate::graphite::source::{NextSeries, map_series, search_series, single_series};
use crate::graphite::tags_api::get_search_query_for_exprs;
use crate::graphite::time::parse_time;
use crate::graphiteql::{Expr, FuncExpr, quote_string};

pub(super) fn constant_line(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    if fe.args.len() != 1 {
        bail!("expecting a single arg; got {}", fe.args.len());
    }
    let n = get_number(&fe.args, "value", 0)?;
    Ok(line(ec, &expr_of(fe), n))
}

fn line(ec: &EvalConfig, expr: &Expr, n: f64) -> NextSeries {
    let step = ec.end_time.wrapping_sub(ec.start_time) / 2;
    let timestamps = vec![ec.start_time, ec.start_time + step, ec.start_time + 2 * step];
    let mut s = Series::new(g(n), expr.clone(), timestamps, vec![n; 3], step);
    s.path_expression = safe_path_expression(expr);
    single_series(s)
}

pub(super) fn threshold(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args_expecting(fe, 1, 3, "from 1 to 3 args")?;
    let value = get_number(&fe.args, "value", 0)?;
    let label = get_optional_string(&fe.args, "label", 1, "")?;
    get_optional_string(&fe.args, "color", 2, "")?;
    let expr = expr_of(fe);
    let next = line(ec, &expr, value);
    if label.is_empty() {
        return Ok(next);
    }
    Ok(map_series(next, move |s| s.set_name(&expr, label.to_string())))
}

/// A series with the points `start, start+step, ..` up to `end`, which `inclusive` includes.
fn generated(
    ec: &EvalConfig,
    name: &str,
    expr: Expr,
    step: i64,
    inclusive: bool,
    value: impl FnMut(i64) -> f64,
) -> Result<Series> {
    // Checks the number of points.
    ec.points_len(step)?;
    let end = if inclusive { ec.end_time.saturating_add(1) } else { ec.end_time };
    let timestamps: Vec<i64> =
        std::iter::successors(Some(ec.start_time), |ts| ts.checked_add(step)).take_while(|&ts| ts < end).collect();
    let values = timestamps.iter().copied().map(value).collect();
    Ok(Series::new(name.to_owned(), expr, timestamps, values, step))
}

/// The step arg in seconds as milliseconds. Go loops forever on a step below 1ms.
fn step_msecs(step: f64) -> Result<i64> {
    let msecs = go_int(step * 1000.0);
    if msecs <= 0 {
        bail!("step must be positive; got {}", g(step));
    }
    Ok(msecs)
}

pub(super) fn identity(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 1, 1, "1")?;
    let name = get_string(&fe.args, "name", 0)?;
    let s = generated(ec, &name, expr_of(fe), 60_000, false, |ts| ts as f64 / 1000.0)?;
    Ok(single_series(s))
}

pub(super) fn random_walk(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 1, 2, "1 or 2")?;
    let name = get_string(&fe.args, "name", 0)?;
    let step = get_optional_number(&fe.args, "step", 1, 60.0)?;
    let step = step_msecs(step)?;
    let mut v = 0.0;
    let s = generated(ec, &name, expr_of(fe), step, false, |_| {
        let current = v;
        v += rand::random::<f64>() - 0.5;
        current
    })?;
    Ok(single_series(s))
}

pub(super) fn sin_function(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args_expecting(fe, 1, 3, "from 1 to 3 args")?;
    let name = get_string(&fe.args, "name", 0)?;
    let amplitude = get_optional_number(&fe.args, "amplitude", 1, 1.0)?;
    let step = get_optional_number(&fe.args, "step", 2, 60.0)?;
    let step = step_msecs(step)?;
    let s = generated(ec, &name, expr_of(fe), step, false, |ts| amplitude * (ts as f64 / 1000.0).sin())?;
    Ok(single_series(s))
}

pub(super) fn time_function(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args_expecting(fe, 1, 2, "1 or 2 args")?;
    let name = get_string(&fe.args, "name", 0)?;
    let step = get_optional_number(&fe.args, "step", 1, 60.0)?;
    let step = step_msecs(step)?;
    let s = generated(ec, &name, expr_of(fe), step, true, |ts| (ts / 1000) as f64)?;
    Ok(single_series(s))
}

pub(super) fn events(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    let tags = fe
        .args
        .iter()
        .map(|a| match &a.expr {
            Expr::String(s) => Ok(quote_string(s)),
            e => Err(anyhow!("expecting string tag; got {}", e.type_name())),
        })
        .collect::<Result<Vec<_>>>()?;
    let step = ec.storage_step;
    let name = format!("events({})", tags.join(","));
    let values = vec![f64::NAN; ec.points_len(step)?];
    let mut s = Series::new(name.clone(), expr_of(fe), ec.new_timestamps(step)?, values, step);
    s.tags = Tags::from([("name".to_owned(), name)]);
    Ok(single_series(s))
}

pub(super) fn vertical_line(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args_expecting(fe, 1, 3, "1, 2 or 3 args")?;
    let ts = parse_time(ec.current_time, &get_string(&fe.args, "ts", 0)?)?;
    let name = get_optional_string(&fe.args, "label", 1, "")?;
    let start = ec.start_time;
    if ts < start {
        bail!("verticalLine(): timestamp {ts} exists before start of range: {start}");
    }
    let end = ec.end_time;
    if ts > end {
        bail!("verticalLine(): timestamp {ts} exists after end of range: {end}");
    }
    let s = Series::new(name.to_string(), expr_of(fe), vec![ts, ts], vec![1.0, 1.0], end - start);
    Ok(single_series(s))
}

pub(super) fn series_by_tag(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    if fe.args.is_empty() {
        bail!("at least one tagExpression must be passed to seriesByTag");
    }
    let expressions = (0..fe.args.len())
        .map(|i| get_string(&fe.args, "tagExpressions", i).map(|s| s.to_string()))
        .collect::<Result<Vec<_>>>()?;
    let mut sq = get_search_query_for_exprs(
        ec.storage.tenants(),
        ec.current_time,
        ec.etfs.to_vec(),
        &expressions,
        max_graphite_series(),
    )?;
    sq.min_timestamp = ec.start_time;
    sq.max_timestamp = ec.end_time;
    let expr = expr_of(fe);
    let path_expression = safe_path_expression(&expr);
    search_series(ec, sq, expr, path_expression)
}
