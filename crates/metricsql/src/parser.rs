//! Recursive descent parser (`parser.go`).
//!
//! Every `parse_*` function expects the current token to be the first token to parse and leaves
//! the token following the parsed one current.
use std::cell::Cell;
use std::sync::Arc;

use anyhow::{Result, anyhow};

use crate::ast::{AggrFuncExpr, BinaryOpExpr, Expr, FuncExpr, ModifierExpr, NumberExpr, ParensExpr};
use crate::ast::{StringExpr, WithArgExpr, WithExpr};
use crate::ast_append::is_prefix_modifier;
use crate::duration::is_positive_duration;
use crate::functions::{is_aggr_func, is_aggr_func_modifier};
use crate::gostr::{atoi, quote, to_lower};
use crate::ident::{is_ident_prefix, unescape_ident};
use crate::lexer::{Lexer, is_eof, is_inf_or_nan, is_offset, is_string_prefix};
use crate::number::{is_positive_number_prefix, parse_positive_number};
use crate::operators::{
    binary_op_priority, is_binary_op, is_binary_op_bool_modifier, is_binary_op_cmp, is_binary_op_fill_modifier,
    is_binary_op_group_modifier, is_binary_op_join_modifier, is_binary_op_logical_set, is_right_associative_binary_op,
    is_set_operator,
};
use crate::with::check_duplicate_with_arg_names;

/// The maximum depth of the parsed tree.
///
/// Go grows goroutine stacks on demand, while a thread stack overflow aborts the process, so
/// a hostile query must be rejected instead.
pub(crate) const MAX_DEPTH: usize = 2000;

/// The depth limit while parsing on the calling thread, whose stack may be small.
const INLINE_MAX_DEPTH: usize = 100;
const BIG_STACK_SIZE: usize = 64 << 20;

thread_local! {
    static DEPTH_LIMIT: Cell<usize> = const { Cell::new(MAX_DEPTH) };
    static DEPTH_LIMIT_HIT: Cell<bool> = const { Cell::new(false) };
}

#[cfg(test)]
thread_local! {
    /// The number of parsing threads started by the current thread.
    pub(crate) static THREADS_STARTED: Cell<usize> = const { Cell::new(0) };
}

/// The maximum depth of the tree being parsed or expanded by the current thread.
pub(crate) fn depth_limit() -> usize {
    DEPTH_LIMIT.get()
}

