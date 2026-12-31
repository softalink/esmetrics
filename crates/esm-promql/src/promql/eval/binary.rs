//! Evaluation of binary operations with common filter pushdown.

use std::collections::{HashMap, HashSet};
use std::thread;

use anyhow::{Context, Result, anyhow};
use esm_runtime::querytracer::Tracer;
use esm_runtime::{flag, gofmt};
use metricsql::{
    BinaryOpExpr, Expr, LabelFilter, Node, pushdown_binary_op_filters, trim_filters_by_group_modifier, visit_all,
};

use super::{cannot_evaluate, eval_expr, is_constant, rollup, spawn_eval};
use crate::product::OPTIMIZE_ONLY_CACHEABLE_TIME_RANGES;
use crate::promql::aggr_incremental::get_incremental_aggr_func_callbacks;
use crate::promql::binary_op::{BinaryOpFuncArg, get_binary_op_func};
use crate::promql::eval_config::EvalConfig;
use crate::promql::timeseries::Timeseries;

flag!(pub MAX_BINARY_OP_PUSHDOWN_LABEL_VALUES: i64, "search.maxBinaryOpPushdownLabelValues", 100,
    "The maximum number of values for a label in the first expression that can be extracted as a common label filter and pushed down to the second expression in a binary operation. A larger value makes the pushed-down filter more complex but fewer time series will be returned. This flag is useful when selective label (e.g., 'instance') contains numerous values, and storage resources are abundant.");

type Operands = (Vec<Timeseries>, Vec<Timeseries>);

pub(super) fn eval_binary_op(qt: &Tracer, ec: &EvalConfig, e: &Expr, be: &BinaryOpExpr) -> Result<Vec<Timeseries>> {
    let Some(bf) = get_binary_op_func(&be.op) else {
        return Err(anyhow!("unknown binary op {}", gofmt::quote(&be.op)));
    };
    let (left, right) =
        exec_binary_op_args(qt, ec, be).with_context(|| format!("cannot execute {}", gofmt::quote(&e.to_string())))?;
    let mut bfa = BinaryOpFuncArg { be, left, right };
    bf(&mut bfa).with_context(|| cannot_evaluate(e))
}

/// Returns the sides of `be` in the order of evaluation, which is chosen so that common label
/// filters of the first one can be pushed down to the second one, and whether the first one
/// is the left side.
fn binary_op_eval_order(be: &BinaryOpExpr) -> (&Expr, &Expr, bool) {
    // For `and` and `if` the right side usually has fewer series and yields more specific
    // filters. For `fill_left` the unmatched series can only come from the right side.
    let right_first =
        matches!(be.op.to_lowercase().as_str(), "and" | "if") || (be.fill_left.is_some() && be.fill_right.is_none());
    if right_first { (&be.right, &be.left, false) } else { (&be.left, &be.right, true) }
}

/// Common filters cannot be pushed down for `or` and `default`, for an aggregate side without
/// grouping and with the `fill` modifier.
fn can_pushdown_common_filters(be: &BinaryOpExpr) -> bool {
    !matches!(be.op.to_lowercase().as_str(), "or" | "default")
        && !is_aggr_func_without_grouping(&be.left)
        && !is_aggr_func_without_grouping(&be.right)
        && !(be.fill_left.is_some() && be.fill_right.is_some())
}

fn is_aggr_func_without_grouping(e: &Expr) -> bool {
    matches!(e, Expr::AggrFunc(afe) if afe.modifier.args.is_empty())
}

fn exec_binary_op_args(qt: &Tracer, ec: &EvalConfig, be: &BinaryOpExpr) -> Result<Operands> {
    let (first, second, first_is_left) = binary_op_eval_order(be);
    let sort_result = |a, b| if first_is_left { (a, b) } else { (b, a) };
    if can_pushdown_common_filters(be) {
        // Evaluate the first side, then push its common label filters down to the second one,
        // so it doesn't select series which would be dropped by the vector matching anyway.
        let tss_first = eval_expr(qt, ec, first)?;
        if tss_first.is_empty() && !be.op.eq_ignore_ascii_case("or") {
            // The result is empty whatever the second side returns.
            return Ok((Vec::new(), Vec::new()));
        }
        let lfs = trim_filters_by_group_modifier(get_common_label_filters(&tss_first), be);
        let tss_second = if lfs.is_empty() {
            eval_expr(qt, ec, second)?
        } else {
            eval_expr(qt, ec, &pushdown_binary_op_filters(second, &lfs))?
        };
        return Ok(sort_result(tss_first, tss_second));
    }

    let quoted_op = gofmt::quote(&be.op);
    let eval_side = |e: &Expr, qt_side: &Tracer| {
        let rv = eval_expr(qt_side, ec, e);
        qt_side.done();
        rv
    };
    // Evaluate sequentially if there are cacheable repeated subexpressions in the sides.
    if should_optimize_repeated_binary_op_subexprs(ec, first, second) {
        let qt = qt.new_child(format_args!(
            "execute left and right sides of {quoted_op} sequentially because repeated cacheable subexpression was found"
        ));
        let rv = eval_side(first, &qt.new_child(format_args!("expr1"))).and_then(|tss_first| {
            let tss_second = eval_side(second, &qt.new_child(format_args!("expr2")))?;
            // As in Go, the sides aren't swapped here.
            Ok((tss_first, tss_second))
        });
        qt.done();
        return rv;
    }

    // Evaluate the sides in parallel, since pushing filters down is impossible.
    let qt = qt.new_child(format_args!("execute left and right sides of {quoted_op} in parallel"));
    let qt_first = qt.new_child(format_args!("expr1"));
    let qt_second = qt.new_child(format_args!("expr2"));
    let (tss_first, tss_second) = if is_constant(first) || is_constant(second) {
        (eval_side(first, &qt_first), eval_side(second, &qt_second))
    } else {
        thread::scope(|scope| {
            let handle = spawn_eval(scope, || eval_side(first, &qt_first));
            let tss_second = eval_side(second, &qt_second);
            (handle.join(), tss_second)
        })
    };
    qt.done();
    Ok(sort_result(tss_first?, tss_second?))
}

