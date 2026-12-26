//! The entry point of the parser.
use anyhow::{Result, anyhow};

use crate::ast::Expr;
use crate::parser::{parse_internal, with_stack_for};
use crate::simplify::{remove_parens_expr, simplify_constants};
use crate::utils::check_supported_functions;
use crate::with::{Expander, default_with_arg_exprs};

/// Parses MetricsQL query `s`.
///
/// All the `WITH` expressions are expanded in the returned [`Expr`].
///
/// MetricsQL is backwards-compatible with PromQL.
///
/// ```
/// let e = metricsql::parse(r#"sum(rate(foo{bar="baz"}[5m])) by (x)"#).unwrap();
/// assert_eq!(e.to_string(), r#"sum(rate(foo{bar="baz"}[5m])) by(x)"#);
/// ```
pub fn parse(s: &str) -> Result<Expr> {
    with_stack_for(s, || {
        let e = parse_internal(s)?;
        let mut e = Expander::new()
            .expand(default_with_arg_exprs(), &e)
            .map_err(|err| anyhow!("cannot expand WITH expressions: {err}"))?;
        remove_parens_expr(&mut e);
        simplify_constants(&mut e);
        check_supported_functions(&e)?;
        Ok(e)
    })
}
