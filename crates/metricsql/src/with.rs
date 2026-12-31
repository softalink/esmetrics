//! Expansion of `WITH` templates (`parser.go`).
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use anyhow::{Result, anyhow};

use crate::ast::{AggrFuncExpr, BinaryOpExpr, DurationExpr, Expr, FuncExpr, ModifierExpr, NumberExpr};
use crate::ast::{ParensExpr, RollupExpr, StringExpr, WithArgExpr};
use crate::gostr::{quote, to_runes, unquote};
use crate::lexer::is_string_prefix;
use crate::metric_expr::MetricExpr;
use crate::parser::{Parser, depth_limit, too_deep};
use crate::with_metric::expand_metric_expr;

/// The templates in scope. Later entries override earlier ones.
pub(crate) type Templates = [Arc<WithArgExpr>];

const DEFAULT_TEMPLATES: [&str; 4] = [
    // ru - resource utilization
    "ru(freev, maxv) = clamp_min(maxv - clamp_min(freev, 0), 0) / clamp_min(maxv, 0) * 100",
    // ttf - time to fuckup
    "ttf(freev) = smooth_exponential(
        clamp_max(clamp_max(-freev, 0) / clamp_max(deriv_fast(freev), 0), 365*24*3600),
        clamp_max(step()/300, 1)
    )",
    "range_median(q) = range_quantile(0.5, q)",
    r#"alias(q, name) = label_set(q, "__name__", name)"#,
];

pub(crate) fn default_with_arg_exprs() -> &'static Templates {
    static TEMPLATES: LazyLock<Vec<Arc<WithArgExpr>>> = LazyLock::new(|| {
        DEFAULT_TEMPLATES
            .iter()
            .map(|s| {
                let mut p = Parser::new(s);
                match p.lex.next().and_then(|()| p.parse_with_arg_expr()) {
                    Ok(wa) => Arc::new(wa),
                    Err(err) => esm_runtime::panicf!("BUG: cannot parse {s:?}: {err}"),
                }
            })
            .collect()
    });
    &TEMPLATES
}

pub(crate) fn check_duplicate_with_arg_names(was: &Templates) -> Result<()> {
    let mut seen: HashMap<&str, &WithArgExpr> = HashMap::with_capacity(was.len());
    for wa in was {
        if let Some(old) = seen.insert(&wa.name, wa) {
            let (mut new, mut prev) = (String::new(), String::new());
            wa.append_string(&mut new);
            old.append_string(&mut prev);
            return Err(anyhow!("duplicate `with` arg name for: {new}; previous one: {prev}"));
        }
    }
    Ok(())
}

fn get_with_arg_expr<'a>(was: &'a Templates, name: &str) -> Option<&'a Arc<WithArgExpr>> {
    // Scan wes backwards, since certain expressions may override
    // previously defined expressions
    was.iter().rev().find(|wa| wa.name == name)
}

/// The maximum number of nodes visited while expanding one query.
const MAX_EXPANDED_NODES: usize = 1 << 20;

/// Expands `WITH` templates.
///
/// Templates can grow the tree exponentially, so both the depth and the amount of work are limited.
pub(crate) struct Expander {
    depth: usize,
    budget: usize,
}

impl Expander {
    pub(crate) fn new() -> Self {
        Self { depth: 0, budget: MAX_EXPANDED_NODES }
    }

