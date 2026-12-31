//! The expression tree (`parser.go`).
use std::sync::Arc;

use crate::ast_append::append_string_arg_list;
use crate::duration::duration_value;
use crate::gostr::{append_float, append_quote_bytes, quote};
use crate::metric_expr::MetricExpr;

/// Any MetricsQL expression.
#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Number(NumberExpr),
    String(StringExpr),
    Duration(DurationExpr),
    Metric(MetricExpr),
    Rollup(RollupExpr),
    Func(FuncExpr),
    AggrFunc(AggrFuncExpr),
    BinaryOp(BinaryOpExpr),
    /// `(...)`. Never present in the result of [`crate::parse`].
    Parens(ParensExpr),
    /// `WITH (...) expr`. Never present in the result of [`crate::parse`].
    With(WithExpr),
}

impl Expr {
    /// Appends string representation of the expression to `dst`.
    pub fn append_string(&self, dst: &mut String) {
        match self {
            Self::Number(e) => e.append_string(dst),
            Self::String(e) => e.append_string(dst),
            Self::Duration(e) => e.append_string(dst),
            Self::Metric(e) => e.append_string(dst),
            Self::Rollup(e) => e.append_string(dst),
            Self::Func(e) => e.append_string(dst),
            Self::AggrFunc(e) => e.append_string(dst),
            Self::BinaryOp(e) => e.append_string(dst),
            Self::Parens(e) => e.append_string(dst),
            Self::With(e) => e.append_string(dst),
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

macro_rules! into_expr {
    ($($ty:ident => $variant:ident),* $(,)?) => {$(
        impl From<$ty> for Expr {
            fn from(e: $ty) -> Self {
                Self::$variant(e)
            }
        }
    )*};
}
into_expr!(
    NumberExpr => Number,
    StringExpr => String,
    DurationExpr => Duration,
    MetricExpr => Metric,
    RollupExpr => Rollup,
    FuncExpr => Func,
    AggrFuncExpr => AggrFunc,
    BinaryOpExpr => BinaryOp,
    ParensExpr => Parens,
    WithExpr => With,
);

/// String expression.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StringExpr {
    /// The unquoted value. Like a Go string it may hold any bytes, e.g. for `"\xff"`.
    pub s: Vec<u8>,

    /// Composite string has non-empty tokens. They are converted into `s` when `WITH` templates are expanded.
    pub(crate) tokens: Vec<String>,
}

impl StringExpr {
    pub fn new(s: impl Into<Vec<u8>>) -> Self {
        Self { s: s.into(), tokens: Vec::new() }
    }

    /// Appends string representation of the expression to `dst`.
    pub fn append_string(&self, dst: &mut String) {
        if self.tokens.is_empty() {
            append_quote_bytes(dst, &self.s);
            return;
        }
        for (i, token) in self.tokens.iter().enumerate() {
            if i > 0 {
                dst.push('+');
            }
            dst.push_str(token);
        }
    }
}

/// Number expression.
#[derive(Clone, Debug, Default)]
pub struct NumberExpr {
    /// The parsed number, i.e. `1.23`, `-234`, etc.
    pub n: f64,

    /// The original string representation of `n`.
    pub(crate) s: String,
}

impl PartialEq for NumberExpr {
    /// Compares the bits of `n`, so that NaN constants are equal to themselves.
    fn eq(&self, other: &Self) -> bool {
        self.n.to_bits() == other.n.to_bits() && self.s == other.s
    }
}

impl NumberExpr {
    pub fn new(n: f64) -> Self {
        Self { n, s: String::new() }
    }

    /// Appends string representation of the expression to `dst`.
    pub fn append_string(&self, dst: &mut String) {
        if self.s.is_empty() {
            append_float(dst, self.n);
        } else {
            dst.push_str(&self.s);
        }
    }
}

/// Duration.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DurationExpr {
    /// String representation of the duration. It is valid unless `needs_parsing` is set.
    pub(crate) s: String,

    /// Set if `s` is a `WITH` template reference, which isn't expanded yet.
    pub(crate) needs_parsing: bool,
}

impl DurationExpr {
    /// Returns the duration for a string such as `5m`, `1h30m`, `10` (seconds) or `2i` (steps).
    pub fn new(s: &str) -> anyhow::Result<Self> {
        if let Err(err) = duration_value(s, 0) {
            return Err(anyhow::anyhow!("cannot parse duration {}: {err}", quote(s)));
        }
        Ok(Self { s: s.to_owned(), needs_parsing: false })
    }

    /// Appends string representation of the duration to `dst`.
    pub fn append_string(&self, dst: &mut String) {
        dst.push_str(&self.s);
    }

    /// Returns non-negative duration in milliseconds.
    ///
    /// Error is returned if the duration is negative.
    pub fn non_negative_duration(&self, step: i64) -> anyhow::Result<i64> {
        let d = self.duration(step);
        if d < 0 {
            return Err(anyhow::anyhow!("unexpected negative duration {d}ms"));
        }
        Ok(d)
    }

