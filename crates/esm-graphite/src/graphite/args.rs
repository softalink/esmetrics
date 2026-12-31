//! The function arg helpers of `transform.go`.

use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use esm_runtime::gofmt;
use metricsql::compile_regexp;

use super::eval::eval_expr;
use super::series::{EvalConfig, go_int};
use super::source::NextSeries;
use crate::graphiteql::{ArgExpr, Expr};

pub(crate) fn get_arg<'a>(args: &'a [ArgExpr], name: &str, index: usize) -> Result<&'a ArgExpr> {
    if let Some(arg) = args.iter().find(|a| a.name == name) {
        return Ok(arg);
    }
    let Some(arg) = args.get(index) else {
        bail!("missing arg {} at position {index}", gofmt::quote(name));
    };
    if !arg.name.is_empty() {
        bail!("unexpected named arg at position {index}: {}", gofmt::quote(&arg.name));
    }
    Ok(arg)
}

pub(crate) fn get_optional_arg<'a>(args: &'a [ArgExpr], name: &str, index: usize) -> Option<&'a ArgExpr> {
    args.iter().find(|a| a.name == name).or_else(|| args.get(index).filter(|a| a.name.is_empty()))
}

pub(crate) fn eval_series_list(ec: &EvalConfig, args: &[ArgExpr], name: &str, index: usize) -> Result<NextSeries> {
    let arg = get_arg(args, name, index)?;
    eval_expr(ec, &arg.expr).with_context(|| format!("cannot evaluate arg {} at position {index}", gofmt::quote(name)))
}

fn type_error(name: &str, index: usize, want: &str, expr: &Expr) -> anyhow::Error {
    anyhow!("arg {} at position {index} must be a {want}; got {}", gofmt::quote(name), expr.type_name())
}

fn number(expr: &Expr, name: &str, index: usize) -> Result<f64> {
    match expr {
        Expr::Number(n) => Ok(*n),
        _ => Err(type_error(name, index, "number", expr)),
    }
}

fn string(expr: &Expr, name: &str, index: usize) -> Result<Arc<str>> {
    match expr {
        Expr::String(s) => Ok(Arc::clone(s)),
        _ => Err(type_error(name, index, "string", expr)),
    }
}

/// The arg, unless it is missing or `None`.
fn optional<'a>(args: &'a [ArgExpr], name: &str, index: usize) -> Option<&'a Expr> {
    get_optional_arg(args, name, index).map(|a| &a.expr).filter(|e| **e != Expr::None)
}

pub(crate) fn get_number(args: &[ArgExpr], name: &str, index: usize) -> Result<f64> {
    number(&get_arg(args, name, index)?.expr, name, index)
}

pub(crate) fn get_optional_number(args: &[ArgExpr], name: &str, index: usize, default: f64) -> Result<f64> {
    optional(args, name, index).map_or(Ok(default), |e| number(e, name, index))
}

pub(crate) fn get_ints(args: &[ArgExpr], name: &str) -> Result<Vec<i64>> {
    (0..args.len()).map(|i| get_number(args, name, i).map(go_int)).collect()
}

pub(crate) fn get_string(args: &[ArgExpr], name: &str, index: usize) -> Result<Arc<str>> {
    string(&get_arg(args, name, index)?.expr, name, index)
}

pub(crate) fn get_optional_string(args: &[ArgExpr], name: &str, index: usize, default: &str) -> Result<Arc<str>> {
    optional(args, name, index).map_or_else(|| Ok(default.into()), |e| string(e, name, index))
}

pub(crate) fn get_optional_bool(args: &[ArgExpr], name: &str, index: usize, default: bool) -> Result<bool> {
    match optional(args, name, index) {
        None => Ok(default),
        Some(Expr::Bool(b)) => Ok(*b),
        Some(e) => Err(type_error(name, index, "bool", e)),
    }
}

pub(crate) fn get_regexp(args: &[ArgExpr], name: &str, index: usize) -> Result<Arc<metricsql::Regexp>> {
    let search = get_string(args, name, index)?;
    compile_regexp(&search).with_context(|| format!("cannot compile search regexp {}", gofmt::quote(&search)))
}

pub(crate) fn get_regexp_replacement(args: &[ArgExpr], name: &str, index: usize) -> Result<String> {
    Ok(graphite_to_golang_regexp_replace(&get_string(args, name, index)?))
}

/// Replaces `\N` with `$N`.
pub(crate) fn graphite_to_golang_regexp_replace(replace: &str) -> String {
    let mut dst = String::with_capacity(replace.len());
    let mut chars = replace.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.peek().is_some_and(char::is_ascii_digit) {
            dst.push('$');
        } else {
            dst.push(c);
        }
    }
    dst
}

/// Go's `Regexp.ReplaceAllString`, whose replacement syntax differs from the one of `regex`.
pub(crate) fn replace_all(re: &regex::Regex, s: &str, replace: &str) -> String {
    re.replace_all(s, |caps: &regex::Captures<'_>| expand(replace, re, caps)).into_owned()
}

/// Go's `Regexp.Expand`.
fn expand(mut template: &str, re: &regex::Regex, caps: &regex::Captures<'_>) -> String {
    let is_name = |c: char| c.is_alphanumeric() || c == '_';
    let mut dst = String::new();
    while let Some(i) = template.find('$') {
        dst.push_str(&template[..i]);
        template = &template[i + 1..];
        if let Some(tail) = template.strip_prefix('$') {
            dst.push('$');
            template = tail;
            continue;
        }
        let braced = template.strip_prefix('{');
        let body = braced.unwrap_or(template);
        let (name, tail) = body.split_at(body.find(|c| !is_name(c)).unwrap_or(body.len()));
        let tail = if braced.is_some() { tail.strip_prefix('}') } else { Some(tail) };
        let Some(tail) = tail.filter(|_| !name.is_empty()) else {
            // A malformed reference is literal text.
            dst.push('$');
            continue;
        };
        template = tail;
        let group = match name.parse::<usize>() {
            Ok(n) if name.bytes().all(|c| c.is_ascii_digit()) => caps.get(n),
            _ => re.capture_names().position(|g| g == Some(name)).and_then(|n| caps.get(n)),
        };
        dst.push_str(group.map_or("", |m| m.as_str()));
    }
    dst.push_str(template);
    dst
}

pub(crate) fn get_nodes(args: &[ArgExpr]) -> Result<Vec<Expr>> {
    args.iter()
        .map(|a| match &a.expr {
            Expr::Number(_) | Expr::String(_) => Ok(a.expr.clone()),
            e => Err(anyhow!("unexpected arg type for `nodes`; got {}; expecting number or string", e.type_name())),
        })
        .collect()
}
