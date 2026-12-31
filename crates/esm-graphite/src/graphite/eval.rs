//! Port of `eval.go`.

use anyhow::{Context, Result, anyhow, bail};
use esm_promql::promql::SearchQuery;
use esm_promql::searchutil::{get_max_query_len, join_tag_filterss};
use esm_promql::storage::TagFilter;
use esm_runtime::gofmt;

use super::series::{EvalConfig, MAX_GRAPHITE_PATH_EXPRESSION_LEN, max_graphite_series};
use super::source::{NextSeries, search_series};
use super::transform::get_transform_func;
use crate::graphiteql::{Expr, parse_nested};

/// Truncates the path expression to `max_len` bytes, unless it is zero or less. This prevents
/// memory exhaustion by deeply nested queries.
pub(crate) fn truncate_path_expression(mut path_expr: String, max_len: i64) -> String {
    let Ok(max_len) = usize::try_from(max_len) else { return path_expr };
    if max_len > 0 && path_expr.len() > max_len {
        // Go cuts in the middle of a char; keep the string valid.
        let mut n = max_len;
        while !path_expr.is_char_boundary(n) {
            n -= 1;
        }
        path_expr.truncate(n);
        path_expr.push_str("...");
    }
    path_expr
}

pub(crate) fn safe_path_expression(expr: &Expr) -> String {
    safe_path_expression_from_string(expr.to_string())
}

pub(crate) fn safe_path_expression_from_string(path_expr: String) -> String {
    truncate_path_expression(path_expr, *MAX_GRAPHITE_PATH_EXPRESSION_LEN.get())
}

pub(crate) fn exec_expr(ec: &EvalConfig, query: &str) -> Result<NextSeries> {
    // Validate query length to prevent memory exhaustion
    let max_len = get_max_query_len();
    if query.len() > max_len {
        bail!("too long query; got {} bytes; mustn't exceed `-search.maxQueryLen={max_len}` bytes", query.len());
    }
    let expr = parse_nested(query, ec.depth).with_context(|| format!("cannot parse {}", gofmt::quote(query)))?;
    eval_expr(ec, &expr)
}

pub(crate) fn eval_expr(ec: &EvalConfig, expr: &Expr) -> Result<NextSeries> {
    match expr {
        Expr::Metric(query) => {
            let tfs = vec![TagFilter {
                key: b"__graphite__".to_vec(),
                value: query.as_bytes().to_vec(),
                ..Default::default()
            }];
            let tfss = join_tag_filterss(vec![tfs], ec.etfs.to_vec());
            let sq = SearchQuery::new(ec.storage.tenants(), ec.start_time, ec.end_time, tfss, max_graphite_series());
            search_series(ec, sq, expr.clone(), safe_path_expression(expr))
        }
        Expr::Func(fe) => {
            // Don't lowercase the name, since Graphite function names are case-sensitive.
            let Some(tf) = get_transform_func(&fe.func_name) else {
                bail!("unknown function {}", gofmt::quote(&fe.func_name));
            };
            let mut ec = ec.clone();
            ec.depth += 1;
            tf(&ec, fe).map_err(|e| e.context(format!("cannot evaluate {expr}")))
        }
        _ => Err(anyhow!(
            "unexpected expression type {}; want graphiteql.MetricExpr or graphiteql.FuncExpr; expr: {}",
            expr.type_name(),
            gofmt::quote(&expr.to_string())
        )),
    }
}

#[cfg(test)]
mod tests;
