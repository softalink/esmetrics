//! Port of `parser.go`.
//!
//! See <https://graphite.readthedocs.io/en/stable/render_api.html>

use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use esm_runtime::gofmt;

use super::lexer::{
    Lexer, append_escaped_ident, is_bool, is_ident_prefix, is_positive_number_prefix, is_string_prefix,
    scan_special_integer_prefix, unescape_ident,
};

/// The maximum depth of nested and chained calls, including the calls which evaluate the
/// queries they are built from. Go's stacks grow, but the parser and the evaluation here are
/// recursive, so deeper expressions could overflow the thread stack.
const MAX_DEPTH: usize = 500;

/// A Graphite expression of the render API. Cloning is cheap.
#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    None,
    Bool(bool),
    Number(f64),
    String(Arc<str>),
    /// The query for fetching metrics.
    Metric(Arc<str>),
    Func(Arc<FuncExpr>),
}

/// A function arg, which may be named.
#[derive(Clone, Debug, PartialEq)]
pub struct ArgExpr {
    /// The name of a named arg; empty for a positional one.
    pub name: String,
    pub expr: Expr,
}

/// A function call.
#[derive(Clone, Debug, PartialEq)]
pub struct FuncExpr {
    pub func_name: String,
    pub args: Vec<ArgExpr>,
    /// Printed as `arg1|func(arg2, ..., argN)`.
    chained: bool,
}

impl Expr {
    /// Appends the canonical form of the expression to `dst`.
    pub fn append_string(&self, dst: &mut String) {
        match self {
            Expr::None => dst.push_str("None"),
            Expr::Bool(b) => dst.push_str(if *b { "True" } else { "False" }),
            Expr::Number(n) => dst.push_str(&gofmt::format_g(*n)),
            Expr::String(s) => append_quoted(dst, s),
            Expr::Metric(q) => append_escaped_ident(dst, q.as_bytes()),
            Expr::Func(fe) => fe.append_string(dst),
        }
    }

    /// The Go type of the expression, for error messages.
    pub(crate) fn type_name(&self) -> &'static str {
        match self {
            Expr::None => "*graphiteql.NoneExpr",
            Expr::Bool(_) => "*graphiteql.BoolExpr",
            Expr::Number(_) => "*graphiteql.NumberExpr",
            Expr::String(_) => "*graphiteql.StringExpr",
            Expr::Metric(_) => "*graphiteql.MetricExpr",
            Expr::Func(_) => "*graphiteql.FuncExpr",
        }
    }
}

impl std::fmt::Display for Expr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut s = String::new();
        self.append_string(&mut s);
        f.write_str(&s)
    }
}

impl ArgExpr {
    pub fn append_string(&self, dst: &mut String) {
        if !self.name.is_empty() {
            append_escaped_ident(dst, self.name.as_bytes());
            dst.push('=');
        }
        self.expr.append_string(dst);
    }
}

impl FuncExpr {
    /// A call printed in the normal `func(args)` form.
    pub fn new(func_name: impl Into<String>, args: Vec<ArgExpr>) -> Self {
        Self { func_name: func_name.into(), args, chained: false }
    }

    pub fn append_string(&self, dst: &mut String) {
        let mut args = self.args.as_slice();
        if self.chained {
            // The parser always puts the unnamed first arg of a chain.
            if let Some((first, tail)) = args.split_first() {
                first.append_string(dst);
                args = tail;
            }
            dst.push('|');
        }
        append_escaped_ident(dst, self.func_name.as_bytes());
        if !self.chained || !args.is_empty() {
            dst.push('(');
            for (i, arg) in args.iter().enumerate() {
                if i > 0 {
                    dst.push(',');
                }
                arg.append_string(dst);
            }
            dst.push(')');
        }
    }
}

fn append_quoted(dst: &mut String, s: &str) {
    dst.push('\'');
    for c in s.chars() {
        if c == '\\' || c == '\'' {
            dst.push('\\');
        }
        dst.push(c);
    }
    dst.push('\'');
}

/// Quotes `s`, so it can be used in Graphite queries.
pub fn quote_string(s: &str) -> String {
    let mut dst = String::with_capacity(s.len() + 2);
    append_quoted(&mut dst, s);
    dst
}

/// Parses a Graphite render API target expression.
pub fn parse(s: &str) -> Result<Expr> {
    parse_nested(s, 0)
}