    pub(crate) fn get<'a>(&self, was: &'a Templates, name: &str) -> Option<&'a Arc<WithArgExpr>> {
        get_with_arg_expr(was, name)
    }

    pub(crate) fn expand(&mut self, was: &Templates, e: &Expr) -> Result<Expr> {
        if self.depth >= depth_limit() {
            return Err(too_deep());
        }
        self.budget =
            self.budget.checked_sub(1).ok_or_else(|| anyhow!("too big expression after expanding WITH templates"))?;
        self.depth += 1;
        let result = self.expand_node(was, e);
        self.depth -= 1;
        result
    }

    fn expand_node(&mut self, was: &Templates, e: &Expr) -> Result<Expr> {
        match e {
            Expr::BinaryOp(t) => self.expand_binary_op(was, t),
            Expr::Func(t) => {
                let args = self.expand_args(was, &t.args)?;
                if let Some(wa) = get_with_arg_expr(was, &t.name) {
                    return self.expand_template(was, wa, Some(args));
                }
                let fe = FuncExpr { name: t.name.clone(), args, keep_metric_names: t.keep_metric_names };
                Ok(Expr::Func(fe))
            }
            Expr::AggrFunc(t) => {
                let args = self.expand_args(was, &t.args)?;
                if let Some(wa) = get_with_arg_expr(was, &t.name) {
                    return self.expand_template(was, wa, Some(args));
                }
                let modifier =
                    ModifierExpr { op: t.modifier.op.clone(), args: expand_modifier_args(was, &t.modifier.args)? };
                Ok(Expr::AggrFunc(AggrFuncExpr { name: t.name.clone(), args, modifier, limit: t.limit }))
            }
            Expr::Parens(t) => Ok(Expr::Parens(ParensExpr(self.expand_args(was, &t.0)?))),
            Expr::String(t) => self.expand_string(was, t).map(Expr::String),
            Expr::Rollup(t) => {
                let mut re = RollupExpr::new(self.expand(was, &t.expr)?);
                re.inherit_step = t.inherit_step;
                re.window = self.expand_rollup_duration(was, &re.expr, t.window.as_ref(), "cannot parse window for")?;
                re.step = self.expand_rollup_duration(was, &re.expr, t.step.as_ref(), "cannot parse step in")?;
                re.offset = self.expand_rollup_duration(was, &re.expr, t.offset.as_ref(), "cannot parse offset in")?;
                if let Some(at) = &t.at {
                    re.at = Some(Box::new(self.expand(was, at)?));
                }
                Ok(Expr::Rollup(re))
            }
            Expr::With(t) => {
                let was_new: Vec<_> = was.iter().chain(&t.was).cloned().collect();
                self.expand(&was_new, &t.expr)
            }
            Expr::Metric(t) => expand_metric_expr(self, was, t),
            Expr::Number(_) | Expr::Duration(_) => Ok(e.clone()),
        }
    }

    fn expand_binary_op(&mut self, was: &Templates, t: &BinaryOpExpr) -> Result<Expr> {
        let left = self.expand(was, &t.left)?;
        let right = self.expand(was, &t.right)?;
        let group_modifier_args = expand_modifier_args(was, &t.group_modifier.args)?;
        let join_modifier_args = expand_modifier_args(was, &t.join_modifier.args)?;
        let join_modifier_prefix = match &t.join_modifier_prefix {
            None => None,
            Some(prefix) => Some(self.expand_string(was, prefix)?),
        };
        if t.op == "+"
            && let (Expr::String(l), Expr::String(r)) = (&left, &right)
        {
            return Ok(Expr::String(StringExpr::new([l.s.as_slice(), &r.s].concat())));
        }
        let number = || Expr::Number(NumberExpr::new(0.0));
        let mut be = BinaryOpExpr::new(t.op.clone(), number(), number());
        *be.left = left;
        *be.right = right;
        be.bool_modifier = t.bool_modifier;
        be.keep_metric_names = t.keep_metric_names;
        be.fill_left.clone_from(&t.fill_left);
        be.fill_right.clone_from(&t.fill_right);
        be.group_modifier = ModifierExpr { op: t.group_modifier.op.clone(), args: group_modifier_args };
        be.join_modifier = ModifierExpr { op: t.join_modifier.op.clone(), args: join_modifier_args };
        be.join_modifier_prefix = join_modifier_prefix;
        Ok(Expr::Parens(ParensExpr(vec![Expr::BinaryOp(be)])))
    }

    fn expand_args(&mut self, was: &Templates, args: &[Expr]) -> Result<Vec<Expr>> {
        args.iter().map(|arg| self.expand(was, arg)).collect()
    }

    pub(crate) fn expand_string(&mut self, was: &Templates, t: &StringExpr) -> Result<StringExpr> {
        if !t.s.is_empty() {
            // Already expanded.
            return Ok(t.clone());
        }
        let mut b = Vec::new();
        for token in &t.tokens {
            if is_string_prefix(token) {
                b.extend(extract_string_value(token)?);
                continue;
            }
            let Some(wa) = get_with_arg_expr(was, token) else {
                return Err(anyhow!("missing {} value inside StringExpr", quote(token)));
            };
            match self.expand_template(was, wa, None)? {
                Expr::String(se) if se.tokens.is_empty() => b.extend_from_slice(&se.s),
                other => {
                    let got = quote(&other.to_string());
                    return Err(anyhow!("{} must be string expression; got {got}", quote(token)));
                }
            }
            if b.len() > MAX_EXPANDED_NODES {
                return Err(anyhow!("too big string after expanding WITH templates"));
            }
        }
        Ok(StringExpr::new(b))
    }

    fn expand_rollup_duration(
        &mut self,
        was: &Templates,
        expr: &Expr,
        d: Option<&DurationExpr>,
        context: &str,
    ) -> Result<Option<DurationExpr>> {
        let Some(d) = d else {
            return Ok(None);
        };
        if !d.needs_parsing {
            return Ok(Some(d.clone()));
        }
        self.expand_duration(was, d).map(Some).map_err(|err| anyhow!("{context} {expr}: {err}"))
    }

    fn expand_duration(&mut self, was: &Templates, d: &DurationExpr) -> Result<DurationExpr> {
        let Some(wa) = get_with_arg_expr(was, &d.s) else {
            return Err(anyhow!("cannot find WITH template for {}", quote(&d.s)));
        };
        match self.expand_template(was, wa, Some(Vec::new()))? {
            Expr::Duration(t) if !t.needs_parsing => Ok(t),
            // Convert number of seconds to DurationExpr
            Expr::Number(t) => DurationExpr::new(&t.s),
            e => Err(anyhow!("unexpected value for WITH template {}; got {e}; want duration", quote(&d.s))),
        }
    }

    /// Expands the body of the template `wa`.
    ///
    /// `args` is `None` if the template is referenced by name only.
    pub(crate) fn expand_template(
        &mut self,
        was: &Templates,
        wa: &Arc<WithArgExpr>,
        args: Option<Vec<Expr>>,
    ) -> Result<Expr> {
        let args_len = args.as_ref().map_or(0, Vec::len);
        if wa.args.len() != args_len {
            if args.is_none() {
                // This case is possible if metric name clashes with one of the WITH template name.
                //
                // In this case just return MetricExpr with the wa.name name.
                return Ok(Expr::Metric(MetricExpr::from_name(&wa.name)));
            }
            let (name, want) = (quote(&wa.name), wa.args.len());
            return Err(anyhow!("invalid number of args for {name}; got {args_len}; want {want}"));
        }
        // Only the templates defined before wa are visible inside its body.
        let visible = was.iter().position(|other| Arc::ptr_eq(other, wa)).unwrap_or(was.len());
        let mut was_new = was[..visible].to_vec();
        for (name, expr) in wa.args.iter().zip(args.into_iter().flatten()) {
            was_new.push(Arc::new(WithArgExpr { name: name.clone(), args: Vec::new(), expr }));
        }
        self.expand(&was_new, &wa.expr)
    }
}