pub(super) fn should_optimize_repeated_binary_op_subexprs(ec: &EvalConfig, first: &Expr, second: &Expr) -> bool {
    let may_cache = if OPTIMIZE_ONLY_CACHEABLE_TIME_RANGES { ec.may_cache() } else { ec.may_cache };
    if !ec.optimize_repeated_binary_op_subexprs || ec.start == ec.end || !may_cache {
        return false;
    }
    let mut candidates_first = HashSet::new();
    visit_optimized_aggrs(first, |e| {
        if !has_unseeded_volatile_func(e) {
            candidates_first.insert(e.to_string());
        }
    });
    if candidates_first.is_empty() {
        return false;
    }
    let mut repeated = false;
    visit_optimized_aggrs(second, |e| {
        repeated = repeated || candidates_first.contains(&e.to_string());
    });
    repeated
}

/// Calls `f` for the aggregates which are evaluated incrementally, so their results are cached.
fn visit_optimized_aggrs<'a>(e: &'a Expr, mut f: impl FnMut(&'a Expr)) {
    visit_all(e, &mut |node| {
        let Node::Expr(expr) = node else { return };
        let Expr::AggrFunc(ae) = expr else { return };
        if get_incremental_aggr_func_callbacks(&ae.name).is_some()
            && rollup::try_get_arg_rollup_func_with_metric_expr(ae).is_some()
        {
            f(expr);
        }
    });
}

fn has_unseeded_volatile_func(e: &Expr) -> bool {
    let mut found = false;
    visit_all(e, &mut |node| {
        let Node::Expr(Expr::Func(fe)) = node else { return };
        found = found
            || match fe.name.to_lowercase().as_str() {
                "now" => true,
                "rand" | "rand_normal" | "rand_exponential" => fe.args.is_empty(),
                _ => false,
            };
    });
    found
}

struct ValuesCounter<'a> {
    values: HashSet<&'a [u8]>,
    count: usize,
}

/// Returns the filters matching the label values present in all of `tss`.
pub(super) fn get_common_label_filters(tss: &[Timeseries]) -> Vec<LabelFilter> {
    let Some(first) = tss.first() else { return Vec::new() };
    let max_values = usize::try_from(*MAX_BINARY_OP_PUSHDOWN_LABEL_VALUES.get()).unwrap_or(0);
    let mut m: HashMap<&[u8], ValuesCounter> = HashMap::with_capacity(first.metric_name.tags.len());
    for ts in tss {
        for tag in &ts.metric_name.tags {
            let Some(vc) = m.get_mut(tag.key.as_slice()) else {
                m.insert(&tag.key, ValuesCounter { values: HashSet::from([tag.value.as_slice()]), count: 1 });
                continue;
            };
            // Filters with too many values may slow down the search, so they aren't made.
            if vc.values.len() > max_values {
                continue;
            }
            vc.count += 1;
            vc.values.insert(&tag.value);
        }
    }
    let mut lfs: Vec<LabelFilter> = m
        .into_iter()
        // Skip the tags which don't belong to all the series.
        .filter(|(_, vc)| vc.count == tss.len())
        .map(|(key, vc)| {
            let mut values: Vec<&[u8]> = vc.values.into_iter().collect();
            values.sort_unstable();
            let is_regexp = values.len() > 1;
            let value = if is_regexp { join_regexp_values(&values) } else { values[0].to_vec() };
            LabelFilter { label: key.to_vec(), value, is_negative: false, is_regexp }
        })
        .collect();
    lfs.sort_by(|a, b| a.label.cmp(&b.label));
    lfs
}

/// Joins the values with `|`, escaping them like Go's `regexp.QuoteMeta`.
fn join_regexp_values(values: &[&[u8]]) -> Vec<u8> {
    let mut b = Vec::new();
    for (i, value) in values.iter().enumerate() {
        if i > 0 {
            b.push(b'|');
        }
        for &c in *value {
            if br"\.+*?()|[]{}^$".contains(&c) {
                b.push(b'\\');
            }
            b.push(c);
        }
    }
    b
}
