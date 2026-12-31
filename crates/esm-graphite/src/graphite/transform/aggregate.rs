//! The functions which aggregate several series.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use anyhow::{Result, anyhow, bail};

use super::combine::group_series_lists;
use super::{check_args, expr_of};
use crate::graphite::aggr::{AggrFunc, get_aggr_func};
use crate::graphite::aggr_state::AggrState;
use crate::graphite::args::{
    eval_series_list, get_ints, get_nodes, get_optional_bool, get_optional_number, get_optional_string, get_string,
};
use crate::graphite::eval::safe_path_expression_from_string;
use crate::graphite::names::{
    Tags, format_aggr_func_for_series_names, format_key_from_tags, format_paths_from_series_expressions,
    get_name_from_nodes, get_path_from_name,
};
use crate::graphite::series::{EvalConfig, Series};
use crate::graphite::source::{
    NextSeries, fetch_normalized_series, filter_series, for_each_series, map_series, multi_series, peek_step,
    single_series, zero_series,
};
use crate::graphiteql::{Expr, FuncExpr};

/// Keeps the tags which have the same value in `other`.
fn retain_common_tags(tags: &mut Tags, other: &Tags) {
    tags.retain(|k, v| other.get(k).map_or("", String::as_str) == v);
}

/// A series with the result of an aggregation over the whole time range.
pub(super) fn aggregated_series(
    ec: &EvalConfig,
    name: String,
    tags: Tags,
    values: Vec<f64>,
    expr: Expr,
    path_expression: String,
    step: i64,
) -> Result<Series> {
    let timestamps = ec.new_timestamps(step)?;
    let mut s = Series::new(name, expr, timestamps, values, step);
    s.tags = tags;
    s.path_expression = path_expression;
    Ok(s)
}

pub(super) fn aggregate(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 2, 3, "2 or 3")?;
    let func_name = get_string(&fe.args, "func", 1)?;
    let func_name = func_name.strip_suffix("Series").unwrap_or(&func_name);
    let x_files_factor = get_optional_number(&fe.args, "xFilesFactor", 2, ec.x_files_factor)?;
    let next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    aggregate_series(ec, expr_of(fe), next, func_name, x_files_factor)
}

fn aggregate_series(
    ec: &EvalConfig,
    expr: Expr,
    mut next: NextSeries,
    func_name: &str,
    x_files_factor: f64,
) -> Result<NextSeries> {
    let step = peek_step(&mut next, ec.storage_step)?;
    let mut state = AggrState::new(ec.points_len(step)?, func_name)?;
    let mut tags: Option<Tags> = None;
    let mut expressions = Vec::new();
    for_each_series(next, |mut s| {
        s.consolidate(ec, step)?;
        state.update(&s.values)?;
        match &mut tags {
            Some(tags) => retain_common_tags(tags, &s.tags),
            None => tags = Some(s.tags),
        }
        expressions.push(s.path_expression);
        Ok(())
    })?;
    let Some(mut tags) = tags else { return Ok(zero_series()) };
    let name = format_aggr_func_for_series_names(func_name, &expressions);
    tags.insert("aggregatedBy".to_owned(), func_name.to_owned());
    if tags.get("name").is_none_or(String::is_empty) {
        tags.insert("name".to_owned(), name.clone());
    }
    let path_expression = safe_path_expression_from_string(name.clone());
    let values = state.finalize(x_files_factor);
    Ok(single_series(aggregated_series(ec, name, tags, values, expr, path_expression, step)?))
}

/// Aggregates all the series list args of `fe`.
fn aggregate_generic(ec: &EvalConfig, fe: &Arc<FuncExpr>, func_name: &str) -> Result<NextSeries> {
    let next = group_series_lists(ec, &fe.args, Some(expr_of(fe)))?;
    aggregate_series(ec, expr_of(fe), next, func_name, ec.x_files_factor)
}

macro_rules! aggregate_functions {
    ($($ident:ident: $generic:ident($func_name:literal),)*) => {
        $(pub(super) fn $ident(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
            $generic(ec, fe, $func_name)
        })*
    };
}

