//! Port of `app/vmselect/graphiteql`: the Graphite render API target expressions.

mod lexer;
mod parser;
#[cfg(test)]
mod tests;

pub use parser::{ArgExpr, Expr, FuncExpr, parse, quote_string};
