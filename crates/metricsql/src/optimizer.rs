//! Pushdown of common label filters (`optimizer.go`).
use std::collections::HashSet;

use crate::ast::{AggrFuncExpr, BinaryOpExpr, Expr};
use crate::functions::{is_aggr_func, is_rollup_func, is_transform_func};
use crate::gostr::{to_lower, to_runes};
use crate::metric_expr::LabelFilter;
use crate::parse::parse;
use crate::pushdown::pushdown_binary_op_filters_in_place;

/// Optimizes `e` in order to improve its performance.
///
/// It adds missing filters to `foo{filters1} op bar{filters2}` according to
/// <https://utcc.utoronto.ca/~cks/space/blog/sysadmin/PrometheusLabelNonOptimization>,
/// i.e. such query is converted to `foo{filters1, filters2} op bar{filters1, filters2}`.
pub fn optimize(e: &Expr) -> Expr {
    if !can_optimize(e) {
        return e.clone();
    }
    let mut e = clone_by_reparsing(e);
    optimize_in_place(&mut e);
    e
}

fn can_optimize(e: &Expr) -> bool {
    match e {
        Expr::Rollup(t) => can_optimize(&t.expr) || t.at.as_deref().is_some_and(can_optimize),
        Expr::Func(t) => t.args.iter().any(can_optimize),
        Expr::AggrFunc(t) => t.args.iter().any(can_optimize),
        Expr::BinaryOp(t) if t.fill_left.is_some() && t.fill_right.is_some() => {
            can_optimize(&t.left) || can_optimize(&t.right)
        }
        Expr::BinaryOp(_) => true,
        _ => false,
    }
}

/// Go's `Clone` parses the string representation again, which normalizes the expression: e.g. a
/// folded constant `+Inf` becomes `Inf` and `-1 ^ x` becomes `0 - (1 ^ x)`. The result of queries
/// depends on it, so it is done the same way here.
///
/// Go panics if the expression cannot be parsed back, e.g. `"a" + x`. It is copied then.
pub(crate) fn clone_by_reparsing(e: &Expr) -> Expr {
    parse(&e.to_string()).unwrap_or_else(|_| e.clone())
}

fn optimize_in_place(e: &mut Expr) {
    match e {
        Expr::Rollup(t) => {
            optimize_in_place(&mut t.expr);
            if let Some(at) = &mut t.at {
                optimize_in_place(at);
            }
        }
        Expr::Func(t) => t.args.iter_mut().for_each(optimize_in_place),
        Expr::AggrFunc(t) => t.args.iter_mut().for_each(optimize_in_place),
        Expr::BinaryOp(t) => {
            optimize_in_place(&mut t.left);
            optimize_in_place(&mut t.right);
            match (&t.fill_left, &t.fill_right) {
                // for two-sided fill, no cross-side pushdown.
                (Some(_), Some(_)) => {}
                // for fill_left(), only propagate filters from right to left.
                (Some(_), None) => {
                    let lfs = trim_filters_by_group_modifier(get_common_label_filters(&t.right), t);
                    pushdown_binary_op_filters_in_place(&lfs, &mut t.left);
                }
                // for fill_right(), only propagate filters from left to right.
                (None, Some(_)) => {
                    let lfs = trim_filters_by_group_modifier(get_common_label_filters(&t.left), t);
                    pushdown_binary_op_filters_in_place(&lfs, &mut t.right);
                }
                (None, None) => {
                    let lfs = common_binary_op_filters(t);
                    pushdown_binary_op_filters_in_place(&lfs, e);
                }
            }
        }
        _ => {}
    }
}

/// Returns the label filters which are common to all the series selected by `e`.
pub(crate) fn get_common_label_filters(e: &Expr) -> Vec<LabelFilter> {
    match e {
        Expr::Metric(t) => common_filters_without_metric_name(&t.label_filterss),
        Expr::Rollup(t) => get_common_label_filters(&t.expr),
        Expr::Func(t) => common_func_filters(&t.name, &t.args),
        Expr::AggrFunc(t) => {
            let args = &t.args;
            let lfs = if to_lower(&t.name) == "count_values" {
                match args.as_slice() {
                    [name, arg] => drop_label_filters_for_label_name(get_common_label_filters(arg), name),
                    _ => return Vec::new(),
                }
            } else if can_accept_multiple_args_for_aggr_func(&t.name) {
                intersect_label_filters_for_all_args(args)
            } else {
                match get_func_arg_for_optimization(&t.name, args.len()) {
                    Some(idx) => get_common_label_filters(&args[idx]),
                    None => return Vec::new(),
                }
            };
            trim_filters_by_aggr_modifier(lfs, t)
        }
        Expr::BinaryOp(t) => common_binary_op_filters(t),
        _ => Vec::new(),
    }
}