/// [`parse`] for a query evaluated by a function which is `depth` calls deep.
pub(crate) fn parse_nested(s: &str, depth: usize) -> Result<Expr> {
    let mut p = Parser { lex: Lexer::new(s.as_bytes()), depth, deepest: depth };
    let expr = p.lex.next_token().and_then(|()| p.parse_expr());
    let expr = expr
        .map_err(|e| anyhow!("cannot parse target expression: {e:#}; context: {}", gofmt::quote(&p.lex.context())))?;
    if !p.lex.token.is_empty() {
        bail!(
            "unexpected tail left after parsing {}; context: {}",
            gofmt::quote(&expr.to_string()),
            gofmt::quote(&p.lex.context())
        );
    }
    Ok(expr)
}

struct Parser<'a> {
    lex: Lexer<'a>,
    depth: usize,
    /// The depth of the deepest node of the expression being parsed.
    deepest: usize,
}

fn text(token: &[u8]) -> std::borrow::Cow<'_, str> {
    String::from_utf8_lossy(token)
}

impl<'a> Parser<'a> {
    fn descend(&mut self) -> Result<()> {
        self.depth += 1;
        self.reach(self.depth)
    }

    fn reach(&mut self, depth: usize) -> Result<()> {
        self.deepest = self.deepest.max(depth);
        if depth > MAX_DEPTH {
            bail!("too deeply nested expression; the maximum depth is {MAX_DEPTH}");
        }
        Ok(())
    }

    fn parse_expr(&mut self) -> Result<Expr> {
        let depth = self.depth;
        let deepest = std::mem::replace(&mut self.deepest, depth);
        self.descend()?;
        let token = self.lex.token;
        let mut expr = if is_positive_number_prefix(token) || token == b"+" || token == b"-" {
            Expr::Number(self.parse_number()?)
        } else if is_string_prefix(token) {
            self.parse_string()?
        } else if is_ident_prefix(token) {
            self.parse_metric_expr_or_func_call()?
        } else {
            bail!("unexpected token when parsing expression: {}", gofmt::quote(&text(token)));
        };
        // Chained function calls. For example, `metric|func`
        while self.lex.token == b"|" {
            expr = self.parse_chained_func(ArgExpr { name: String::new(), expr })?;
        }
        self.depth = depth;
        self.deepest = self.deepest.max(deepest);
        Ok(expr)
    }

    fn parse_number(&mut self) -> Result<f64> {
        let mut token = self.lex.token;
        let mut is_minus = false;
        if token == b"-" || token == b"+" {
            self.lex
                .next_token()
                .with_context(|| format!("cannot find number after {} token", gofmt::quote(&text(token))))?;
            is_minus = token == b"-";
            token = self.lex.token;
        }
        let s = text(token);
        let n = if scan_special_integer_prefix(token).0 > 0 {
            parse_special_int(&s).with_context(|| format!("cannot parse integer {}", gofmt::quote(&s)))? as f64
        } else {
            parse_float(&s).with_context(|| format!("cannot parse floating-point number {}", gofmt::quote(&s)))?
        };
        self.lex.next_token().with_context(|| format!("cannot find next token after {}", gofmt::quote(&s)))?;
        Ok(if is_minus { -n } else { n })
    }

    fn parse_string(&mut self) -> Result<Expr> {
        let token = self.lex.token;
        let t = text(token);
        if token.len() < 2 || token[0] != token[token.len() - 1] {
            bail!("string literal contains unexpected trailing char; got {}", gofmt::quote(&t));
        }
        let quote = (token[0] as char).to_string();
        let s = text(&token[1..token.len() - 1]).replace(&format!("\\{quote}"), &quote).replace("\\\\", "\\");
        self.lex.next_token().with_context(|| format!("cannot find next token after {t}"))?;
        Ok(Expr::String(s.into()))
    }

    fn parse_metric_expr_or_func_call(&mut self) -> Result<Expr> {
        let token = self.lex.token;
        let ident = unescape_ident(token);
        self.lex
            .next_token()
            .with_context(|| format!("cannot find next token after {}", gofmt::quote(&text(token))))?;
        if self.lex.token == b"(" {
            // Function call. For example, `func(foo,bar)`
            let args = self
                .parse_args()
                .with_context(|| format!("cannot parse args for function {}", gofmt::quote(&ident)))?;
            return Ok(Expr::Func(Arc::new(FuncExpr::new(ident, args))));
        }
        // Metric expression or bool expression or None.
        Ok(if is_bool(&ident) {
            Expr::Bool(ident.eq_ignore_ascii_case("true"))
        } else if ident.eq_ignore_ascii_case("none") {
            Expr::None
        } else {
            Expr::Metric(ident.into())
        })
    }

