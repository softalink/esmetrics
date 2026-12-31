//! The sorting functions.

use std::cmp::Ordering;
use std::sync::Arc;

use anyhow::Result;

use super::{check_args_expecting, expr_of};
use crate::graphite::aggr::{AggrFunc, get_aggr_func};
use crate::graphite::args::{eval_series_list, get_optional_bool, get_optional_string};
use crate::graphite::natural_compare::natural_less;
use crate::graphite::series::EvalConfig;
use crate::graphite::source::{NextSeries, fetch_all_series, filter_series, multi_series};
use crate::graphiteql::{Expr, FuncExpr};

/// Sorts the series by the aggregate of their values; NaN aggregates come first.
fn sort_generic(expr: &Expr, next: NextSeries, func_name: &str, reverse: bool) -> Result<NextSeries> {
    let func = get_aggr_func(func_name)?;
    let mut weighted: Vec<_> = fetch_all_series(next)?
        .into_iter()
        .map(|mut s| {
            let v = func.call(&s.values);
            s.expr = expr.clone();
            (if v.is_nan() { f64::NEG_INFINITY } else { v }, s)
        })
        .collect();
    weighted.sort_by(|a, b| {
        let order = a.0.partial_cmp(&b.0).unwrap_or(Ordering::Equal);
        if reverse { order.reverse() } else { order }
    });
    Ok(multi_series(weighted.into_iter().map(|(_, s)| s).collect()))
}

fn sort_fixed(ec: &EvalConfig, fe: &Arc<FuncExpr>, func_name: &str) -> Result<NextSeries> {
    check_args_expecting(fe, 1, 1, "1 arg")?;
    let next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    sort_generic(&expr_of(fe), next, func_name, true)
}

pub(super) fn sort_by_total(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    sort_fixed(ec, fe, "sum")
}

pub(super) fn sort_by_maxima(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    sort_fixed(ec, fe, "max")
}

pub(super) fn sort_by_minima(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args_expecting(fe, 1, 1, "1 arg")?;
    let next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    // Filter out series with all the values smaller than 0.
    let next = filter_series(next, |s| {
        let max = AggrFunc::Max.call(&s.values);
        Ok(max > 0.0)
    });
    sort_generic(&expr_of(fe), next, "min", false)
}

pub(super) fn sort_by(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args_expecting(fe, 1, 3, "from 1 to 3 args")?;
    let func_name = get_optional_string(&fe.args, "func", 1, "average")?;
    let reverse = get_optional_bool(&fe.args, "reverse", 2, false)?;
    let next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    sort_generic(&expr_of(fe), next, &func_name, reverse)
}

pub(super) fn sort_by_name(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args_expecting(fe, 1, 3, "from 1 to 3 args")?;
    let natural = get_optional_bool(&fe.args, "natural", 1, false)?;
    let reverse = get_optional_bool(&fe.args, "reverse", 2, false)?;
    let next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    let expr = expr_of(fe);
    let mut series = fetch_all_series(next)?;
    series.iter_mut().for_each(|s| s.expr = expr.clone());
    series.sort_by(|a, b| {
        let (a, b) = if reverse { (&b.name, &a.name) } else { (&a.name, &b.name) };
        if !natural {
            a.cmp(b)
        } else if natural_less(a, b) {
            Ordering::Less
        } else if natural_less(b, a) {
            Ordering::Greater
        } else {
            Ordering::Equal
        }
    });
    Ok(multi_series(series))
}
