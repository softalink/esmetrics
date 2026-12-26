//! MetricsQL parser, ported from github.com/VictoriaMetrics/metricsql.
//!
//! This parser can parse PromQL. Additionally it can parse all the MetricsQL extensions.
//! See <https://docs.victoriametrics.com/victoriametrics/metricsql/> for details about MetricsQL.
//!
//! ```
//! let expr = metricsql::parse(r#"sum(rate(foo{bar="baz"}[5m])) by (job)"#).unwrap();
//! let metricsql::Expr::AggrFunc(sum) = expr else { panic!("not an aggregation") };
//! assert_eq!(sum.modifier.args, ["job"]);
//! ```
mod ast;
mod ast_append;
pub mod binaryop;
mod duration;
mod functions;
mod go_math;
mod go_regex;
mod gostr;
mod ident;
mod lexer;
mod metric_expr;
mod number;
mod operators;
mod optimizer;
mod parse;
mod parser;
mod parser_metric;
mod prettifier;
mod pushdown;
mod regexp_cache;
mod simplify;
mod unicode_classes;
mod unicode_tables;
mod utils;
mod with;
mod with_metric;

#[cfg(test)]
#[path = "tests/mod.rs"]
mod metricsql;

pub use ast::{
    AggrFuncExpr, BinaryOpExpr, DurationExpr, Expr, FuncExpr, ModifierExpr, NumberExpr, ParensExpr, RollupExpr,
    StringExpr, WithExpr,
};
pub use duration::{duration_value, positive_duration_value};
pub use functions::{get_rollup_arg_idx, is_aggr_func, is_rollup_func, is_transform_func};
pub use go_regex::Regexp;
pub use metric_expr::{LabelFilter, MetricExpr};
pub use operators::is_binary_op_cmp;
pub use optimizer::{optimize, trim_filters_by_group_modifier};
pub use parse::parse;
pub use prettifier::prettify;
pub use pushdown::pushdown_binary_op_filters;
pub use regexp_cache::{compile_regexp, compile_regexp_anchored, register_regexp_cache_metrics};
pub use utils::{Node, expand_with_exprs, is_likely_invalid, is_supported_function, visit_all, visit_all_mut};
