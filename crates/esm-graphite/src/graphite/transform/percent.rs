//! The percentage and percentile functions.

use std::sync::Arc;

use anyhow::{Result, bail};
use esm_runtime::gofmt::format_g as g;

use super::aggregate::{aggregated_series, group_series_by_nodes};
use super::{check_args, expr_of};
use crate::graphite::aggr::{AggrFunc, percentile};
use crate::graphite::aggr_state::AggrState;
use crate::graphite::args::{eval_series_list, get_nodes, get_number, get_optional_arg, get_optional_bool};
use crate::graphite::eval::eval_expr;
use crate::graphite::names::{Tags, format_aggr_func_for_percent_series_names};
use crate::graphite::series::{EvalConfig, Series};
use crate::graphite::source::{
    NextSeries, fetch_normalized_series, filter_series, for_each_series, map_series, multi_series, peek_step,
    single_series,
};
use crate::graphiteql::{Expr, FuncExpr};

/// Renames a series and sets its `name` tag.
fn rename_with_tag(s: &mut Series, expr: &Expr, name: String) {
    s.tag("name", name.clone());
    s.rename(expr, name);
}

fn percent_of(s: &mut Series, total: &[f64]) {
    s.values.iter_mut().zip(total).for_each(|(v, t)| *v = *v / t * 100.0);
}

fn percent_of_series(expr: &Expr, s: &mut Series, total: &Series) {
    percent_of(s, &total.values);
    let name = format!("asPercent({},{})", s.name, total.name);
    rename_with_tag(s, expr, name);
}

/// The sum of the series and the name of the sum.
fn total_of(ec: &EvalConfig, series: &[Series], step: i64) -> Result<(Vec<f64>, String)> {
    let mut sum = AggrState::sum(ec.points_len(step)?);
    let mut expressions = Vec::with_capacity(series.len());
    for s in series {
        expressions.push(s.path_expression.clone());
        sum.update(&s.values)?;
    }
    let name = format_aggr_func_for_percent_series_names("sum", &expressions);
    Ok((sum.finalize(ec.x_files_factor), name))
}

fn percent_of_total(ec: &EvalConfig, expr: &Expr, series: &mut [Series], step: i64) -> Result<()> {
    let (total, total_name) = total_of(ec, series, step)?;
    for s in series {
        percent_of(s, &total);
        let name = format!("asPercent({},{total_name})", s.name);
        rename_with_tag(s, expr, name);
    }
    Ok(())
}

fn fetch_by_nodes(
    ec: &EvalConfig,
    next: NextSeries,
    nodes: &[Expr],
) -> Result<(std::collections::BTreeMap<String, Vec<Series>>, i64)> {
    let (series, step) = fetch_normalized_series(ec, next)?;
    Ok((group_series_by_nodes(series, nodes), step))
}

pub(super) fn as_percent(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 1, usize::MAX, "at least 1")?;
    let total_arg = get_optional_arg(&fe.args, "total", 1).map_or(Expr::None, |a| a.expr.clone());
    let nodes = if fe.args.len() > 2 { get_nodes(&fe.args[2..])? } else { Vec::new() };
    let next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    let expr = expr_of(fe);
    match total_arg {
        Expr::None => {
            if nodes.is_empty() {
                let (mut series, step) = fetch_normalized_series(ec, next)?;
                percent_of_total(ec, &expr, &mut series, step)?;
                return Ok(multi_series(series));
            }
            let (groups, step) = fetch_by_nodes(ec, next, &nodes)?;
            let mut all = Vec::new();
            for mut series in groups.into_values() {
                percent_of_total(ec, &expr, &mut series, step)?;
                all.append(&mut series);
            }
            Ok(multi_series(all))
        }
        Expr::Number(total) => {
            if !nodes.is_empty() {
                bail!("unexpected non-empty nodes for numeric total");
            }
            Ok(map_series(next, move |s| {
                s.values.iter_mut().for_each(|v| *v = *v / total * 100.0);
                s.rename(&expr, format!("asPercent({},{})", s.name, g(total)));
            }))
        }
        total_expr => {
            let next_total = eval_expr(ec, &total_expr)?;
            if nodes.is_empty() {
                percent_of_query(ec, expr, next, next_total)
            } else {
                percent_of_query_by_nodes(ec, &expr, next, next_total, &nodes)
            }
        }
    }
}

fn percent_of_query(ec: &EvalConfig, expr: Expr, next: NextSeries, next_total: NextSeries) -> Result<NextSeries> {
    let (mut totals, step_total) = fetch_normalized_series(ec, next_total)?;
    if totals.is_empty() {
        // The `total` expression matches zero series.
        return Ok(multi_series(Vec::new()));
    }
    if totals.len() == 1
        && let Some(total) = totals.pop()
    {
        let ec = ec.clone();
        return Ok(filter_series(next, move |s| {
            s.consolidate(&ec, step_total)?;
            percent_of_series(&expr, s, &total);
            Ok(true)
        }));
    }
    let (mut series, step) = fetch_normalized_series(ec, next)?;
    if series.len() != totals.len() {
        bail!("unexpected number of series returned by total expression; got {}; want {}", totals.len(), series.len());
    }
    if step != step_total {
        bail!("step mismatch for series and total series: {step} vs {step_total}");
    }
    for (s, total) in series.iter_mut().zip(&totals) {
        percent_of_series(&expr, s, total);
    }
    Ok(multi_series(series))
}

