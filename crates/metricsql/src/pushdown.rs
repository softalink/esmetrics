//! Pushing filters down the tree (`optimizer.go`).
use crate::ast::Expr;
use crate::gostr::to_lower;
use crate::metric_expr::LabelFilter;
use crate::optimizer::{
    can_accept_multiple_args_for_aggr_func, clone_by_reparsing, drop_label_filters_for_label_name,
    drop_label_filters_for_label_names, get_func_arg_for_optimization, keep_label_filters_for_label_names,
    trim_filters_by_aggr_modifier, trim_filters_by_group_modifier, union_label_filters,
};

/// Pushes down the given `common_filters` to `e` if possible.
///
/// `e` must be a part of binary operation - either left or right.
///
/// For example, if `e` contains `foo + sum(bar)` and `common_filters={x="y"}`,
/// then the returned expression will contain `foo{x="y"} + sum(bar)`.
/// The `{x="y"}` cannot be pusehd down to `sum(bar)`, since this may change binary operation results.
pub fn pushdown_binary_op_filters(e: &Expr, common_filters: &[LabelFilter]) -> Expr {
    if common_filters.is_empty() {
        // Fast path - nothing to push down.
        return e.clone();
    }
    let mut e = clone_by_reparsing(e);
    pushdown_binary_op_filters_in_place(common_filters, &mut e);
    e
}

pub(crate) fn pushdown_binary_op_filters_in_place(lfs: &[LabelFilter], e: &mut Expr) {
    if lfs.is_empty() {
        return;
    }
    match e {
        Expr::Metric(t) => {
            for local in &mut t.label_filterss {
                *local = union_label_filters(local, lfs);
                sort_label_filters(local);
            }
        }
        Expr::Rollup(t) => pushdown_binary_op_filters_in_place(lfs, &mut t.expr),
        Expr::Func(t) => pushdown_into_func(lfs, &t.name, &mut t.args),
        Expr::AggrFunc(t) => {
            let mut lfs = trim_filters_by_aggr_modifier(lfs.to_vec(), t);
            if to_lower(&t.name) == "count_values" {
                if let [name, arg] = t.args.as_mut_slice() {
                    lfs = drop_label_filters_for_label_name(lfs, name);
                    pushdown_binary_op_filters_in_place(&lfs, arg);
                }
            } else if can_accept_multiple_args_for_aggr_func(&t.name) {
                pushdown_all(&lfs, &mut t.args);
            } else if let Some(idx) = get_func_arg_for_optimization(&t.name, t.args.len()) {
                pushdown_binary_op_filters_in_place(&lfs, &mut t.args[idx]);
            }
        }
        Expr::BinaryOp(t) => {
            let lfs = trim_filters_by_group_modifier(lfs.to_vec(), t);
            pushdown_binary_op_filters_in_place(&lfs, &mut t.left);
            pushdown_binary_op_filters_in_place(&lfs, &mut t.right);
        }
        _ => {}
    }
}

fn pushdown_all(lfs: &[LabelFilter], args: &mut [Expr]) {
    for arg in args {
        pushdown_binary_op_filters_in_place(lfs, arg);
    }
}

fn pushdown_into_func(lfs: &[LabelFilter], name: &str, args: &mut [Expr]) {
    let lower = to_lower(name);
    if matches!(&*lower, "range_normalize" | "union" | "") {
        pushdown_all(lfs, args);
        return;
    }
    let lfs = lfs.to_vec();
    if lower == "count_values_over_time" {
        if let [label, arg] = args {
            pushdown_binary_op_filters_in_place(&drop_label_filters_for_label_name(lfs, label), arg);
        }
        return;
    }
    let args_len = args.len();
    let Some((first, rest)) = args.split_first_mut() else {
        return;
    };
    let lfs = match &*lower {
        "label_set" => drop_label_filters_for_label_names(lfs, rest.iter().step_by(2)),
        "label_replace" | "label_join" | "label_map" | "label_match" | "label_mismatch" | "label_transform" => {
            let Some(label) = rest.first() else {
                return;
            };
            drop_label_filters_for_label_name(lfs, label)
        }
        "label_copy" | "label_move" if rest.len() % 2 != 0 => return,
        "label_copy" | "label_move" => drop_label_filters_for_label_names(lfs, rest.iter().skip(1).step_by(2)),
        "label_del" | "label_uppercase" | "label_lowercase" | "labels_equal" => {
            drop_label_filters_for_label_names(lfs, rest.iter())
        }
        "label_keep" => keep_label_filters_for_label_names(lfs, rest),
        _ => {
            match get_func_arg_for_optimization(name, args_len) {
                Some(0) => pushdown_binary_op_filters_in_place(&lfs, first),
                Some(idx) => pushdown_binary_op_filters_in_place(&lfs, &mut rest[idx - 1]),
                None => {}
            }
            return;
        }
    };
    pushdown_binary_op_filters_in_place(&lfs, first);
}

/// Sorts the filters by label and value, keeping `__name__` (if any) first.
fn sort_label_filters(mut lfs: &mut [LabelFilter]) {
    if lfs.first().is_some_and(LabelFilter::is_metric_name_filter) {
        lfs = &mut lfs[1..];
    }
    lfs.sort_by(|a, b| a.label.cmp(&b.label).then_with(|| a.value.cmp(&b.value)));
}
