//! String representation of the expression tree (`AppendString` in `parser.go`).
use std::sync::Arc;

use crate::ast::{AggrFuncExpr, BinaryOpExpr, Expr, FuncExpr, ModifierExpr, RollupExpr, WithArgExpr, WithExpr};
use crate::gostr::{to_lower, to_runes};
use crate::ident::append_escaped_ident;
use crate::operators::{
    is_binary_op_bool_modifier, is_binary_op_fill_modifier, is_binary_op_group_modifier, is_binary_op_join_modifier,
};

pub(crate) fn append_string_arg_list(dst: &mut String, args: &[Expr]) {
    dst.push('(');
    for (i, arg) in args.iter().enumerate() {
        if i > 0 {
            dst.push_str(", ");
        }
        arg.append_string(dst);
    }
    dst.push(')');
}

fn append_in_parens(dst: &mut String, arg: &Expr, need_parens: bool) {
    if need_parens {
        dst.push('(');
    }
    arg.append_string(dst);
    if need_parens {
        dst.push(')');
    }
}

fn need_binary_op_arg_parens(arg: &Expr) -> bool {
    match arg {
        Expr::BinaryOp(_) => true,
        Expr::Rollup(re) => {
            matches!(&*re.expr, Expr::BinaryOp(be) if be.keep_metric_names) || re.offset.is_some() || re.at.is_some()
        }
        _ => false,
    }
}

fn is_reserved_binary_op_ident(s: &str) -> bool {
    is_binary_op_group_modifier(s)
        || is_binary_op_join_modifier(s)
        || is_binary_op_bool_modifier(s)
        || is_prefix_modifier(s)
        || is_binary_op_fill_modifier(s)
}

pub(crate) fn is_prefix_modifier(s: &str) -> bool {
    to_lower(s) == "prefix"
}

impl BinaryOpExpr {
    /// Appends string representation of the expression to `dst`.
    pub fn append_string(&self, dst: &mut String) {
        if self.keep_metric_names {
            dst.push('(');
            self.append_string_no_keep_metric_names(dst);
            dst.push_str(") keep_metric_names");
        } else {
            self.append_string_no_keep_metric_names(dst);
        }
    }

    fn append_string_no_keep_metric_names(&self, dst: &mut String) {
        append_in_parens(dst, &self.left, self.need_left_parens());
        dst.push(' ');
        self.append_modifiers(dst);
        dst.push(' ');
        append_in_parens(dst, &self.right, self.need_right_parens());
    }

    pub(crate) fn need_left_parens(&self) -> bool {
        need_binary_op_arg_parens(&self.left)
    }

    pub(crate) fn need_right_parens(&self) -> bool {
        if need_binary_op_arg_parens(&self.right) {
            return true;
        }
        match &*self.right {
            Expr::Metric(me) => is_reserved_binary_op_ident(&to_runes(me.metric_name())),
            Expr::Func(fe) => is_reserved_binary_op_ident(&fe.name) || fe.keep_metric_names || self.keep_metric_names,
            _ => false,
        }
    }

    pub(crate) fn append_modifiers(&self, dst: &mut String) {
        dst.push_str(&self.op);
        if self.bool_modifier {
            dst.push_str("bool");
        }
        if !self.group_modifier.op.is_empty() {
            dst.push(' ');
            self.group_modifier.append_string(dst);
        }
        if !self.join_modifier.op.is_empty() {
            dst.push(' ');
            self.join_modifier.append_string(dst);
            if let Some(prefix) = &self.join_modifier_prefix {
                dst.push_str(" prefix ");
                prefix.append_string(dst);
            }
        }
        let fill = |dst: &mut String, name: &str, value: &Option<Arc<crate::ast::NumberExpr>>| {
            if let Some(value) = value {
                dst.push_str(name);
                value.append_string(dst);
                dst.push(')');
            }
        };
        match (&self.fill_left, &self.fill_right) {
            (Some(l), Some(r)) if Arc::ptr_eq(l, r) => fill(dst, " fill(", &self.fill_left),
            _ => {
                fill(dst, " fill_left(", &self.fill_left);
                fill(dst, " fill_right(", &self.fill_right);
            }
        }
    }
}