fn common_func_filters(name: &str, args: &[Expr]) -> Vec<LabelFilter> {
    let lower = to_lower(name);
    if matches!(&*lower, "range_normalize" | "union" | "") {
        return intersect_label_filters_for_all_args(args);
    }
    let Some((first, rest)) = args.split_first() else {
        return Vec::new();
    };
    match &*lower {
        "label_set" => common_filters_for_label_set(first, rest),
        "label_replace" | "label_join" | "label_map" | "label_match" | "label_mismatch" | "label_transform" => {
            match rest.first() {
                Some(label) => drop_label_filters_for_label_name(get_common_label_filters(first), label),
                None => Vec::new(),
            }
        }
        "label_copy" | "label_move" if rest.len() % 2 != 0 => Vec::new(),
        "label_copy" | "label_move" => {
            let names = rest.iter().skip(1).step_by(2);
            drop_label_filters_for_label_names(get_common_label_filters(first), names)
        }
        "label_del" | "label_uppercase" | "label_lowercase" | "labels_equal" => {
            drop_label_filters_for_label_names(get_common_label_filters(first), rest)
        }
        "label_keep" => keep_label_filters_for_label_names(get_common_label_filters(first), rest),
        "count_values_over_time" => match rest {
            [arg] => drop_label_filters_for_label_name(get_common_label_filters(arg), first),
            _ => Vec::new(),
        },
        _ => get_func_arg_for_optimization(name, args.len())
            .map_or_else(Vec::new, |idx| get_common_label_filters(&args[idx])),
    }
}

fn common_binary_op_filters(t: &BinaryOpExpr) -> Vec<LabelFilter> {
    let lfs_left = get_common_label_filters(&t.left);
    let lfs_right = get_common_label_filters(&t.right);
    match &*to_lower(&t.op) {
        // {fCommon, f1} or {fCommon, f2} -> {fCommon}
        // {fCommon, f1} or on() {fCommon, f2} -> {}
        // {fCommon, f1} or on(fCommon) {fCommon, f2} -> {fCommon}
        // {fCommon, f1} or on(f1) {fCommon, f2} -> {}
        // {fCommon, f1} or on(f2) {fCommon, f2} -> {}
        // {fCommon, f1} or on(f3) {fCommon, f2} -> {}
        "or" => trim_filters_by_group_modifier(intersect_label_filters(&lfs_left, lfs_right), t),
        // {f1} unless {f2} -> {f1}
        // {f1} unless on() {f2} -> {}
        // {f1} unless on(f1) {f2} -> {f1}
        // {f1} unless on(f2) {f2} -> {}
        // {f1} unless on(f1, f2) {f2} -> {f1}
        // {f1} unless on(f3) {f2} -> {}
        "unless" => trim_filters_by_group_modifier(lfs_left, t),
        // remove right from left, so filter in left can be pushed down to right.
        // {f1} ifnot `any` -> {f1}
        // see https://github.com/VictoriaMetrics/VictoriaMetrics/issues/8435
        "ifnot" => trim_filters_by_group_modifier(lfs_left, t),
        _ => match &*to_lower(&t.join_modifier.op) {
            // {f1} * group_left() {f2} -> {f1, f2}
            // {f1} * on() group_left() {f2} -> {f1}
            // {f1} * on(f1) group_left() {f2} -> {f1}
            // {f1} * on(f2) group_left() {f2} -> {f1, f2}
            // {f1} * on(f1, f2) group_left() {f2} -> {f1, f2}
            // {f1} * on(f3) group_left() {f2} -> {f1}
            "group_left" => {
                let lfs_left = trim_filters_by_join_modifier(lfs_left, t);
                union_label_filters(&lfs_left, &trim_filters_by_group_modifier(lfs_right, t))
            }
            // {f1} * group_right() {f2} -> {f1, f2}
            // {f1} * on() group_right() {f2} -> {f2}
            // {f1} * on(f1) group_right() {f2} -> {f1, f2}
            // {f1} * on(f2) group_right() {f2} -> {f2}
            // {f1} * on(f1, f2) group_right() {f2} -> {f1, f2}
            // {f1} * on(f3) group_right() {f2} -> {f2}
            "group_right" => {
                let lfs_left = trim_filters_by_group_modifier(lfs_left, t);
                union_label_filters(&lfs_left, &trim_filters_by_join_modifier(lfs_right, t))
            }
            // {f1} * {f2} -> {f1, f2}
            // {f1} * on() {f2} -> {}
            // {f1} * on(f1) {f2} -> {f1}
            // {f1} * on(f2) {f2} -> {f2}
            // {f1} * on(f1, f2) {f2} -> {f2}
            // {f1} * on(f3} {f2} -> {}
            _ => trim_filters_by_group_modifier(union_label_filters(&lfs_left, &lfs_right), t),
        },
    }
}

