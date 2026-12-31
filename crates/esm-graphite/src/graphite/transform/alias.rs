//! The functions which rename or annotate the series.

use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use esm_runtime::gofmt::{self, format_g as g};

use super::{check_args, check_args_expecting, expr_of};
use crate::graphite::aggr::{AggrFunc, get_aggr_func};
use crate::graphite::args::{
    eval_series_list, get_nodes, get_number, get_optional_number, get_regexp, get_regexp_replacement, get_string,
    replace_all,
};
use crate::graphite::eval::exec_expr;
use crate::graphite::names::{get_name_from_nodes, get_path_from_name};
use crate::graphite::series::{EvalConfig, Series, go_int};
use crate::graphite::source::{NextSeries, fetch_all_series, filter_series, map_series};
use crate::graphiteql::{Expr, FuncExpr, quote_string};

/// Passes every series of the `seriesList` arg through `f`.
fn each(ec: &EvalConfig, fe: &Arc<FuncExpr>, mut f: impl FnMut(&mut Series, &Expr) + 'static) -> Result<NextSeries> {
    let next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    let expr = expr_of(fe);
    Ok(map_series(next, move |s| f(s, &expr)))
}

/// A function which only validates its args.
fn keep(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    each(ec, fe, |s, expr| s.expr = expr.clone())
}

pub(super) fn alias(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 2, 2, "2")?;
    let new_name = get_string(&fe.args, "newName", 1)?;
    each(ec, fe, move |s, expr| s.set_name(expr, new_name.to_string()))
}

pub(super) fn alias_by_metric(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 1, 1, "1")?;
    each(ec, fe, |s, expr| {
        let mut path = get_path_from_name(&s.name);
        if let Some(n) = path.rfind('.').filter(|&n| n > 0) {
            path.drain(..=n);
        }
        s.set_name(expr, path);
    })
}

pub(super) fn alias_by_node(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 1, usize::MAX, "at least 1")?;
    let nodes = get_nodes(&fe.args[1..])?;
    each(ec, fe, move |s, expr| {
        let name = get_name_from_nodes(&s.name, &s.tags, &nodes);
        s.set_name(expr, name);
    })
}

pub(super) fn alias_query(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 4, 4, "4")?;
    let re = get_regexp(&fe.args, "search", 1)?;
    let replace = get_regexp_replacement(&fe.args, "replace", 2)?;
    let new_name = get_string(&fe.args, "newName", 3)?;
    let next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    let expr = expr_of(fe);
    let ec = ec.clone();
    Ok(filter_series(next, move |s| {
        let query = replace_all(&re, &s.name, &replace);
        let quoted = || gofmt::quote(&query);
        let next = exec_expr(&ec, &query).with_context(|| format!("cannot evaluate query {}", quoted()))?;
        let series = fetch_all_series(next).with_context(|| format!("cannot fetch series for query {}", quoted()))?;
        let first = series.first().ok_or_else(|| anyhow!("cannot find series for query {}", quoted()))?;
        let v = AggrFunc::Last.call(&first.values);
        if v.is_nan() {
            bail!("cannot find values for query {}", quoted());
        }
        let f = if v.is_finite() { format!("{v:.6}") } else { g(v) };
        let name = new_name.replace("%d", &go_int(v).to_string()).replace("%g", &g(v)).replace("%f", &f);
        s.set_name(&expr, name);
        Ok(true)
    }))
}

pub(super) fn alias_sub(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 3, 3, "3")?;
    let re = get_regexp(&fe.args, "search", 1)?;
    let replace = get_regexp_replacement(&fe.args, "replace", 2)?;
    each(ec, fe, move |s, expr| {
        let name = replace_all(&re, &s.name, &replace);
        s.set_name(expr, name);
    })
}

pub(super) fn alpha(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 2, 2, "2")?;
    get_number(&fe.args, "alpha", 1)?;
    keep(ec, fe)
}

pub(super) fn color(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 2, 2, "2")?;
    get_string(&fe.args, "theColor", 1)?;
    keep(ec, fe)
}

pub(super) fn line_width(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 2, 2, "2")?;
    get_number(&fe.args, "width", 1)?;
    keep(ec, fe)
}

pub(super) fn area_between(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 1, 1, "1")?;
    let next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    let expr = expr_of(fe);
    let mut found = 0;
    Ok(filter_series(next, move |s| {
        found += 1;
        if found > 2 {
            bail!("expecting exactly two series; got more series");
        }
        s.tag("areaBetween", "1");
        s.rename(&expr, format!("areaBetween({})", s.name));
        Ok(true)
    }))
}

fn consolidate_by_func(ec: &EvalConfig, fe: &Arc<FuncExpr>, func_name: Arc<str>) -> Result<NextSeries> {
    let next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    let func = get_aggr_func(&func_name)?;
    let expr = expr_of(fe);
    Ok(map_series(next, move |s| {
        s.consolidate_func = Some(func);
        s.tag("consolidateBy", &*func_name);
        s.rename(&expr, format!("consolidateBy({},{})", s.name, quote_string(&func_name)));
    }))
}

pub(super) fn consolidate_by(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 2, 2, "2")?;
    let func_name = get_string(&fe.args, "consolidationFunc", 1)?;
    consolidate_by_func(ec, fe, func_name)
}

pub(super) fn cumulative(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 1, 1, "1")?;
    consolidate_by_func(ec, fe, "sum".into())
}

pub(super) fn dashed(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 1, 2, "1 or 2")?;
    let dash_length = g(get_optional_number(&fe.args, "dashLength", 1, 5.0)?);
    each(ec, fe, move |s, expr| {
        s.tag("dashed", dash_length.clone());
        s.set_name(expr, format!("dashed({},{dash_length})", s.name));
    })
}

pub(super) fn draw_as_infinite(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 1, 1, "1")?;
    each(ec, fe, |s, expr| {
        s.tag("drawAsInfinite", "1");
        s.set_name(expr, format!("drawAsInfinite({})", s.name));
    })
}

pub(super) fn second_y_axis(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 1, 1, "1")?;
    each(ec, fe, |s, expr| {
        s.tag("secondYAxis", "1");
        s.set_name(expr, format!("secondYAxis({})", s.name));
    })
}

pub(super) fn substr(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args_expecting(fe, 1, 3, "from 1 to 3 args")?;
    let start = go_int(get_optional_number(&fe.args, "start", 1, 0.0)?);
    let stop = go_int(get_optional_number(&fe.args, "stop", 2, 0.0)?);
    each(ec, fe, move |s, expr| {
        let path = get_path_from_name(&s.name);
        let parts: Vec<&str> = path.split('.').collect();
        let len = parts.len() as i64;
        let clamp = |i: i64| {
            if i > len {
                len
            } else if i < 0 {
                len.saturating_add(i).max(0)
            } else {
                i
            }
        };
        let start = clamp(start);
        let stop = if stop == 0 { len } else { clamp(stop) }.max(start);
        let name = parts[start as usize..stop as usize].join(".");
        s.set_name(expr, name);
    })
}