aggregate_functions! {
    average_series: aggregate_generic("average"),
    count_series: aggregate_generic("count"),
    diff_series: aggregate_generic("diff"),
    max_series: aggregate_generic("max"),
    min_series: aggregate_generic("min"),
    multiply_series: aggregate_generic("multiply"),
    pow_series: aggregate_generic("pow"),
    range_of_series: aggregate_generic("rangeOf"),
    stddev_series: aggregate_generic("stddev"),
    sum_series: aggregate_generic("sum"),
    average_series_with_wildcards: with_wildcards_generic("average"),
    multiply_series_with_wildcards: with_wildcards_generic("multiply"),
    sum_series_with_wildcards: with_wildcards_generic("sum"),
    sum_series_lists: series_lists_generic("sum"),
    multiply_series_lists: series_lists_generic("multiply"),
    diff_series_lists: series_lists_generic("diff"),
}

pub(super) fn aggregate_line(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 1, 3, "1, 2 or 3")?;
    let func_name = get_optional_string(&fe.args, "func", 1, "avg")?;
    let func = get_aggr_func(&func_name)?;
    let keep_step = get_optional_bool(&fe.args, "keepStep", 2, false)?;
    let next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    let expr = expr_of(fe);
    let (start, end) = (ec.start_time, ec.end_time);
    Ok(map_series(next, move |s| {
        let v = func.call(&s.values);
        if keep_step {
            s.values.fill(v);
        } else {
            s.timestamps = vec![start, end.wrapping_add(start) / 2, end];
            s.values = vec![v; 3];
        }
        let v_str = if v.is_nan() { "None".to_owned() } else { esm_runtime::gofmt::format_g(v) };
        s.rename(&expr, format!("aggregateLine({},{v_str})", s.name));
    }))
}

pub(super) fn aggregate_with_wildcards(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 2, usize::MAX, "at least 2")?;
    let func_name = get_string(&fe.args, "func", 1)?;
    let positions = get_ints(&fe.args[2..], "positions")?;
    let next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    with_wildcards(ec, fe, next, &func_name, &positions)
}

fn with_wildcards_generic(ec: &EvalConfig, fe: &Arc<FuncExpr>, func_name: &str) -> Result<NextSeries> {
    if fe.args.is_empty() {
        bail!("unexpected number of args; got {}; must be at least 1", fe.args.len());
    }
    let positions = get_ints(&fe.args[1..], "position")?;
    let next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    with_wildcards(ec, fe, next, func_name, &positions)
}

fn with_wildcards(
    ec: &EvalConfig,
    fe: &Arc<FuncExpr>,
    next: NextSeries,
    func_name: &str,
    positions: &[i64],
) -> Result<NextSeries> {
    let positions: BTreeSet<i64> = positions.iter().copied().collect();
    group_by_key(ec, expr_of(fe), next, func_name, |name, _| {
        let path = get_path_from_name(name);
        let parts: Vec<&str> =
            path.split('.').enumerate().filter(|(i, _)| !positions.contains(&(*i as i64))).map(|(_, p)| p).collect();
        parts.join(".")
    })
}

fn group_by_key(
    ec: &EvalConfig,
    expr: Expr,
    mut next: NextSeries,
    func_name: &str,
    key_func: impl Fn(&str, &Tags) -> String,
) -> Result<NextSeries> {
    let step = peek_step(&mut next, ec.storage_step)?;
    struct Group {
        key: String,
        state: AggrState,
        tags: Tags,
        expressions: Vec<String>,
    }
    let mut groups: Vec<Group> = Vec::new();
    let mut by_key: HashMap<String, usize> = HashMap::new();
    for_each_series(next, |mut s| {
        s.consolidate(ec, step)?;
        let key = key_func(&s.name, &s.tags);
        let group = match by_key.get(&key) {
            Some(&i) => {
                retain_common_tags(&mut groups[i].tags, &s.tags);
                &mut groups[i]
            }
            None => {
                let state = AggrState::new(ec.points_len(step)?, func_name)?;
                by_key.insert(key.clone(), groups.len());
                groups.push(Group { key, state, tags: s.tags, expressions: Vec::new() });
                let last = groups.len() - 1;
                &mut groups[last]
            }
        };
        group.state.update(&s.values)?;
        group.expressions.push(s.path_expression);
        Ok(())
    })?;
    let mut series = Vec::with_capacity(groups.len());
    for g in groups {
        let mut tags = g.tags;
        if tags.get("name").is_none_or(String::is_empty) {
            let short = func_name.strip_suffix("Series").unwrap_or(func_name);
            let paths = format_paths_from_series_expressions(&g.expressions, true);
            tags.insert("name".to_owned(), format!("{short}Series({paths})"));
        }
        tags.insert("aggregatedBy".to_owned(), func_name.to_owned());
        let path_expression = tags.get("name").cloned().unwrap_or_default();
        let values = g.state.finalize(ec.x_files_factor);
        series.push(aggregated_series(ec, g.key, tags, values, expr.clone(), path_expression, step)?);
    }
    Ok(multi_series(series))
}

