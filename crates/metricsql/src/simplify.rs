//! Post-processing of parsed trees: parens removal and constant folding (`parser.go`).
use std::sync::Arc;

use crate::ast::{BinaryOpExpr, Expr, FuncExpr, NumberExpr, StringExpr};
use crate::operators::{binary_op_eval_number, is_binary_op_cmp};

/// Removes [`Expr::Parens`] for `(expr)` case and turns `(a, b)` into `union(a, b)`.
pub(crate) fn remove_parens_expr(e: &mut Expr) {
    match e {
        Expr::Rollup(t) => {
            remove_parens_expr(&mut t.expr);
            if let Some(at) = &mut t.at {
                remove_parens_expr(at);
            }
        }
        Expr::BinaryOp(t) => {
            remove_parens_expr(&mut t.left);
            remove_parens_expr(&mut t.right);
        }
        Expr::AggrFunc(t) => t.args.iter_mut().for_each(remove_parens_expr),
        Expr::Func(t) => t.args.iter_mut().for_each(remove_parens_expr),
        Expr::Parens(t) => {
            let mut args = std::mem::take(&mut t.0);
            args.iter_mut().for_each(remove_parens_expr);
            *e = match <[Expr; 1]>::try_from(args) {
                Ok([arg]) => arg,
                // Treat parensExpr as a function with empty name, i.e. union()
                Err(args) => Expr::Func(FuncExpr::new("", args)),
            };
        }
        Expr::With(t) => {
            for wa in &mut t.was {
                remove_parens_expr(&mut Arc::make_mut(wa).expr);
            }
            remove_parens_expr(&mut t.expr);
        }
        Expr::Number(_) | Expr::String(_) | Expr::Duration(_) | Expr::Metric(_) => {}
    }
}

/// Folds the constant sub-expressions. `WITH` and parens must be already removed.
pub(crate) fn simplify_constants(e: &mut Expr) {
    match e {
        Expr::Rollup(t) => {
            simplify_constants(&mut t.expr);
            if let Some(at) = &mut t.at {
                simplify_constants(at);
            }
        }
        Expr::AggrFunc(t) => t.args.iter_mut().for_each(simplify_constants),
        Expr::Func(t) => t.args.iter_mut().for_each(simplify_constants),
        Expr::BinaryOp(t) => {
            simplify_constants(&mut t.left);
            simplify_constants(&mut t.right);
            if let Some(folded) = fold_binary_expr(t) {
                *e = folded;
            }
        }
        _ => {}
    }
}

fn fold_binary_expr(be: &BinaryOpExpr) -> Option<Expr> {
    let (lse, rse) = match (&*be.left, &*be.right) {
        (Expr::Number(l), Expr::Number(r)) => {
            let n = binary_op_eval_number(&be.op, l.n, r.n, be.bool_modifier);
            return Some(Expr::Number(NumberExpr::new(n)));
        }
        // Both operands are string literals.
        (Expr::String(l), Expr::String(r)) => (&l.s, &r.s),
        _ => return None,
    };
    if be.op == "+" {
        // convert "foo" + "bar" to "foobar".
        return Some(Expr::String(StringExpr::new([lse.as_slice(), rse].concat())));
    }
    if !is_binary_op_cmp(&be.op) {
        return None;
    }
    // Perform string comparisons.
    let ok = match be.op.as_str() {
        "==" => lse == rse,
        "!=" => lse != rse,
        ">" => lse > rse,
        "<" => lse < rse,
        ">=" => lse >= rse,
        _ => lse <= rse,
    };
    let n = match (ok, be.bool_modifier) {
        (true, _) => 1.0,
        (false, true) => 0.0,
        (false, false) => f64::NAN,
    };
    Some(Expr::Number(NumberExpr::new(n)))
}
