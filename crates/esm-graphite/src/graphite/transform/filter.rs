//! The functions which select series.

use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use esm_runtime::gofmt;

use super::{check_args, expr_of};
use crate::graphite::aggr::{AggrFunc, get_aggr_func};
use crate::graphite::args::{
    eval_series_list, get_number, get_optional_number, get_optional_string, get_regexp, get_string,
};
use crate::graphite::series::{EvalConfig, Series, go_int};
use crate::graphite::source::{NextSeries, filter_series, for_each_series, multi_series};
use crate::graphiteql::{Expr, FuncExpr};

/// Keeps the series for which `keep` returns true.
fn select(ec: &EvalConfig, fe: &Arc<FuncExpr>, mut keep: impl FnMut(&Series) -> bool + 'static) -> Result<NextSeries> {
    let next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    let expr = expr_of(fe);
    Ok(filter_series(next, move |s| {
        let keep = keep(s);
        if keep {
            s.expr = expr.clone();
        }
        Ok(keep)
    }))
}

fn operator_func(operator: &str) -> Result<fn(f64, f64) -> bool> {
    Ok(match operator {
        "=" => |v, t| v == t,
        "!=" => |v, t| v != t,
        ">" => |v, t| v > t,
        ">=" => |v, t| v >= t,
        "<" => |v, t| v < t,
        "<=" => |v, t| v <= t,
        _ => return Err(anyhow!("unknown operator {}", gofmt::quote(operator))),
    })
}

fn filter_generic(expr: Expr, next: NextSeries, func_name: &str, operator: &str, threshold: f64) -> Result<NextSeries> {
    let func = get_aggr_func(func_name)?;
    let operator = operator_func(operator)?;
    Ok(filter_series(next, move |s| {
        let keep = operator(func.call(&s.values), threshold);
        if keep {
            s.expr = expr.clone();
        }
        Ok(keep)
    }))
}

pub(super) fn filter_series_func(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    if fe.args.len() != 4 {
        bail!("unexpected number of arg; got {}; want 4", fe.args.len());
    }
    let func_name = get_string(&fe.args, "func", 1)?;
    let operator = get_string(&fe.args, "operator", 2)?;
    let threshold = get_number(&fe.args, "threshold", 3)?;
    let next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    filter_generic(expr_of(fe), next, &func_name, &operator, threshold)
}

fn compare(ec: &EvalConfig, fe: &Arc<FuncExpr>, func_name: &str, operator: &str) -> Result<NextSeries> {
    check_args(fe, 2, 2, "2")?;
    let n = get_number(&fe.args, "n", 1)?;
    let next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    filter_generic(expr_of(fe), next, func_name, operator, n)
}

macro_rules! compare_functions {
    ($($ident:ident($func_name:literal, $operator:literal),)*) => {
        $(pub(super) fn $ident(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
            compare(ec, fe, $func_name, $operator)
        })*
    };
}

compare_functions! {
    average_above("average", ">"),
    average_below("average", "<"),
    current_above("current", ">"),
    current_below("current", "<"),
    maximum_above("max", ">"),
    maximum_below("max", "<"),
    minimum_above("min", ">"),
    minimum_below("min", "<"),
}

pub(super) fn exclude(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    if fe.args.len() != 2 {
        bail!("expecting two args; got {} args", fe.args.len());
    }
    let pattern = get_regexp(&fe.args, "pattern", 1)?;
    select(ec, fe, move |s| !pattern.is_match(&s.name))
}

pub(super) fn grep(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    if fe.args.len() != 2 {
        bail!("expecting two args; got {} args", fe.args.len());
    }
    let pattern = get_regexp(&fe.args, "pattern", 1)?;
    select(ec, fe, move |s| pattern.is_match(&s.name))
}

pub(super) fn limit(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 2, 2, "2")?;
    let n = go_int(get_number(&fe.args, "n", 1)?);
    let mut fetched = 0;
    select(ec, fe, move |_| {
        let keep = fetched < n;
        fetched += i64::from(keep);
        keep
    })
}

pub(super) fn remove_empty_series(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 1, 2, "1 or 2")?;
    let x_files_factor = get_optional_number(&fe.args, "xFilesFactor", 1, ec.x_files_factor)?;
    select(ec, fe, move |s| {
        let xff = if s.x_files_factor == 0.0 { x_files_factor } else { s.x_files_factor };
        let share = AggrFunc::Count.call(&s.values) / s.values.len() as f64;
        // A NaN share of an empty series keeps it, as in Go.
        share > xff || share.is_nan() || xff.is_nan()
    })
}

