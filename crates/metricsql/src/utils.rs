//! Tree traversal and checks (`utils.go`).
use anyhow::{Result, anyhow};

use crate::ast::{DurationExpr, Expr, ModifierExpr, StringExpr};
use crate::functions::{get_rollup_arg_idx, is_aggr_func, is_rollup_func, is_transform_func};
use crate::gostr::quote;
use crate::parse::parse;

/// Expands `WITH` expressions inside `q` and returns the resulting PromQL without `WITH` expressions.
pub fn expand_with_exprs(q: &str) -> Result<String> {
    Ok(parse(q)?.to_string())
}

/// A node passed to [`visit_all`].
#[derive(Clone, Copy, Debug)]
pub enum Node<'a> {
    Expr(&'a Expr),
    /// The group or join modifier of a binary operation, or the modifier of an aggregate function.
    Modifier(&'a ModifierExpr),
    /// The window, step or offset of a rollup.
    Duration(&'a DurationExpr),
    /// The `prefix` of a join modifier.
    Prefix(&'a StringExpr),
}

impl Node<'_> {
    /// Appends string representation of the node to `dst`.
    pub fn append_string(&self, dst: &mut String) {
        match self {
            Self::Expr(e) => e.append_string(dst),
            Self::Modifier(e) => e.append_string(dst),
            Self::Duration(e) => e.append_string(dst),
            Self::Prefix(e) => e.append_string(dst),
        }
    }
}

/// Recursively calls `f` for all the nodes of `e`.
///
/// It visits leaf children at first and then visits parent nodes.
pub fn visit_all<'a>(e: &'a Expr, f: &mut impl FnMut(Node<'a>)) {
    match e {
        Expr::BinaryOp(be) => {
            visit_all(&be.left, f);
            visit_all(&be.right, f);
            f(Node::Modifier(&be.group_modifier));
            f(Node::Modifier(&be.join_modifier));
            if let Some(prefix) = &be.join_modifier_prefix {
                f(Node::Prefix(prefix));
            }
        }
        Expr::Func(fe) => fe.args.iter().for_each(|arg| visit_all(arg, f)),
        Expr::AggrFunc(ae) => {
            ae.args.iter().for_each(|arg| visit_all(arg, f));
            f(Node::Modifier(&ae.modifier));
        }
        Expr::Rollup(re) => {
            visit_all(&re.expr, f);
            for d in [&re.window, &re.step, &re.offset].into_iter().flatten() {
                f(Node::Duration(d));
            }
            if let Some(at) = &re.at {
                visit_all(at, f);
            }
        }
        _ => {}
    }
    f(Node::Expr(e));
}

/// Like [`visit_all`], but only visits expressions and allows modifying them.
pub fn visit_all_mut(e: &mut Expr, f: &mut impl FnMut(&mut Expr)) {
    match e {
        Expr::BinaryOp(be) => {
            visit_all_mut(&mut be.left, f);
            visit_all_mut(&mut be.right, f);
        }
        Expr::Func(fe) => fe.args.iter_mut().for_each(|arg| visit_all_mut(arg, f)),
        Expr::AggrFunc(ae) => ae.args.iter_mut().for_each(|arg| visit_all_mut(arg, f)),
        Expr::Rollup(re) => {
            visit_all_mut(&mut re.expr, f);
            if let Some(at) = &mut re.at {
                visit_all_mut(at, f);
            }
        }
        _ => {}
    }
    f(e);
}

/// Returns true if `e` contains tricky implicit conversion, which is invalid most of the time.
///
/// Examples of invalid expressions:
///
/// ```text
/// rate(sum(foo))
/// rate(abs(foo))
/// rate(foo + bar)
/// rate(foo > 10)
/// ```
///
/// These expressions are implicitly converted into another expressions, which returns unexpected results
/// most of the time:
///
/// ```text
/// rate(sum(default_rollup(foo[1i:1i])))
/// rate(abs(default_rollup(foo[1i:1i])))
/// rate(default_rollup(foo[1i:1i]) + default_rollup(bar[1i:1i]))
/// rate(default_rollup(foo[1i:1i]) > 10)
/// ```
///
/// A lookbehind window on something other than a series selector is invalid for the same reason,
/// since it is implicitly converted into a subquery with an `1i` step, e.g. `sum(foo)[5m]` or
/// `(foo + bar)[5m]`. Write such a subquery explicitly, as `sum(foo)[5m:]` or `sum(foo)[5m:1m]`.
///
/// See <https://docs.victoriametrics.com/victoriametrics/metricsql/#implicit-query-conversions>
///
/// Note that `rate(foo)` is valid expression, since it returns the expected results most of the time.
pub fn is_likely_invalid(e: &Expr) -> bool {
    let mut has_implicit_conversion = false;
    visit_all(e, &mut |node| {
        if has_implicit_conversion {
            return;
        }
        match node {
            Node::Expr(Expr::Rollup(re)) => {
                // Prometheus allows the lookbehind window only for series selectors, such as `foo[5m]`.
                // It requires the explicit `q[d:]` or `q[d:step]` form for everything else,
                // while MetricsQL accepts `q[d]` there and turns it into a subquery.
                // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/6752
                has_implicit_conversion =
                    re.window.is_some() && !re.for_subquery() && !matches!(*re.expr, Expr::Metric(_));
            }
            Node::Expr(Expr::Func(fe)) => {
                // In Prometheus, timestamp is defined as a transform function on instant vectors,
                // but its behavior is closer to a rollup since it returns raw sample timestamps.
                // VictoriaMetrics explicitly defines timestamp as a rollup function.
                // To remain consistent with Prometheus, it isn't treated as an implicit conversion
                // even when applied to non-metric expressions, like timestamp(sum(foo)).
                // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/9527#issuecomment-3191439447
                if fe.name == "timestamp" {
                    return;
                }
                let Some(arg) = get_rollup_arg_idx(fe).and_then(|idx| fe.args.get(idx)) else {
                    return;
                };
                has_implicit_conversion = match arg {
                    Expr::Rollup(re) => !matches!(*re.expr, Expr::Metric(_)) && re.window.is_none(),
                    Expr::Metric(_) => false,
                    _ => true,
                };
            }
            _ => {}
        }
    });
    has_implicit_conversion
}

/// Returns true if `func_name` contains supported MetricsQL function
pub fn is_supported_function(func_name: &str) -> bool {
    is_rollup_func(func_name) || is_transform_func(func_name) || is_aggr_func(func_name)
}

pub(crate) fn check_supported_functions(e: &Expr) -> Result<()> {
    let mut result = Ok(());
    visit_all(e, &mut |node| {
        if let Node::Expr(Expr::Func(fe)) = node
            && result.is_ok()
            && !is_supported_function(&fe.name)
        {
            result = Err(anyhow!("unsupported function {}", quote(&fe.name)));
        }
    });
    result
}
