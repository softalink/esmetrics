//! `pipe_math.go`: arithmetic on fields.
use std::fmt::{Display, Formatter};

use esm_runtime::gofmt::quote;

use crate::lexer::Lexer;
use crate::numbers::parse_math_number;
use crate::pipe::Pipe;
use crate::pipe_fields::parse_name;
use crate::{Result, quote as q};

const MAX_OPERATORS: usize = 2000;

/// `expr as result`.
#[derive(Clone, Debug)]
pub(crate) struct MathEntry {
    expr: Expr,
    pub result_field: String,
}

#[derive(Clone, Debug)]
enum Expr {
    /// The text of a number.
    Number(String),
    Field(String),
    Binary {
        op: String,
        args: Box<(Expr, Expr)>,
        in_parens: bool,
    },
    Minus(Box<Expr>),
    Func {
        name: &'static str,
        args: Vec<Expr>,
    },
}

/// The names of the functions with the smallest and the biggest number of arguments.
const FUNCS: [(&str, usize, usize); 10] = [
    ("abs", 1, 1),
    ("ceil", 1, 1),
    ("exp", 1, 1),
    ("floor", 1, 1),
    ("ln", 1, 1),
    ("max", 2, usize::MAX),
    ("min", 2, usize::MAX),
    ("now", 0, 0),
    ("rand", 0, 0),
    ("round", 1, 2),
];

/// Whether the lowercase `s` is a function.
pub(crate) fn is_math_func_name(s: &str) -> bool {
    FUNCS.iter().any(|(name, ..)| *name == s)
}

/// The priority of a binary operator; the smallest one binds the strongest.
fn op_priority(op: &str) -> Option<u8> {
    Some(match op {
        "^" => 1,
        "*" | "/" | "%" => 2,
        "+" | "-" => 3,
        "&" => 4,
        "xor" => 5,
        "or" => 6,
        "default" => 10,
        _ => return None,
    })
}

impl Expr {
    fn priority(&self) -> Option<u8> {
        match self {
            Expr::Binary { op, .. } => op_priority(op),
            _ => None,
        }
    }
}

struct Parens<'a>(&'a Expr, bool);

impl Display for Parens<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        if self.1 { write!(f, "({})", self.0) } else { write!(f, "{}", self.0) }
    }
}

impl Display for Expr {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Expr::Number(s) => f.write_str(s),
            Expr::Field(s) => f.write_str(&q::token(s)),
            Expr::Binary { op, args, .. } => {
                let (left, right) = &**args;
                let own = self.priority();
                let left = Parens(left, left.priority() > own);
                let right = Parens(right, right.priority().is_some() && right.priority() >= own);
                write!(f, "{left} {op} {right}")
            }
            Expr::Minus(arg) => write!(f, "-{}", Parens(arg, arg.priority().is_some())),
            Expr::Func { name, args } => {
                let args: Vec<_> = args.iter().map(ToString::to_string).collect();
                write!(f, "{name}({})", args.join(", "))
            }
        }
    }
}

impl Display for MathEntry {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} as {}", Parens(&self.expr, self.expr.priority().is_some()), q::token(&self.result_field))
    }
}

pub(crate) fn parse_math(lex: &mut Lexer) -> Result<Pipe> {
    let mut entries = Vec::new();
    loop {
        let entry = parse_entry(lex)?;
        if lex.is_query_part_trailer() {
            entries.push(entry);
            return Ok(Pipe::Math(entries));
        }
        if !lex.skip(&[","]) {
            return Err(format!(
                "unexpected token after 'math' expression [{entry}]: {}; expecting ',', '|', ';' or ')'",
                quote(&lex.token)
            ));
        }
        entries.push(entry);
    }
}

fn parse_entry(lex: &mut Lexer) -> Result<MathEntry> {
    let expr = parse_expr(lex)?;
    let result_field = if lex.is_keyword(&[","]) || lex.is_query_part_trailer() {
        expr.to_string()
    } else {
        lex.skip(&["as"]);
        parse_name(lex).map_err(|e| format!("cannot parse result name for [{expr}]: {e}"))?
    };
    Ok(MathEntry { expr, result_field })
}