struct Weighted {
    v: f64,
    s: Series,
}

/// A bounded heap with the algorithm of Go's `container/heap`, which matters for NaN weights.
/// The root is the item for which `before` holds against all the others.
fn heap_offer(heap: &mut Vec<Weighted>, limit: i64, item: Weighted, before: fn(f64, f64) -> bool) {
    if (heap.len() as i64) < limit {
        heap.push(item);
        let mut j = heap.len() - 1;
        while j > 0 {
            let i = (j - 1) / 2;
            if !before(heap[j].v, heap[i].v) {
                break;
            }
            heap.swap(i, j);
            j = i;
        }
        return;
    }
    // Replace the root if the new item is further from it in the order.
    if heap.first().is_none_or(|root| !before(root.v, item.v)) {
        return;
    }
    heap[0] = item;
    let mut i = 0;
    loop {
        let mut j = 2 * i + 1;
        if j >= heap.len() {
            break;
        }
        if j + 1 < heap.len() && before(heap[j + 1].v, heap[j].v) {
            j += 1;
        }
        if !before(heap[j].v, heap[i].v) {
            break;
        }
        heap.swap(i, j);
        i = j;
    }
}

/// Keeps the `n` series with the highest (or lowest) aggregate, the best one last.
fn top(expr: Expr, next: NextSeries, n: f64, func_name: &str, lowest: bool) -> Result<NextSeries> {
    let func = get_aggr_func(func_name)?;
    let n = go_int(n);
    let before: fn(f64, f64) -> bool = if lowest { |a, b| a > b } else { |a, b| a < b };
    let mut heap = Vec::new();
    for_each_series(next, |s| {
        let v = func.call(&s.values);
        heap_offer(&mut heap, n, Weighted { v, s }, before);
        Ok(())
    })?;
    heap.sort_by(|a, b| {
        let order = a.v.partial_cmp(&b.v).unwrap_or_else(|| b.v.is_nan().cmp(&a.v.is_nan()));
        if lowest { order.reverse() } else { order }
    });
    Ok(multi_series(
        heap.into_iter()
            .map(|mut w| {
                w.s.expr = expr.clone();
                w.s
            })
            .collect(),
    ))
}

fn top_optional(ec: &EvalConfig, fe: &Arc<FuncExpr>, lowest: bool) -> Result<NextSeries> {
    check_args(fe, 1, 3, "from 1 to 3")?;
    let n = get_optional_number(&fe.args, "n", 1, 1.0)?;
    let func_name = get_optional_string(&fe.args, "func", 2, "average")?;
    let next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    top(expr_of(fe), next, n, &func_name, lowest)
}

fn top_by(ec: &EvalConfig, fe: &Arc<FuncExpr>, func_name: &str, lowest: bool) -> Result<NextSeries> {
    check_args(fe, 2, 2, "2")?;
    let n = get_number(&fe.args, "n", 1)?;
    let next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    top(expr_of(fe), next, n, func_name, lowest)
}

pub(super) fn highest(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    top_optional(ec, fe, false)
}

pub(super) fn lowest(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    top_optional(ec, fe, true)
}

macro_rules! top_functions {
    ($($ident:ident($func_name:literal, $lowest:literal),)*) => {
        $(pub(super) fn $ident(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
            top_by(ec, fe, $func_name, $lowest)
        })*
    };
}

top_functions! {
    highest_average("average", false),
    highest_current("current", false),
    highest_max("max", false),
    most_deviant("stddev", false),
    lowest_average("average", true),
    lowest_current("current", true),
}

pub(super) fn average_outside_percentile(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 2, 2, "2")?;
    let mut n = get_number(&fe.args, "n", 1)?;
    let next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    let mut series = Vec::new();
    for_each_series(next, |s| {
        series.push(Weighted { v: AggrFunc::Avg.call(&s.values), s });
        Ok(())
    })?;
    let averages: Vec<f64> = series.iter().map(|w| w.v).collect();
    if n > 50.0 {
        n = 100.0 - n;
    }
    let low = AggrFunc::Percentile(n).call(&averages);
    let high = AggrFunc::Percentile(100.0 - n).call(&averages);
    let expr = expr_of(fe);
    Ok(multi_series(
        series
            .into_iter()
            .filter(|w| w.v < low || w.v > high)
            .map(|mut w| {
                w.s.expr = expr.clone();
                w.s
            })
            .collect(),
    ))
}