pub(super) fn group_by_node(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 2, 3, "2 or 3")?;
    let nodes = get_nodes(&fe.args[1..2])?;
    let callback = get_optional_string(&fe.args, "callback", 2, "average")?;
    let next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    group_by_key(ec, expr_of(fe), next, &callback, |name, tags| get_name_from_nodes(name, tags, &nodes))
}

pub(super) fn group_by_nodes(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 2, usize::MAX, "at least 2")?;
    let callback = get_string(&fe.args, "callback", 1)?;
    let nodes = get_nodes(&fe.args[2..])?;
    let next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    group_by_key(ec, expr_of(fe), next, &callback, |name, tags| get_name_from_nodes(name, tags, &nodes))
}

pub(super) fn group_by_tags(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 2, usize::MAX, "at least 2")?;
    let callback = get_string(&fe.args, "callback", 1)?;
    let tag_keys = fe.args[2..]
        .iter()
        .map(|a| match &a.expr {
            Expr::String(s) => Ok(s.to_string()),
            e => Err(anyhow!("unexpected tag type: {}; expecting string", e.type_name())),
        })
        .collect::<Result<BTreeSet<String>>>()?;
    let next = eval_series_list(ec, &fe.args, "seriesList", 0)?;
    group_by_key(ec, expr_of(fe), next, &callback, |_, tags| format_key_from_tags(tags, &tag_keys, &callback))
}

pub(super) fn divide_series(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 2, 2, "2")?;
    let divisor = eval_series_list(ec, &fe.args, "divisorSeries", 1)?;
    let (mut divisors, step) = fetch_normalized_series(ec, divisor)?;
    if divisors.len() > 1 {
        bail!("unexpected number of divisorSeries; got {}; want 1", divisors.len());
    }
    let dividend = eval_series_list(ec, &fe.args, "dividendSeriesList", 0)?;
    let expr = expr_of(fe);
    let Some(divisor) = divisors.pop() else {
        return Ok(map_series(dividend, move |s| {
            s.values.fill(f64::NAN);
            s.rename(&expr, format!("divideSeries({},MISSING)", s.name));
        }));
    };
    let ec = ec.clone();
    Ok(filter_series(dividend, move |s| {
        s.consolidate(&ec, step)?;
        s.values.iter_mut().zip(&divisor.values).for_each(|(v, d)| *v /= d);
        s.rename(&expr, format!("divideSeries({},{})", s.name, divisor.name));
        Ok(true)
    }))
}

fn series_lists_generic(ec: &EvalConfig, fe: &Arc<FuncExpr>, func_name: &str) -> Result<NextSeries> {
    let func = get_aggr_func(func_name)?;
    let first = eval_series_list(ec, &fe.args, "seriesListFirstPos", 0)?;
    let second = eval_series_list(ec, &fe.args, "seriesListSecondPos", 1)?;
    series_list(ec, fe, first, second, func, func_name)
}

pub(super) fn aggregate_series_lists(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 3, 4, "3 or 4")?;
    let func_name = get_string(&fe.args, "func", 2)?;
    series_lists_generic(ec, fe, &func_name)
}

pub(super) fn divide_series_lists(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    check_args(fe, 2, 2, "2")?;
    let dividend = eval_series_list(ec, &fe.args, "dividendSeriesList", 0)?;
    let divisor = eval_series_list(ec, &fe.args, "divisorSeriesList", 1)?;
    series_list(ec, fe, dividend, divisor, AggrFunc::Divide, "divide")
}