fn expand_modifier_args(was: &Templates, args: &[String]) -> Result<Vec<String>> {
    let mut dst: Vec<String> = Vec::with_capacity(args.len());
    // Go formats the []string with %s.
    let cannot_use = |e: &Expr, arg: &str| {
        anyhow!("cannot use {} instead of {} in [{}]", quote(&e.to_string()), quote(arg), args.join(" "))
    };
    for arg in args {
        // Template funcs cannot be used inside modifier list, so they are left as is.
        let Some(wa) = get_with_arg_expr(was, arg).filter(|wa| wa.args.is_empty()) else {
            dst.push(arg.clone());
            continue;
        };
        match &wa.expr {
            Expr::Metric(me) if me.is_only_metric_name() => dst.push(to_runes(me.metric_name()).into_owned()),
            Expr::Parens(pe) => {
                for p_arg in &pe.0 {
                    match p_arg {
                        Expr::Metric(me) if me.is_only_metric_name() => {
                            dst.push(to_runes(me.metric_name()).into_owned())
                        }
                        _ => return Err(cannot_use(&wa.expr, arg)),
                    }
                }
            }
            _ => return Err(cannot_use(&wa.expr, arg)),
        }
    }

    // Remove duplicate args from dst
    let mut seen = HashSet::with_capacity(dst.len());
    dst.retain(|arg| seen.insert(arg.clone()));
    Ok(dst)
}

pub(crate) fn extract_string_value(token: &str) -> Result<Vec<u8>> {
    if !is_string_prefix(token) {
        return Err(anyhow!("StringExpr must contain only string literals; got {}", quote(token)));
    }

    // See https://prometheus.io/docs/prometheus/latest/querying/basics/#string-literals
    let double_quoted;
    let mut token = token;
    if let Some(rest) = token.strip_prefix('\'') {
        let Some(inner) = rest.strip_suffix('\'') else {
            return Err(anyhow!("string literal contains unexpected trailing char; got {}", quote(token)));
        };
        double_quoted = format!("\"{}\"", inner.replace("\\'", "'").replace('"', "\\\""));
        token = &double_quoted;
    }
    unquote(token).map_err(|err| anyhow!("cannot parse string literal {}: {err}", quote(token)))
}