impl ModifierExpr {
    /// Appends string representation of the modifier to `dst`.
    pub fn append_string(&self, dst: &mut String) {
        dst.push_str(&self.op);
        dst.push('(');
        for (i, arg) in self.args.iter().enumerate() {
            if i > 0 {
                dst.push(',');
            }
            if arg == "*" {
                dst.push('*');
            } else {
                append_escaped_ident(dst, arg);
            }
        }
        dst.push(')');
    }
}

impl FuncExpr {
    pub fn new(name: impl Into<String>, args: Vec<Expr>) -> Self {
        Self { name: name.into(), args, keep_metric_names: false }
    }

    /// Appends string representation of the expression to `dst`.
    pub fn append_string(&self, dst: &mut String) {
        append_escaped_ident(dst, &self.name);
        append_string_arg_list(dst, &self.args);
        self.append_modifiers(dst);
    }

    pub(crate) fn append_modifiers(&self, dst: &mut String) {
        if self.keep_metric_names {
            dst.push_str(" keep_metric_names");
        }
    }
}

impl AggrFuncExpr {
    /// Appends string representation of the expression to `dst`.
    pub fn append_string(&self, dst: &mut String) {
        append_escaped_ident(dst, &self.name);
        append_string_arg_list(dst, &self.args);
        self.append_modifiers(dst);
    }

    pub(crate) fn append_modifiers(&self, dst: &mut String) {
        use std::fmt::Write;
        if !self.modifier.op.is_empty() {
            dst.push(' ');
            self.modifier.append_string(dst);
        }
        if self.limit > 0 {
            // Writing to a String cannot fail.
            let _ = write!(dst, " limit {}", self.limit);
        }
    }
}

impl RollupExpr {
    /// Appends string representation of the expression to `dst`.
    pub fn append_string(&self, dst: &mut String) {
        append_in_parens(dst, &self.expr, self.need_parens());
        self.append_modifiers(dst);
    }

    pub(crate) fn append_modifiers(&self, dst: &mut String) {
        if self.window.is_some() || self.inherit_step || self.step.is_some() {
            dst.push('[');
            if let Some(window) = &self.window {
                window.append_string(dst);
            }
            if let Some(step) = &self.step {
                dst.push(':');
                step.append_string(dst);
            } else if self.inherit_step {
                dst.push(':');
            }
            dst.push(']');
        }
        if let Some(offset) = &self.offset {
            dst.push_str(" offset ");
            offset.append_string(dst);
        }
        if let Some(at) = &self.at {
            dst.push_str(" @ ");
            append_in_parens(dst, at, matches!(**at, Expr::BinaryOp(_)));
        }
    }

    pub(crate) fn need_parens(&self) -> bool {
        match &*self.expr {
            Expr::Rollup(_) | Expr::BinaryOp(_) => true,
            Expr::AggrFunc(ae) => !ae.modifier.op.is_empty(),
            _ => false,
        }
    }
}

impl WithExpr {
    /// Appends string representation of the expression to `dst`.
    pub fn append_string(&self, dst: &mut String) {
        dst.push_str("WITH (");
        for (i, wa) in self.was.iter().enumerate() {
            if i > 0 {
                dst.push_str(", ");
            }
            wa.append_string(dst);
        }
        dst.push_str(") ");
        self.expr.append_string(dst);
    }
}

impl WithArgExpr {
    pub(crate) fn append_string(&self, dst: &mut String) {
        append_escaped_ident(dst, &self.name);
        if !self.args.is_empty() {
            dst.push('(');
            for (i, arg) in self.args.iter().enumerate() {
                if i > 0 {
                    dst.push(',');
                }
                append_escaped_ident(dst, arg);
            }
            dst.push(')');
        }
        dst.push_str(" = ");
        self.expr.append_string(dst);
    }
}