fn intersect_label_filters_for_all_args(args: &[Expr]) -> Vec<LabelFilter> {
    let Some((first, rest)) = args.split_first() else {
        return Vec::new();
    };
    rest.iter()
        .fold(get_common_label_filters(first), |lfs, arg| intersect_label_filters(&lfs, get_common_label_filters(arg)))
}

fn common_filters_for_label_set(arg: &Expr, pairs: &[Expr]) -> Vec<LabelFilter> {
    let mut lfs = get_common_label_filters(arg);
    for pair in pairs.chunks(2) {
        let [name @ Expr::String(label), Expr::String(value)] = pair else {
            return Vec::new();
        };
        if label.s == b"__name__" {
            continue;
        }
        lfs = drop_label_filters_for_label_name(lfs, name);
        // Invalid bytes are only kept in values. Label names are printed the same way anyway.
        let label = to_runes(&label.s).into_owned();
        lfs.push(LabelFilter { label, value: value.s.clone(), ..Default::default() });
    }
    lfs
}

pub(crate) fn trim_filters_by_aggr_modifier(lfs: Vec<LabelFilter>, afe: &AggrFuncExpr) -> Vec<LabelFilter> {
    match &*to_lower(&afe.modifier.op) {
        "by" => filter_label_filters_on(lfs, &afe.modifier.args),
        "without" => filter_label_filters_ignoring(lfs, &afe.modifier.args),
        _ => Vec::new(),
    }
}

/// Trims `lfs` by the `on()` or `ignoring()` modifier of `be`.
///
/// - It returns `lfs` as is if `be` doesn't contain any group modifier
/// - It returns only filters specified in `on()`
/// - It drops filters specified inside `ignoring()`
pub fn trim_filters_by_group_modifier(lfs: Vec<LabelFilter>, be: &BinaryOpExpr) -> Vec<LabelFilter> {
    match &*to_lower(&be.group_modifier.op) {
        "on" => filter_label_filters_on(lfs, &be.group_modifier.args),
        "ignoring" => filter_label_filters_ignoring(lfs, &be.group_modifier.args),
        _ => lfs,
    }
}

fn trim_filters_by_join_modifier(mut lfs: Vec<LabelFilter>, be: &BinaryOpExpr) -> Vec<LabelFilter> {
    let args = &be.join_modifier.args;
    if args.is_empty() {
        return lfs;
    }

    let skip_tags: HashSet<&[u8]> = if to_lower(&be.group_modifier.op) == "on" {
        be.group_modifier.args.iter().map(String::as_bytes).collect()
    } else {
        HashSet::new()
    };
    let prefix = be.join_modifier_prefix.as_ref().map_or(&[][..], |p| &p.s);

    // group_left(*) / group_right(*) copy all labels except labels from on(...).
    if matches!(args.as_slice(), [arg] if arg == "*") {
        lfs.retain(|lf| {
            if prefix.is_empty() {
                // Without prefix, every copied label may overwrite the
                // destination label. Labels from on(...) aren't copied.
                return skip_tags.contains(lf.label.as_bytes());
            }
            // With prefix, src label "a" may overwrite dst label
            // "<prefix>a", unless "a" belongs to on(...).
            match lf.label.as_bytes().strip_prefix(prefix) {
                Some(src_label) if !src_label.is_empty() => skip_tags.contains(src_label),
                _ => true,
            }
        });
        return lfs;
    }

    let mut overwritten_labels = Vec::new();
    for arg in args.iter().filter(|arg| !skip_tags.contains(arg.as_bytes())) {
        // The destination label isn't guaranteed to preserve its original
        // value after the join. It may be overwritten, or removed when the
        // source label is absent.
        overwritten_labels.push(arg.clone());

        // With a prefix, the copied source label is exposed under the
        // prefixed name, so that destination label may also be overwritten.
        if !prefix.is_empty() {
            overwritten_labels.push(to_runes(&[prefix, arg.as_bytes()].concat()).into_owned());
        }
    }
    filter_label_filters_ignoring(lfs, &overwritten_labels)
}

fn common_filters_without_metric_name(lfss: &[Vec<LabelFilter>]) -> Vec<LabelFilter> {
    let without_name =
        |lfs: &[LabelFilter]| lfs.iter().filter(|lf| lf.label != "__name__").cloned().collect::<Vec<_>>();
    let Some((first, rest)) = lfss.split_first() else {
        return Vec::new();
    };
    let mut lfs_a = without_name(first);
    for lfs in rest {
        if lfs_a.is_empty() {
            break;
        }
        lfs_a = intersect_label_filters(&lfs_a, without_name(lfs));
    }
    lfs_a
}