    fn parse_chained_func(&mut self, mut first_arg: ArgExpr) -> Result<Expr> {
        loop {
            // The new call moves all of `first_arg` one level down.
            self.reach(self.deepest + 1)?;
            self.descend()?;
            let first = || {
                let mut s = String::new();
                first_arg.append_string(&mut s);
                s
            };
            self.lex
                .next_token()
                .with_context(|| format!("cannot find function name after {}|", gofmt::quote(&first())))?;
            let token = self.lex.token;
            if !is_ident_prefix(token) {
                bail!("expecting function name after {}|, got {}", gofmt::quote(&first()), gofmt::quote(&text(token)));
            }
            let func_name = unescape_ident(token);
            self.lex.next_token().with_context(|| {
                format!("cannot find next token after {}|{}", gofmt::quote(&first()), gofmt::quote(&func_name))
            })?;
            let mut args = Vec::new();
            if self.lex.token == b"(" {
                args = self.parse_args().with_context(|| {
                    format!("cannot parse args for {}|{}", gofmt::quote(&first()), gofmt::quote(&func_name))
                })?;
            }
            args.insert(0, first_arg);
            let expr = Expr::Func(Arc::new(FuncExpr { func_name, args, chained: true }));
            if self.lex.token != b"|" {
                return Ok(expr);
            }
            first_arg = ArgExpr { name: String::new(), expr };
        }
    }

    fn parse_args(&mut self) -> Result<Vec<ArgExpr>> {
        let mut args = Vec::new();
        loop {
            self.lex.next_token().with_context(|| format!("cannot find arg #{}", args.len()))?;
            if self.lex.token == b")" {
                self.lex.next_token().context("cannot find next token after function args")?;
                return Ok(args);
            }
            let expr = self.parse_expr().with_context(|| format!("cannot parse arg #{}", args.len()))?;
            if self.lex.token == b"=" {
                // Named expression
                let Expr::Metric(arg_name) = expr else {
                    bail!("expecting a name for named expression; got {}", gofmt::quote(&expr.to_string()));
                };
                let quoted = gofmt::quote(&arg_name);
                self.lex.next_token().with_context(|| format!("cannot find named value for {quoted}"))?;
                let value = self.parse_expr().with_context(|| format!("cannot parse named value for {quoted}"))?;
                args.push(ArgExpr { name: arg_name.to_string(), expr: value });
            } else {
                args.push(ArgExpr { name: String::new(), expr });
            }
            match self.lex.token {
                // Continue parsing args
                b"," => {}
                // End of args
                b")" => {
                    self.lex.next_token().context("cannot find next token after func args")?;
                    return Ok(args);
                }
                token => bail!("unexpected token detected in func args: {}", gofmt::quote(&text(token))),
            }
        }
    }
}

/// `strconv.ParseInt(s, 0, 64)` for a number with a `0` prefix.
fn parse_special_int(s: &str) -> Result<i64> {
    let (radix, digits) = match s.as_bytes().get(1).map(u8::to_ascii_lowercase) {
        Some(b'x') => (16, &s[2..]),
        Some(b'o') => (8, &s[2..]),
        Some(b'b') => (2, &s[2..]),
        _ => (8, &s[1..]),
    };
    let syntax = || anyhow!("strconv.ParseInt: parsing {}: invalid syntax", gofmt::quote(s));
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return Err(syntax());
    }
    i64::from_str_radix(digits, radix)
        .map_err(|_| anyhow!("strconv.ParseInt: parsing {}: value out of range", gofmt::quote(s)))
}

/// `strconv.ParseFloat(s, 64)`
fn parse_float(s: &str) -> Result<f64> {
    let err = |why: &str| anyhow!("strconv.ParseFloat: parsing {}: {why}", gofmt::quote(s));
    let f: f64 = s.parse().map_err(|_| err("invalid syntax"))?;
    if f.is_infinite() && s.bytes().any(|c| c.is_ascii_digit()) {
        return Err(err("value out of range"));
    }
    Ok(f)
}