fn percent_of_query_by_nodes(
    ec: &EvalConfig,
    expr: &Expr,
    next: NextSeries,
    next_total: NextSeries,
    nodes: &[Expr],
) -> Result<NextSeries> {
    let (mut groups, step) = fetch_by_nodes(ec, next, nodes)?;
    let (total_groups, step_total) = fetch_by_nodes(ec, next_total, nodes)?;
    if step != step_total {
        bail!("step mismatch for series and total series: {step} vs {step_total}");
    }
    let mut all = Vec::new();
    for (key, totals) in total_groups {
        let (total, total_name) = total_of(ec, &totals, step)?;
        let Some(series) = groups.remove(&key) else {
            let values = vec![f64::NAN; ec.points_len(step)?];
            let name = format!("asPercent(MISSING,{total_name})");
            let tags = Tags::from([("name".to_owned(), name.clone())]);
            all.push(aggregated_series(ec, name.clone(), tags, values, expr.clone(), name, step)?);
            continue;
        };
        for mut s in series {
            percent_of(&mut s, &total);
            let name = format!("asPercent({},{total_name})", s.name);
            rename_with_tag(&mut s, expr, name);
            all.push(s);
        }
    }
    // The series without a matching total.
    for mut s in groups.into_values().flatten() {
        s.values.fill(f64::NAN);
        let name = format!("asPercent({},MISSING)", s.name);
        rename_with_tag(&mut s, expr, name);
        all.push(s);
    }
    Ok(multi_series(all))
}

pub(super) fn n_percentile(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 2, 2, "2")?;
    let n = get_number(&fe.args, "n", 1)?;
    let n_str = g(n);
    let next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    let expr = expr_of(fe);
    Ok(map_series(next, move |s| {
        let p = percentile(n, &s.values);
        s.values.fill(p);
        s.tag("nPercentile", n_str.clone());
        s.rename(&expr, format!("nPercentile({},{n_str})", s.name));
    }))
}

pub(super) fn percentile_of_series(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 2, 3, "2 or 3")?;
    let n = get_number(&fe.args, "n", 1)?;
    // Go doesn't use `interpolate` either.
    get_optional_bool(&fe.args, "interpolate", 2, false)?;
    let mut next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    let step = peek_step(&mut next, ec.storage_step)?;
    let mut state = AggrState::percentile(ec.points_len(step)?, n);
    let mut expressions = Vec::new();
    for_each_series(next, |mut s| {
        s.consolidate(ec, step)?;
        state.update(&s.values)?;
        expressions.push(s.path_expression);
        Ok(())
    })?;
    // Take the first expression, as Graphite does.
    let Some(first) = expressions.iter().min() else { return Ok(multi_series(Vec::new())) };
    let name = format!("percentileOfSeries({first},{})", g(n));
    let tags = Tags::from([("name".to_owned(), name.clone())]);
    let values = state.finalize(ec.x_files_factor);
    let s = aggregated_series(ec, name.clone(), tags, values, expr_of(fe), name, step)?;
    Ok(single_series(s))
}

fn remove_by_percentile(
    ec: &EvalConfig,
    fe: &Arc<FuncExpr>,
    name: &'static str,
    remove: fn(f64, f64) -> bool,
) -> Result<NextSeries> {
    check_args(fe, 2, 2, "2")?;
    let n = get_number(&fe.args, "n", 1)?;
    let next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    let expr = expr_of(fe);
    Ok(map_series(next, move |s| {
        let limit = AggrFunc::Percentile(n).call(&s.values);
        s.values.iter_mut().filter(|v| remove(**v, limit)).for_each(|v| *v = f64::NAN);
        s.rename(&expr, format!("{name}({},{})", s.name, g(n)));
    }))
}

pub(super) fn remove_above_percentile(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    remove_by_percentile(ec, fe, "removeAbovePercentile", |v, max| v > max)
}

pub(super) fn remove_below_percentile(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    remove_by_percentile(ec, fe, "removeBelowPercentile", |v, min| v < min)
}

pub(super) fn remove_between_percentile(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 2, 2, "2")?;
    let mut n = get_number(&fe.args, "n", 1)?;
    if n > 50.0 {
        n = 100.0 - n;
    }
    let mut next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    let step = peek_step(&mut next, ec.storage_step)?;
    let mut low = AggrState::percentile(ec.points_len(step)?, n);
    let mut high = AggrState::percentile(ec.points_len(step)?, 100.0 - n);
    let mut series = Vec::new();
    for_each_series(next, |mut s| {
        s.consolidate(ec, step)?;
        low.update(&s.values)?;
        high.update(&s.values)?;
        series.push(s);
        Ok(())
    })?;
    let lows = low.finalize(ec.x_files_factor);
    let highs = high.finalize(ec.x_files_factor);
    let expr = expr_of(fe);
    series.retain(|s| s.values.iter().zip(lows.iter().zip(&highs)).any(|(v, (low, high))| v < low || v > high));
    series.iter_mut().for_each(|s| s.expr = expr.clone());
    Ok(multi_series(series))
}
