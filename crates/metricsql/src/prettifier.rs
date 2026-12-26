//! Multi-line representation of queries (`prettifier.go`).
use anyhow::Result;

use crate::ast::{Expr, WithArgExpr};
use crate::gostr::to_runes;
use crate::ident::{
    append_escaped_ident, append_quoted_ident, has_escaped_chars, if_escaped_chars_append_quoted_ident,
};
use crate::metric_expr::{
    LabelFilterExpr, MetricExpr, append_label_filter_exprs, is_only_raw_metric_name, raw_metric_name,
};
use crate::parser::{parse_internal, with_stack_for};
use crate::simplify::remove_parens_expr;

/// The maximum length of a single line returned by [`prettify`].
///
/// Actual lines may exceed the maximum length in some cases.
const MAX_PRETTIFIED_LINE_LEN: usize = 80;

/// Returns prettified representation of MetricsQL query `q`.
pub fn prettify(q: &str) -> Result<String> {
    with_stack_for(|| {
        let mut e = parse_internal(q)?;
        remove_parens_expr(&mut e);
        let mut dst = String::new();
        append_prettified_expr(&mut dst, &e, 0, false);
        Ok(dst)
    })
}

/// Appends `write`'s output on a single line and reports whether it is short enough.
/// The output is removed if it isn't.
fn try_single_line(dst: &mut String, indent: usize, write: impl FnOnce(&mut String)) -> bool {
    let start = dst.len();
    append_indent(dst, indent);
    write(dst);
    let fits = dst.len() - start <= MAX_PRETTIFIED_LINE_LEN;
    if !fits {
        dst.truncate(start);
    }
    fits
}

fn append_prettified_expr(dst: &mut String, e: &Expr, mut indent: usize, need_parens: bool) {
    let fits = try_single_line(dst, indent, |dst| {
        if need_parens {
            dst.push('(');
        }
        e.append_string(dst);
        if need_parens {
            dst.push(')');
        }
    });
    if fits {
        return;
    }

    // The string representation is too long. Split it into multiple lines.
    if need_parens {
        append_indent(dst, indent);
        dst.push_str("(\n");
        indent += 1;
    }
    match e {
        Expr::With(t) => {
            // Put every WITH expression on a separate line
            append_indent(dst, indent);
            dst.push_str("WITH (\n");
            for wa in &t.was {
                append_prettified_with_arg(dst, wa, indent + 1);
                dst.push_str(",\n");
            }
            append_indent(dst, indent);
            dst.push_str(")\n");
            append_prettified_expr(dst, &t.expr, indent, false);
        }
        // Split `a op b` into:
        //
        //   a
        //     op
        //   b
        Expr::BinaryOp(t) => {
            if t.keep_metric_names {
                append_indent(dst, indent);
                dst.push_str("(\n");
                indent += 1;
            }
            append_prettified_expr(dst, &t.left, indent, t.need_left_parens());
            dst.push('\n');
            append_indent(dst, indent + 1);
            t.append_modifiers(dst);
            dst.push('\n');
            append_prettified_expr(dst, &t.right, indent, t.need_right_parens());
            if t.keep_metric_names {
                indent -= 1;
                dst.push('\n');
                append_indent(dst, indent);
                dst.push_str(") keep_metric_names");
            }
        }
        // Split `q[d:s] offset off @ x` into:
        //
        //   (
        //     q
        //   )[d:s] offset off @ x
        Expr::Rollup(t) => {
            append_prettified_expr(dst, &t.expr, indent, t.need_parens());
            t.append_modifiers(dst);
        }
        // Split `func(arg1, ..., argN) modifiers` into:
        //
        //   func(
        //     arg1,
        //     ...
        //     argN
        //   ) modifiers
        Expr::AggrFunc(t) => {
            append_indent(dst, indent);
            append_escaped_ident(dst, &t.name);
            append_prettified_func_args(dst, indent, &t.args);
            t.append_modifiers(dst);
        }
        Expr::Func(t) => {
            append_indent(dst, indent);
            append_escaped_ident(dst, &t.name);
            append_prettified_func_args(dst, indent, &t.args);
            t.append_modifiers(dst);
        }
        Expr::Metric(t) => append_prettified_metric(dst, t, indent),
        // marshal other expressions as is
        other => other.append_string(dst),
    }
    if need_parens {
        indent -= 1;
        dst.push('\n');
        append_indent(dst, indent);
        dst.push(')');
    }
}