    /// Returns the duration in milliseconds.
    ///
    /// # Panics
    ///
    /// On durations referring to unexpanded `WITH` templates, which [`crate::parse`] never returns.
    pub fn duration(&self, step: i64) -> i64 {
        // Go returns 0 for a nil expression; an empty one stands for it here.
        if self.s.is_empty() && !self.needs_parsing {
            return 0;
        }
        assert!(!self.needs_parsing, "BUG: duration {:?} must be already parsed", self.s);
        match duration_value(&self.s, step) {
            Ok(d) => d,
            Err(err) => esm_runtime::panicf!("BUG: cannot parse duration {:?}: {err}", self.s),
        }
    }
}

/// `(...)`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParensExpr(pub(crate) Vec<Expr>);

impl ParensExpr {
    /// Appends string representation of the expression to `dst`.
    pub fn append_string(&self, dst: &mut String) {
        append_string_arg_list(dst, &self.0);
    }
}

/// Binary operation.
#[derive(Clone, Debug, PartialEq)]
pub struct BinaryOpExpr {
    /// The operation itself, i.e. `+`, `-`, `*`, etc.
    pub op: String,

    /// Whether `bool` modifier is present. For example, `foo >bool bar`.
    pub bool_modifier: bool,

    /// Modifier such as `on` or `ignoring`.
    pub group_modifier: ModifierExpr,

    /// Modifier such as `group_left` or `group_right`.
    pub join_modifier: ModifierExpr,

    /// Optional prefix to add to labels specified inside `group_left()` or `group_right()` lists.
    ///
    /// The syntax is `group_left(foo,bar) prefix "abc"`
    pub join_modifier_prefix: Option<StringExpr>,

    /// Whether the operation should keep metric names.
    pub keep_metric_names: bool,

    /// The fill value of `fill_left()` or `fill()`.
    ///
    /// `fill()` is told apart from `fill_left() fill_right()` by both sides sharing one [`Arc`].
    pub fill_left: Option<Arc<NumberExpr>>,

    /// The fill value of `fill_right()` or `fill()`.
    pub fill_right: Option<Arc<NumberExpr>>,

    /// Left arg of the `left op right` expression.
    pub left: Box<Expr>,

    /// Right arg of the `left op right` expression.
    pub right: Box<Expr>,
}

impl BinaryOpExpr {
    pub fn new(op: impl Into<String>, left: Expr, right: Expr) -> Self {
        Self {
            op: op.into(),
            bool_modifier: false,
            group_modifier: ModifierExpr::default(),
            join_modifier: ModifierExpr::default(),
            join_modifier_prefix: None,
            keep_metric_names: false,
            fill_left: None,
            fill_right: None,
            left: Box::new(left),
            right: Box::new(right),
        }
    }
}

/// MetricsQL modifier such as `<op> (...)`
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModifierExpr {
    /// Modifier operation. It is empty if there is no modifier.
    pub op: String,

    /// Modifier args from parens.
    pub args: Vec<String>,
}

/// Function such as `foo(...)`
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FuncExpr {
    /// Function name.
    pub name: String,

    /// Function args.
    pub args: Vec<Expr>,

    /// Whether the function should keep metric names.
    pub keep_metric_names: bool,
}

/// Aggregate function such as `sum(...) by (...)`
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AggrFuncExpr {
    /// The function name in lower case.
    pub name: String,

    /// The function args.
    pub args: Vec<Expr>,

    /// Optional modifier such as `by (...)` or `without (...)`.
    pub modifier: ModifierExpr,

    /// Optional limit for the number of output time series, 0 if unset. This is MetricsQL extension.
    ///
    /// Example: `sum(...) by (...) limit 10` would return maximum 10 time series.
    pub limit: i64,
}

/// MetricsQL expression, which contains at least `offset` or `[...]` part.
#[derive(Clone, Debug, PartialEq)]
pub struct RollupExpr {
    /// The expression for the rollup. Usually it is a [`MetricExpr`], but may be arbitrary expr
    /// if subquery is used. <https://prometheus.io/blog/2019/01/28/subquery-support/>
    pub expr: Box<Expr>,

    /// Optional window from square brackets, e.g. `5m` in `http_requests_total[5m]`.
    pub window: Option<DurationExpr>,

    /// Optional value of the `offset` part, e.g. `5m` in `foobar{baz="aa"} offset 5m`.
    pub offset: Option<DurationExpr>,

    /// Optional step from square brackets, e.g. `3m` in `foobar[1h:3m]`.
    pub step: Option<DurationExpr>,

    /// If set, then `foo[1h:]` is printed the same instead of `foo[1h]`.
    pub inherit_step: bool,

    /// Optional expression after the `@` modifier, e.g. `foo @ end()` or `bar[5m] @ 12345`.
    /// See <https://prometheus.io/docs/prometheus/latest/querying/basics/#modifier>
    pub at: Option<Box<Expr>>,
}

impl RollupExpr {
    pub fn new(expr: Expr) -> Self {
        Self { expr: Box::new(expr), window: None, offset: None, step: None, inherit_step: false, at: None }
    }

    /// Returns true if this is a subquery.
    pub fn for_subquery(&self) -> bool {
        self.step.is_some() || self.inherit_step
    }
}

/// `WITH (...)` extension of MetricsQL.
#[derive(Clone, Debug, PartialEq)]
pub struct WithExpr {
    pub(crate) was: Vec<Arc<WithArgExpr>>,
    pub(crate) expr: Box<Expr>,
}

/// A single entry of a `WITH` expression.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct WithArgExpr {
    pub(crate) name: String,
    pub(crate) args: Vec<String>,
    pub(crate) expr: Expr,
}