/// Aggregates the series of two lists pair by pair.
fn series_list(
    ec: &EvalConfig,
    fe: &Arc<FuncExpr>,
    first: NextSeries,
    second: NextSeries,
    func: AggrFunc,
    func_name: &str,
) -> Result<NextSeries> {
    let (mut first, step_first) = fetch_normalized_series(ec, first)?;
    let (second, step_second) = fetch_normalized_series(ec, second)?;
    if first.len() != second.len() {
        bail!(
            "first and second lists must have equal number of series; got {} vs {} series",
            first.len(),
            second.len()
        );
    }
    if step_first != step_second {
        bail!("step mismatch for first and second: {step_first} vs {step_second}");
    }
    let expr = expr_of(fe);
    for (s, other) in first.iter_mut().zip(&second) {
        s.values.iter_mut().zip(&other.values).for_each(|(v, w)| *v = func.call(&[*v, *w]));
        s.rename(&expr, format!("{func_name}Series({},{})", s.name, other.name));
    }
    Ok(multi_series(first))
}

pub(super) fn group_series_by_nodes(series: Vec<Series>, nodes: &[Expr]) -> BTreeMap<String, Vec<Series>> {
    let mut m: BTreeMap<String, Vec<Series>> = BTreeMap::new();
    for s in series {
        m.entry(get_name_from_nodes(&s.name, &s.tags, nodes)).or_default().push(s);
    }
    m
}

pub(super) fn weighted_average(ec: &EvalConfig, fe: &Arc<FuncExpr>) -> Result<NextSeries> {
    if fe.args.len() < 2 {
        bail!("unexpected number of args; got {}; want 2 at least", fe.args.len());
    }
    let nodes = get_nodes(&fe.args[2..])?;
    let average = eval_series_list(ec, &fe.args, "seriesListAvg", 0)?;
    let (series, step_avg) = fetch_normalized_series(ec, average)?;
    let weight = eval_series_list(ec, &fe.args, "seriesListWeight", 1)?;
    let (weights, step_weight) = fetch_normalized_series(ec, weight)?;
    if series.len() != weights.len() {
        bail!("series len mismatch, got seriesListAvg: {},seriesListWeight: {} ", series.len(), weights.len());
    }
    if step_avg != step_weight {
        bail!("step mismatch for seriesListAvg and seriesListWeight: {step_avg} vs {step_weight}");
    }
    let paths = |series: &[Series]| {
        let expressions: Vec<String> = series.iter().map(|s| s.path_expression.clone()).collect();
        format_paths_from_series_expressions(&expressions, true)
    };
    let (series_paths, weight_paths) = (paths(&series), paths(&weights));
    let step = step_avg;
    let mut weight_sum = AggrState::sum(ec.points_len(step)?);
    for s in &weights {
        weight_sum.update(&s.values)?;
    }
    let weight_groups = group_series_by_nodes(weights, &nodes);
    let mut sum = AggrState::sum(ec.points_len(step)?);
    let mut matched = false;
    for (key, mut group) in group_series_by_nodes(series, &nodes) {
        let Some(w) = weight_groups.get(&key).and_then(|g| g.last()) else { continue };
        let Some(mut s) = group.pop() else { continue };
        s.values.iter_mut().zip(&w.values).for_each(|(v, w)| *v *= w);
        sum.update(&s.values)?;
        matched = true;
    }
    if !matched {
        return Ok(multi_series(Vec::new()));
    }
    let mut values = sum.finalize(ec.x_files_factor);
    values.iter_mut().zip(weight_sum.finalize(ec.x_files_factor)).for_each(|(v, w)| *v /= w);
    let nodes: Vec<String> = nodes.iter().map(ToString::to_string).collect();
    let name = format!("weightedAverage({series_paths},{weight_paths},{})", nodes.join(","));
    let tags = Tags::from([("name".to_owned(), name.clone())]);
    let s = aggregated_series(ec, name.clone(), tags, values, expr_of(fe), name, step)?;
    Ok(single_series(s))
}