fn append_prettified_with_arg(dst: &mut String, wa: &WithArgExpr, indent: usize) {
    if try_single_line(dst, indent, |dst| wa.append_string(dst)) {
        return;
    }
    // Wrap long withArgExpr into `(...)`
    append_indent(dst, indent);
    append_escaped_ident(dst, &wa.name);
    if !wa.args.is_empty() {
        dst.push('(');
        for (i, arg) in wa.args.iter().enumerate() {
            if i > 0 {
                dst.push_str(", ");
            }
            append_escaped_ident(dst, arg);
        }
        dst.push(')');
    }
    dst.push_str(" = (\n");
    append_prettified_expr(dst, &wa.expr, indent + 1, false);
    dst.push('\n');
    append_indent(dst, indent);
    dst.push(')');
}

/// Splits `metric{filters1 or ... or filtersN}` into:
///
/// ```text
/// metric{
///   filters1
///     or
///   ...
///     or
///   filtersN
/// }
/// ```
fn append_prettified_metric(dst: &mut String, me: &MetricExpr, indent: usize) {
    let lfss = &me.raw_filterss;
    let name = raw_metric_name(lfss);
    let metric_name = to_runes(&name);
    let has_escaped = has_escaped_chars(&metric_name);
    let offset = usize::from(!metric_name.is_empty());
    append_indent(dst, indent);
    if !has_escaped {
        append_escaped_ident(dst, &metric_name);
    }
    if is_only_raw_metric_name(lfss) {
        if has_escaped {
            dst.push('{');
            append_quoted_ident(dst, &metric_name);
            dst.push('}');
        }
        return;
    }
    dst.push_str("{\n");
    if has_escaped {
        if_escaped_chars_append_quoted_ident(dst, &metric_name);
        dst.push_str(", \n");
    }
    for (i, lfs) in lfss.iter().enumerate() {
        let lfs = lfs.get(offset..).unwrap_or_default();
        if lfs.is_empty() {
            continue;
        }
        append_prettified_label_filters(dst, indent + 1, lfs);
        dst.push('\n');
        if lfss.get(i + 1).is_some_and(|next| next.len() > offset) {
            append_indent(dst, indent + 2);
            dst.push_str("or\n");
        }
    }
    append_indent(dst, indent);
    dst.push('}');
}

fn append_prettified_func_args(dst: &mut String, indent: usize, args: &[Expr]) {
    dst.push_str("(\n");
    for (i, arg) in args.iter().enumerate() {
        append_prettified_expr(dst, arg, indent + 1, false);
        if i + 1 < args.len() {
            dst.push(',');
        }
        dst.push('\n');
    }
    append_indent(dst, indent);
    dst.push(')');
}

fn append_prettified_label_filters(dst: &mut String, indent: usize, lfs: &[LabelFilterExpr]) {
    if try_single_line(dst, indent, |dst| append_label_filter_exprs(dst, lfs)) {
        return;
    }
    // Too long line - split it into multiple lines
    for (i, lf) in lfs.iter().enumerate() {
        append_indent(dst, indent);
        lf.append_string(dst);
        if i + 1 < lfs.len() {
            dst.push_str(",\n");
        }
    }
}

fn append_indent(dst: &mut String, indent: usize) {
    for _ in 0..indent {
        dst.push_str("  ");
    }
}
