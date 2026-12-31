//! Cached query parsing (`parsePromQLWithCache` of `exec.go`) and the helpers of `parser.go`.
use std::sync::Arc;

use anyhow::{Result, anyhow};
use esm_runtime::flag;
use metricsql::{DurationExpr, Expr, is_binary_op_cmp, optimize, visit_all_mut};

use crate::promql::parse_cache::{self, ParseCacheValue};

flag!(pub TREAT_DOTS_AS_IS_IN_REGEXPS: bool, "search.treatDotsAsIsInRegexps", false,
    r#"Whether to treat dots as is in regexp label filters used in queries. For example, foo{bar=~"a.b.c"} will be automatically converted to foo{bar=~"a\\.b\\.c"}, i.e. all the dots in regexp filters will be automatically escaped in order to match only dot char instead of matching any char. Dots in ".+", ".*" and ".{n}" regexps aren't escaped. This option is DEPRECATED in favor of {__graphite__="a.*.c"} syntax for selecting metrics matching the given Graphite metrics filter"#);

/// Parses, optimizes and caches `q`.
pub fn parse_promql_with_cache(q: &str) -> Result<Arc<Expr>> {
    let cache = parse_cache::global();
    let pcv = cache.get(q).unwrap_or_else(|| {
        let e = metricsql::parse(q)
            .map(|e| {
                let mut e = optimize(&e);
                adjust_cmp_ops(&mut e);
                if *TREAT_DOTS_AS_IS_IN_REGEXPS.get() {
                    escape_dots_in_regexp_label_filters(&mut e);
                }
                Arc::new(e)
            })
            .map_err(|err| format!("{err:#}"));
        let pcv = Arc::new(ParseCacheValue { e });
        cache.put(q, pcv.clone());
        pcv
    });
    pcv.e.clone().map_err(|err| anyhow!(err))
}

/// Converts `num cmpOp query` into `query reverseCmpOp num` like Prometheus does, so that
/// e.g. `0.5 < foo` returns the values of `foo` bigger than 0.5.
fn adjust_cmp_ops(e: &mut Expr) {
    visit_all_mut(e, &mut |expr| {
        let Expr::BinaryOp(be) = expr else { return };
        if !is_binary_op_cmp(&be.op) || matches!(*be.right, Expr::Number(_)) || !is_scalar_expr(&be.left) {
            return;
        }
        std::mem::swap(&mut be.left, &mut be.right);
        be.op = reverse_cmp_op(&be.op).to_owned();
    });
}

fn is_scalar_expr(e: &Expr) -> bool {
    match e {
        Expr::Number(_) => true,
        // time() returns a scalar in PromQL.
        Expr::Func(fe) => fe.name.eq_ignore_ascii_case("time"),
        _ => false,
    }
}

fn reverse_cmp_op(op: &str) -> &str {
    match op {
        ">" => "<",
        "<" => ">",
        ">=" => "<=",
        "<=" => ">=",
        // `==` and `!=` don't change.
        _ => op,
    }
}

fn escape_dots_in_regexp_label_filters(e: &mut Expr) {
    visit_all_mut(e, &mut |expr| {
        let Expr::Metric(me) = expr else { return };
        for f in me.label_filterss.iter_mut().flatten() {
            if f.is_regexp {
                f.value = escape_dots(&f.value);
            }
        }
    });
}

/// Escapes the unescaped dots which aren't followed by a repetition.
fn escape_dots(s: &[u8]) -> Vec<u8> {
    let mut result = Vec::with_capacity(s.len());
    for (i, &c) in s.iter().enumerate() {
        if c == b'.' && (i == 0 || s[i - 1] != b'\\') && !matches!(s.get(i + 1), Some(b'*' | b'+' | b'{')) {
            result.push(b'\\');
        }
        result.push(c);
    }
    result
}

/// The wrapped query of a rollup with the corresponding window, step and offset.
pub struct RollupParts {
    pub child_query: String,
    pub window: DurationExpr,
    pub step: Option<DurationExpr>,
    pub offset: Option<DurationExpr>,
}

/// Returns the parts of `s` if it is a rollup with a non-empty window.
pub fn is_rollup(s: &str) -> Option<RollupParts> {
    let expr = parse_promql_with_cache(s).ok()?;
    let Expr::Rollup(re) = expr.as_ref() else { return None };
    let window = re.window.clone()?;
    Some(RollupParts { child_query: re.expr.to_string(), window, step: re.step.clone(), offset: re.offset.clone() })
}

/// Returns the parts of `s` if it is a metric selector wrapped into a rollup without step.
pub fn is_metric_selector_with_rollup(s: &str) -> Option<RollupParts> {
    let expr = parse_promql_with_cache(s).ok()?;
    let Expr::Rollup(re) = expr.as_ref() else { return None };
    let window = re.window.clone()?;
    if re.step.is_some() {
        return None;
    }
    let Expr::Metric(me) = re.expr.as_ref() else { return None };
    if me.label_filterss.is_empty() {
        return None;
    }
    Some(RollupParts { child_query: re.expr.to_string(), window, step: None, offset: re.offset.clone() })
}

#[cfg(test)]
#[path = "parser_tests.rs"]
mod tests;