fn parse_expr(lex: &mut Lexer) -> Result<Expr> {
    let mut left = parse_operand(lex)?;
    // Every operator makes the tree higher, and the tree is printed and dropped recursively.
    for _ in 0..=MAX_OPERATORS {
        // As in Go, operators are case-sensitive and may be quoted.
        let Some(priority) = op_priority(&lex.token) else { return Ok(left) };
        let op = lex.take_token();
        let right = parse_operand(lex).map_err(|e| format!("cannot parse operand after [{left} {op}]: {e}"))?;
        left = match left {
            // Go looks only at the last operator, not at the ones inside of it.
            Expr::Binary { op: left_op, args, in_parens: false }
                if op_priority(&left_op).is_some_and(|p| p > priority) =>
            {
                let (a, b) = *args;
                let inner = Expr::Binary { op, args: Box::new((b, right)), in_parens: false };
                Expr::Binary { op: left_op, args: Box::new((a, inner)), in_parens: false }
            }
            left => Expr::Binary { op, args: Box::new((left, right)), in_parens: false },
        };
    }
    Err(format!("the math expression has more than {MAX_OPERATORS} operators"))
}

fn parse_operand(lex: &mut Lexer) -> Result<Expr> {
    lex.nested(parse_operand_inner)
}

fn parse_operand_inner(lex: &mut Lexer) -> Result<Expr> {
    if lex.skip(&["("]) {
        let mut expr = parse_expr(lex)?;
        if let Expr::Binary { in_parens, .. } = &mut expr {
            *in_parens = true;
        }
        if !lex.skip(&[")"]) {
            return Err(format!("missing ')'; got {} instead", quote(&lex.token)));
        }
        return Ok(expr);
    }
    if let Some(func) = FUNCS.iter().find(|(name, ..)| lex.is_keyword(&[name])) {
        lex.next_token();
        return parse_func(lex, *func);
    }
    if lex.skip(&["-"]) {
        return Ok(Expr::Minus(Box::new(parse_operand(lex)?)));
    }
    if lex.skip(&["+"]) {
        return parse_operand(lex);
    }
    if !q::is_number_prefix(&lex.token) {
        let name = lex.next_compound_math_token()?;
        return Ok(Expr::Field(if name.is_empty() { "_msg".to_owned() } else { name }));
    }
    let s = lex.next_compound_math_token().map_err(|e| format!("cannot parse number: {e}"))?;
    if parse_math_number(&s).is_nan() {
        return Err(format!("cannot parse number from {}", quote(&s)));
    }
    Ok(Expr::Number(s))
}

fn parse_func(lex: &mut Lexer, (name, min, max): (&'static str, usize, usize)) -> Result<Expr> {
    let quoted = if max == 0 { format!("'{name}'") } else { quote(name) };
    let args = parse_args(lex).map_err(|e| format!("cannot parse args for {quoted} function: {e}"))?;
    let n = args.len();
    if max > 0 && n == 0 {
        return Err(format!("{quoted} function needs at least one org"));
    }
    let expr = Expr::Func { name, args };
    if (min..=max).contains(&n) {
        return Ok(expr);
    }
    Err(match name {
        "now" | "rand" => format!("'{name}' function must have no args; got {n} args"),
        "abs" | "exp" | "ln" => format!("'{name}' function accepts only one arg; got {n} args: [{expr}]"),
        "max" | "min" => format!("'{name}' function needs at least 2 args; got {n} args: [{expr}]"),
        "round" => format!("'{name}' function needs 1 or 2 args; got {n} args: [{expr}]"),
        _ => format!("'{name}' function needs one arg; got {n} args: [{expr}]"),
    })
}

fn parse_args(lex: &mut Lexer) -> Result<Vec<Expr>> {
    if !lex.skip(&["("]) {
        return Err("missing '('".to_owned());
    }
    let mut args = Vec::new();
    while !lex.skip(&[")"]) {
        let arg = parse_expr(lex)?;
        if !lex.is_keyword(&[")"]) && !lex.skip(&[","]) {
            return Err(format!("unexpected token after [{arg}]: {}; want ',' or ')'", quote(&lex.token)));
        }
        args.push(arg);
    }
    Ok(args)
}