/// Runs `f`, which parses a query, on the calling thread. Only if that hits
/// [`INLINE_MAX_DEPTH`], `f` is run again on a thread with a stack big enough for [`MAX_DEPTH`].
///
/// Starting a thread costs much more than parsing an ordinary query.
pub(crate) fn with_stack_for<T: Send>(f: impl Fn() -> Result<T> + Sync) -> Result<T> {
    DEPTH_LIMIT.set(INLINE_MAX_DEPTH);
    DEPTH_LIMIT_HIT.set(false);
    let result = f();
    DEPTH_LIMIT.set(MAX_DEPTH);
    if !DEPTH_LIMIT_HIT.get() {
        return result;
    }
    #[cfg(test)]
    THREADS_STARTED.set(THREADS_STARTED.get() + 1);
    std::thread::scope(|scope| {
        let handle = std::thread::Builder::new()
            .stack_size(BIG_STACK_SIZE)
            .spawn_scoped(scope, &f)
            .map_err(|err| anyhow!("cannot start a thread for parsing the query: {err}"))?;
        handle.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

pub(crate) fn too_deep() -> anyhow::Error {
    DEPTH_LIMIT_HIT.set(true);
    anyhow!("too deeply nested expression; the maximum depth is {MAX_DEPTH}")
}

pub(crate) struct Parser {
    pub(crate) lex: Lexer,
    depth: usize,
    /// The number of binary operations seen so far.
    binary_ops: usize,
}

/// Parses `s` without expanding `WITH` expressions.
pub(crate) fn parse_internal(s: &str) -> Result<Expr> {
    let mut p = Parser::new(s);
    p.lex.next().map_err(|err| anyhow!("cannot find the first token: {err}"))?;
    let e = p.parse_expr().map_err(|err| anyhow!("{err}; unparsed data: {}", quote(&p.lex.context())))?;
    if !is_eof(&p.lex.token) {
        return Err(anyhow!("unparsed data left: {}", quote(&p.lex.context())));
    }
    Ok(e)
}

fn is_with(s: &str) -> bool {
    to_lower(s) == "with"
}

pub(crate) fn is_keep_metric_names(token: &str) -> bool {
    to_lower(token) == "keep_metric_names"
}

fn is_rollup_start_token(token: &str) -> bool {
    token == "[" || token == "@" || is_offset(token)
}

/// Rotates the tree so that the operator priorities and associativity are respected.
///
/// Only the right spine of `be.left` can violate them.
fn balance_binary_op(mut be: BinaryOpExpr) -> BinaryOpExpr {
    let Expr::BinaryOp(bel) = &*be.left else {
        return be;
    };
    let lp = binary_op_priority(&bel.op);
    let rp = binary_op_priority(&be.op);
    if rp < lp || rp == lp && !is_right_associative_binary_op(&be.op) {
        return be;
    }
    let placeholder = Box::new(Expr::Number(NumberExpr::new(0.0)));
    let Expr::BinaryOp(mut bel) = *std::mem::replace(&mut be.left, placeholder) else {
        unreachable!("BUG: checked above");
    };
    be.left = bel.right;
    bel.right = Box::new(Expr::BinaryOp(balance_binary_op(be)));
    bel
}

impl Parser {
    pub(crate) fn new(s: &str) -> Self {
        Self { lex: Lexer::new(s), depth: 0, binary_ops: 0 }
    }

    pub(crate) fn parse_expr(&mut self) -> Result<Expr> {
        let depth = self.depth;
        let e = self.parse_binary_expr();
        self.depth = depth;
        e
    }

    fn parse_binary_expr(&mut self) -> Result<Expr> {
        let mut e = self.parse_single_expr()?;
        loop {
            if !is_binary_op(&self.lex.token) {
                return Ok(e);
            }
            self.enter_binary_op()?;
            let mut be = BinaryOpExpr::new(to_lower(&self.lex.token), e, Expr::Number(NumberExpr::new(0.0)));
            self.lex.next()?;
            if is_binary_op_bool_modifier(&self.lex.token) {
                if !is_binary_op_cmp(&be.op) {
                    return Err(anyhow!("bool modifier cannot be applied to {}", quote(&be.op)));
                }
                be.bool_modifier = true;
                self.lex.next()?;
            }
            if is_binary_op_group_modifier(&self.lex.token) {
                self.parse_group_and_join_modifiers(&mut be)?;
            }
            while self.parse_fill_modifier(&mut be)? {}
            be.right = Box::new(self.parse_single_expr()?);
            if is_keep_metric_names(&self.lex.token) {
                be.keep_metric_names = true;
                self.lex.next()?;
            }
            e = Expr::BinaryOp(balance_binary_op(be));
        }
    }

    fn parse_group_and_join_modifiers(&mut self, be: &mut BinaryOpExpr) -> Result<()> {
        self.parse_modifier_expr(&mut be.group_modifier, false)?;
        if !is_binary_op_join_modifier(&self.lex.token) {
            return Ok(());
        }
        if is_binary_op_logical_set(&be.op) {
            return Err(anyhow!("modifier {} cannot be applied to {}", quote(&self.lex.token), quote(&be.op)));
        }
        self.parse_modifier_expr(&mut be.join_modifier, true)?;
        if !is_prefix_modifier(&self.lex.token) {
            return Ok(());
        }
        let mut join = String::new();
        be.join_modifier.append_string(&mut join);
        self.lex.next().map_err(|err| anyhow!("cannot read prefix for {join}: {err}"))?;
        let se = self.parse_string_expr().map_err(|err| anyhow!("cannot parse prefix for {join}: {err}"))?;
        be.join_modifier_prefix = Some(se);
        Ok(())
    }

    /// Accounts for one more level of the tree.
    fn enter(&mut self) -> Result<()> {
        self.depth += 1;
        if self.depth > depth_limit() {
            return Err(too_deep());
        }
        Ok(())
    }

    /// Like [`Self::enter`] for a binary operation.
    fn enter_binary_op(&mut self) -> Result<()> {
        // Chains nested in each other make the tree deeper than `depth`, but never deeper than
        // `depth` plus the number of operations. The latter is limited on a small stack, too.
        self.binary_ops += 1;
        if depth_limit() < MAX_DEPTH && self.binary_ops > depth_limit() {
            return Err(too_deep());
        }
        self.enter()
    }

    /// Parses non-binaryOp expressions.
    fn parse_single_expr(&mut self) -> Result<Expr> {
        let depth = self.depth;
        self.enter()?;
        let e = self.parse_single_expr_inner();
        self.depth = depth;
        e
    }

    fn parse_single_expr_inner(&mut self) -> Result<Expr> {
        if is_with(&self.lex.token) {
            let next = self.lex.next();
            let is_paren = self.lex.token == "(";
            self.lex.prev();
            if next.is_ok() && is_paren {
                return Ok(Expr::With(self.parse_with_expr()?));
            }
        }
        let e = self.parse_single_expr_without_rollup_suffix()?;
        if !is_rollup_start_token(&self.lex.token) {
            // There is no rollup expression.
            return Ok(e);
        }
        Ok(Expr::Rollup(self.parse_rollup_expr(e)?))
    }

    pub(crate) fn parse_single_expr_without_rollup_suffix(&mut self) -> Result<Expr> {
        let token = self.lex.token.as_str();
        if is_positive_duration(token) {
            return Ok(Expr::Duration(self.parse_positive_duration()?));
        }
        if is_string_prefix(token) {
            return Ok(Expr::String(self.parse_string_expr()?));
        }
        if is_positive_number_prefix(token) || is_inf_or_nan(token) {
            return Ok(Expr::Number(self.parse_positive_number_expr()?));
        }
        if is_ident_prefix(token) {
            return self.parse_ident_expr();
        }
        match token {
            "(" => Ok(Expr::Parens(self.parse_parens_expr()?)),
            "{" => Ok(Expr::Metric(self.parse_metric_expr()?)),
            "-" => {
                // Unary minus. Substitute `-expr` with `0 - expr`
                self.lex.next()?;
                let e = self.parse_single_expr()?;
                Ok(Expr::BinaryOp(BinaryOpExpr::new("-", Expr::Number(NumberExpr::new(0.0)), e)))
            }
            "+" => {
                // Unary plus
                self.lex.next()?;
                self.parse_single_expr()
            }
            _ => Err(anyhow!(r#"singleExpr: unexpected token {}; want "(", "{{", "-", "+""#, quote(token))),
        }
    }

    /// Parses `WITH (withArgExpr...) expr`.
    fn parse_with_expr(&mut self) -> Result<WithExpr> {
        if !is_with(&self.lex.token) {
            return Err(anyhow!("withExpr: unexpected token {}; want `WITH`", quote(&self.lex.token)));
        }
        self.lex.next()?;
        if self.lex.token != "(" {
            return Err(anyhow!(r#"withExpr: unexpected token {}; want "(""#, quote(&self.lex.token)));
        }
        let mut was = Vec::new();
        loop {
            self.lex.next()?;
            if self.lex.token == ")" {
                break;
            }
            was.push(Arc::new(self.parse_with_arg_expr()?));
            match self.lex.token.as_str() {
                "," => continue,
                ")" => break,
                token => return Err(anyhow!(r#"withExpr: unexpected token {}; want ",", ")""#, quote(token))),
            }
        }
        check_duplicate_with_arg_names(&was)?;
        self.lex.next()?;
        let expr = Box::new(self.parse_expr()?);
        Ok(WithExpr { was, expr })
    }

    pub(crate) fn parse_with_arg_expr(&mut self) -> Result<WithArgExpr> {
        if !is_ident_prefix(&self.lex.token) {
            return Err(anyhow!(r#"withArgExpr: unexpected token {}; want "ident""#, quote(&self.lex.token)));
        }
        let name = unescape_ident(&self.lex.token).into_owned();
        self.lex.next()?;
        let mut args = Vec::new();
        if self.lex.token == "(" {
            // Parse func args.
            args = self
                .parse_ident_list(false)
                .map_err(|err| anyhow!("withArgExpr: cannot parse args for {}: {err}", quote(&name)))?;
            // Make sure all the args have different names
            let mut seen = std::collections::HashSet::with_capacity(args.len());
            if let Some(arg) = args.iter().find(|arg| !seen.insert(arg.as_str())) {
                return Err(anyhow!("withArgExpr: duplicate func arg found in {}: {}", quote(&name), quote(arg)));
            }
        }
        if self.lex.token != "=" {
            return Err(anyhow!(r#"withArgExpr: unexpected token {}; want "=""#, quote(&self.lex.token)));
        }
        self.lex.next()?;
        let expr = self.parse_expr().map_err(|err| anyhow!("withArgExpr: cannot parse {}: {err}", quote(&name)))?;
        Ok(WithArgExpr { name, args, expr })
    }

    fn parse_fill_modifier(&mut self, be: &mut BinaryOpExpr) -> Result<bool> {
        if !is_binary_op_fill_modifier(&self.lex.token) {
            return Ok(false);
        }
        if is_set_operator(&be.op) {
            return Err(anyhow!("fill modifier cannot be applied to {}", quote(&be.op)));
        }
        let op = to_lower(&self.lex.token).into_owned();
        self.lex.next()?;
        if self.lex.token != "(" {
            self.lex.prev();
            return Ok(false);
        }
        self.lex.next()?;
        let ne = self.parse_fill_value().map_err(|err| anyhow!("cannot parse {op} fill value: {err}"))?;
        if self.lex.token != ")" {
            return Err(anyhow!(r#"{op}: unexpected token {}; want ")""#, quote(&self.lex.token)));
        }
        self.lex.next()?;
        let ne = Arc::new(ne);
        match op.as_str() {
            "fill" => {
                be.fill_left = Some(Arc::clone(&ne));
                be.fill_right = Some(ne);
            }
            "fill_left" => be.fill_left = Some(ne),
            _ => be.fill_right = Some(ne),
        }
        Ok(true)
    }

    fn parse_fill_value(&mut self) -> Result<NumberExpr> {
        let neg = self.lex.token == "-";
        if neg {
            self.lex.next()?;
        }
        let mut ne = self.parse_positive_number_expr()?;
        if neg {
            ne.n = -ne.n;
            ne.s.insert(0, '-');
        }
        Ok(ne)
    }

    pub(crate) fn parse_positive_number_expr(&mut self) -> Result<NumberExpr> {
        let token = &self.lex.token;
        if !is_positive_number_prefix(token) && !is_inf_or_nan(token) {
            return Err(anyhow!(r#"positiveNumberExpr: unexpected token {}; want "number""#, quote(token)));
        }
        let s = token.clone();
        let n = parse_positive_number(&s)
            .map_err(|err| anyhow!("positivenumberExpr: cannot parse {}: {err}", quote(&s)))?;
        self.lex.next()?;
        Ok(NumberExpr { n, s })
    }

    pub(crate) fn parse_string_expr(&mut self) -> Result<StringExpr> {
        let mut se = StringExpr::default();
        loop {
            let token = &self.lex.token;
            if !is_string_prefix(token) && !is_ident_prefix(token) {
                return Err(anyhow!(r#"StringExpr: unexpected token {}; want "string""#, quote(token)));
            }
            se.tokens.push(token.clone());
            self.lex.next()?;
            if self.lex.token != "+" {
                return Ok(se);
            }

            // composite StringExpr like `"s1" + "s2"`, `"s" + m()` or `"s" + m{}` or `"s" + unknownToken`.
            self.lex.next()?;
            if is_string_prefix(&self.lex.token) {
                // "s1" + "s2"
                continue;
            }
            if !is_ident_prefix(&self.lex.token) {
                // "s" + unknownToken
                self.lex.prev();
                return Ok(se);
            }
            // Look after ident
            self.lex.next()?;
            if self.lex.token == "(" || self.lex.token == "{" {
                // `"s" + m(` or `"s" + m{`
                self.lex.prev();
                self.lex.prev();
                return Ok(se);
            }
            // "s" + ident
            self.lex.prev();
        }
    }

    fn parse_parens_expr(&mut self) -> Result<ParensExpr> {
        if self.lex.token != "(" {
            return Err(anyhow!(r#"parensExpr: unexpected token {}; want "(""#, quote(&self.lex.token)));
        }
        let mut exprs = Vec::new();
        loop {
            self.lex.next()?;
            if self.lex.token == ")" {
                break;
            }
            exprs.push(self.parse_expr()?);
            match self.lex.token.as_str() {
                "," => continue,
                ")" => break,
                token => return Err(anyhow!(r#"parensExpr: unexpected token {}; want "," or ")""#, quote(token))),
            }
        }
        self.lex.next()?;
        if let [Expr::BinaryOp(be)] = exprs.as_mut_slice()
            && is_keep_metric_names(&self.lex.token)
        {
            self.lex.next()?;
            be.keep_metric_names = true;
        }
        Ok(ParensExpr(exprs))
    }

    fn parse_aggr_func_expr(&mut self) -> Result<AggrFuncExpr> {
        if !is_aggr_func(&self.lex.token) {
            return Err(anyhow!("AggrFuncExpr: unexpected token {}; want aggregate func", quote(&self.lex.token)));
        }
        let mut ae =
            AggrFuncExpr { name: to_lower(&unescape_ident(&self.lex.token)).into_owned(), ..Default::default() };
        self.lex.next()?;
        if is_ident_prefix(&self.lex.token) {
            if !is_aggr_func_modifier(&self.lex.token) {
                return Err(anyhow!(
                    "AggrFuncExpr: unexpected token {}; want aggregate func modifier",
                    quote(&self.lex.token)
                ));
            }
            self.parse_modifier_expr(&mut ae.modifier, false)?;
        } else if self.lex.token != "(" {
            return Err(anyhow!(r#"AggrFuncExpr: unexpected token {}; want "(""#, quote(&self.lex.token)));
        }

        ae.args = self.parse_arg_list_expr()?;

        // Verify whether func suffix exists.
        if ae.modifier.op.is_empty() && is_aggr_func_modifier(&self.lex.token) {
            self.parse_modifier_expr(&mut ae.modifier, false)?;
        }

        // Check for optional limit.
        if to_lower(&self.lex.token) == "limit" {
            self.lex.next()?;
            ae.limit =
                atoi(&self.lex.token).map_err(|err| anyhow!("cannot parse limit {}: {err}", quote(&self.lex.token)))?;
            self.lex.next()?;
        }
        Ok(ae)
    }

    fn parse_func_expr(&mut self) -> Result<FuncExpr> {
        if !is_ident_prefix(&self.lex.token) {
            return Err(anyhow!(r#"FuncExpr: unexpected token {}; want "ident""#, quote(&self.lex.token)));
        }
        let name = unescape_ident(&self.lex.token).into_owned();
        self.lex.next()?;
        if self.lex.token != "(" {
            return Err(anyhow!(r#"FuncExpr; unexpected token {}; want "(""#, quote(&self.lex.token)));
        }
        let mut fe = FuncExpr::new(name, self.parse_arg_list_expr()?);
        if is_keep_metric_names(&self.lex.token) {
            fe.keep_metric_names = true;
            self.lex.next()?;
        }
        Ok(fe)
    }

    fn parse_modifier_expr(&mut self, me: &mut ModifierExpr, allow_star: bool) -> Result<()> {
        if !is_ident_prefix(&self.lex.token) {
            return Err(anyhow!(r#"ModifierExpr: unexpected token {}; want "ident""#, quote(&self.lex.token)));
        }
        me.op = to_lower(&self.lex.token).into_owned();
        self.lex.next()?;
        if is_binary_op_join_modifier(&me.op) && self.lex.token != "(" {
            // join modifier may miss ident list.
            return Ok(());
        }
        me.args = self.parse_ident_list(allow_star).map_err(|err| anyhow!("ModifierExpr: {err}"))?;
        Ok(())
    }

    fn parse_ident_list(&mut self, allow_star: bool) -> Result<Vec<String>> {
        if self.lex.token != "(" {
            return Err(anyhow!(r#"identList: unexpected token {}; want "(""#, quote(&self.lex.token)));
        }
        self.lex.next()?;
        if allow_star && self.lex.token == "*" {
            self.lex.next()?;
            if self.lex.token != ")" {
                return Err(anyhow!(r#"identList: unexpected token {} after "*"; want ")""#, quote(&self.lex.token)));
            }
            self.lex.next()?;
            return Ok(vec!["*".to_owned()]);
        }
        let mut idents = Vec::new();
        loop {
            if self.lex.token == ")" {
                self.lex.next()?;
                return Ok(idents);
            }
            // ident could be quoted according to prometheus utf-8 encoding
            // https://github.com/prometheus/proposals/blob/main/proposals/2023-08-21-utf8.md
            self.strip_quotes();
            if !is_ident_prefix(&self.lex.token) {
                return Err(anyhow!(r#"identList: unexpected token {}; want "ident""#, quote(&self.lex.token)));
            }
            idents.push(unescape_ident(&self.lex.token).into_owned());
            self.lex.next()?;
            match self.lex.token.as_str() {
                "," => self.lex.next()?,
                ")" => continue,
                token => return Err(anyhow!(r#"identList: unexpected token {}; want ",", ")""#, quote(token))),
            }
        }
    }

    /// Removes the quotes around the current token and reports whether there were any.
    pub(crate) fn strip_quotes(&mut self) -> bool {
        let token = &mut self.lex.token;
        let is_quote = |b: u8| matches!(b, b'"' | b'\'' | b'`');
        let quoted = token.len() >= 2 && is_quote(token.as_bytes()[0]) && is_quote(token.as_bytes()[token.len() - 1]);
        if quoted {
            token.pop();
            token.remove(0);
        }
        quoted
    }

    fn parse_arg_list_expr(&mut self) -> Result<Vec<Expr>> {
        if self.lex.token != "(" {
            return Err(anyhow!(r#"argList: unexpected token {}; want "(""#, quote(&self.lex.token)));
        }
        let mut args = Vec::new();
        loop {
            self.lex.next()?;
            if self.lex.token == ")" {
                break;
            }
            args.push(self.parse_expr()?);
            match self.lex.token.as_str() {
                "," => continue,
                ")" => break,
                token => return Err(anyhow!(r#"argList: unexpected token {}; want ",", ")""#, quote(token))),
            }
        }
        self.lex.next()?;
        Ok(args)
    }

    /// Parses expressions starting with `ident` token.
    fn parse_ident_expr(&mut self) -> Result<Expr> {
        // Look into the next-next token in order to determine how to parse
        // the current expression.
        self.lex.next()?;
        let token = self.lex.token.as_str();
        let is_func = token == "(";
        let is_aggr_modifier_follows = is_ident_prefix(token);
        let is_metric =
            is_eof(token) || is_offset(token) || is_binary_op(token) || matches!(token, "{" | "[" | ")" | "," | "@");
        if is_eof(token) || is_offset(token) {
            self.lex.prev();
            return Ok(Expr::Metric(self.parse_metric_expr()?));
        }
        if is_func || is_aggr_modifier_follows || is_metric {
            self.lex.prev();
            if (is_func || is_aggr_modifier_follows) && is_aggr_func(&self.lex.token) {
                return Ok(Expr::AggrFunc(self.parse_aggr_func_expr()?));
            }
            if is_func && !is_aggr_modifier_follows {
                return Ok(Expr::Func(self.parse_func_expr()?));
            }
            return Ok(Expr::Metric(self.parse_metric_expr()?));
        }
        Err(anyhow!(r#"identExpr: unexpected token {}; want "(", "{{", "[", ")", "," or "@""#, quote(&self.lex.token)))
    }
}