fn intersect_label_filters(lfs_a: &[LabelFilter], mut lfs_b: Vec<LabelFilter>) -> Vec<LabelFilter> {
    let set: HashSet<&LabelFilter> = lfs_a.iter().collect();
    lfs_b.retain(|lf| set.contains(lf));
    lfs_b
}

pub(crate) fn union_label_filters(lfs_a: &[LabelFilter], lfs_b: &[LabelFilter]) -> Vec<LabelFilter> {
    if lfs_a.is_empty() {
        return lfs_b.to_vec();
    }
    let set: HashSet<&LabelFilter> = lfs_a.iter().collect();
    let mut lfs = lfs_a.to_vec();
    lfs.extend(lfs_b.iter().filter(|lf| !set.contains(lf)).cloned());
    lfs
}

pub(crate) fn keep_label_filters_for_label_names(mut lfs: Vec<LabelFilter>, names: &[Expr]) -> Vec<LabelFilter> {
    let mut set = HashSet::with_capacity(names.len());
    for name in names {
        let Expr::String(name) = name else {
            return Vec::new();
        };
        set.insert(to_runes(&name.s));
    }
    lfs.retain(|lf| set.contains(lf.label.as_str()));
    lfs
}

pub(crate) fn drop_label_filters_for_label_names<'a>(
    lfs: Vec<LabelFilter>,
    names: impl IntoIterator<Item = &'a Expr>,
) -> Vec<LabelFilter> {
    names.into_iter().fold(lfs, drop_label_filters_for_label_name)
}

pub(crate) fn drop_label_filters_for_label_name(mut lfs: Vec<LabelFilter>, name: &Expr) -> Vec<LabelFilter> {
    let Expr::String(name) = name else {
        return Vec::new();
    };
    let name = to_runes(&name.s);
    lfs.retain(|lf| lf.label != name);
    lfs
}

fn filter_label_filters_on(mut lfs: Vec<LabelFilter>, args: &[String]) -> Vec<LabelFilter> {
    lfs.retain(|lf| args.contains(&lf.label));
    lfs
}

fn filter_label_filters_ignoring(mut lfs: Vec<LabelFilter>, args: &[String]) -> Vec<LabelFilter> {
    lfs.retain(|lf| !args.contains(&lf.label));
    lfs
}

/// Returns the index of the arg, which defines the output series of the function.
pub(crate) fn get_func_arg_for_optimization(func_name: &str, args_len: usize) -> Option<usize> {
    let func_name = to_lower(func_name);
    let last = args_len.checked_sub(1);
    let idx = if is_rollup_func(&func_name) {
        // This must be kept in sync with get_rollup_arg_idx()
        match &*func_name {
            // count_values_over_time is handled by the callers
            "absent_over_time" | "count_values_over_time" => None,
            "quantile_over_time" | "aggr_over_time" | "hoeffding_bound_lower" | "hoeffding_bound_upper" => Some(1),
            "quantiles_over_time" => last,
            _ => Some(0),
        }
    } else if is_transform_func(&func_name) {
        match &*func_name {
            "drop_common_labels" | "absent" | "scalar" | "end" | "now" | "pi" | "ru" | "start" | "step" | "time" => {
                None
            }
            "limit_offset" | "histogram_fraction" => Some(2),
            "buckets_limit"
            | "histogram_quantile"
            | "histogram_share"
            | "range_quantile"
            | "range_trim_outliers"
            | "range_trim_spikes"
            | "range_trim_zscore" => Some(1),
            "histogram_quantiles" => last,
            _ => Some(0),
        }
    } else if is_aggr_func(&func_name) {
        match &*func_name {
            "bottomk" | "bottomk_avg" | "bottomk_max" | "bottomk_median" | "bottomk_last" | "bottomk_min"
            | "limitk" | "outliers_mad" | "outliersk" | "quantile" | "topk" | "topk_avg" | "topk_max"
            | "topk_median" | "topk_last" | "topk_min" => Some(1),
            "quantiles" => last,
            _ => Some(0),
        }
    } else {
        None
    };
    idx.filter(|&idx| idx < args_len)
}

pub(crate) fn can_accept_multiple_args_for_aggr_func(func_name: &str) -> bool {
    matches!(
        &*to_lower(func_name),
        "any"
            | "avg"
            | "count"
            | "distinct"
            | "geomean"
            | "group"
            | "histogram"
            | "mad"
            | "max"
            | "median"
            | "min"
            | "mode"
            | "share"
            | "stddev"
            | "stdvar"
            | "sum"
            | "sum2"
            | "zscore"
    )
}
