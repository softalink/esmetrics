//! Parsing of series selectors, lookbehind windows and modifiers of rollups (`parser.go`).
use anyhow::{Result, anyhow};

use crate::ast::{DurationExpr, Expr, RollupExpr, StringExpr};
use crate::duration::is_positive_duration;
use crate::gostr::{quote, to_lower};
use crate::ident::{is_ident_prefix, unescape_ident};
use crate::lexer::is_offset;
use crate::metric_expr::{LabelFilterExpr, MetricExpr};
use crate::number::is_positive_number_prefix;
use crate::parser::Parser;

impl Parser {
    pub(crate) fn parse_metric_expr(&mut self) -> Result<MetricExpr> {
        let mut me = MetricExpr::default();
        let mut mf = None;
        if is_ident_prefix(&self.lex.token) {
            let name = quote(&unescape_ident(&self.lex.token));
            let filter = LabelFilterExpr {
                label: "__name__".to_owned(),
                value: Some(StringExpr { s: String::new(), tokens: vec![name] }),
                ..Default::default()
            };
            self.lex.next()?;
            if self.lex.token != "{" {
                me.raw_filterss.push(vec![filter]);
                return Ok(me);
            }
            mf = Some(filter);
        }
        me.raw_filterss = self.parse_label_filterss(mf.as_ref())?;
        Ok(me)
    }

    fn parse_label_filterss(&mut self, mf: Option<&LabelFilterExpr>) -> Result<Vec<Vec<LabelFilterExpr>>> {
        if self.lex.token != "{" {
            return Err(anyhow!(r#"labelFilters: unexpected token {}; want "{{""#, quote(&self.lex.token)));
        }
        self.lex.next()?;
        if self.lex.token == "}" {
            self.lex.next()?;
            return Ok(mf.map(|mf| vec![vec![mf.clone()]]).unwrap_or_default());
        }

        let mut lfess = Vec::new();
        loop {
            lfess.push(self.parse_label_filters(mf)?);
            match &*to_lower(&self.lex.token) {
                "}" => {
                    self.lex.next()?;
                    return Ok(lfess);
                }
                "or" => self.lex.next()?,
                _ => {}
            }
        }
    }

    fn parse_label_filters(&mut self, mf: Option<&LabelFilterExpr>) -> Result<Vec<LabelFilterExpr>> {
        let mut lfes: Vec<LabelFilterExpr> = mf.cloned().into_iter().collect();
        loop {
            lfes.push(self.parse_label_filter_expr()?);
            match &*to_lower(&self.lex.token) {
                "," => {
                    self.lex.next()?;
                    if self.lex.token == "}" {
                        return Ok(lfes);
                    }
                }
                "or" | "}" => return Ok(lfes),
                _ => {
                    return Err(anyhow!(
                        r#"labelFilters: unexpected token {}; want ",", "or", "}}""#,
                        quote(&self.lex.token)
                    ));
                }
            }
        }
    }

    fn parse_label_filter_expr(&mut self) -> Result<LabelFilterExpr> {
        // quoted string could be a metric name: {"metric_name"}
        let is_quoted = self.strip_quotes();
        if !is_quoted && !is_ident_prefix(&self.lex.token) {
            return Err(anyhow!(r#"labelFilterExpr: unexpected token {}; want "ident""#, quote(&self.lex.token)));
        }

        let mut lfe = LabelFilterExpr { label: unescape_ident(&self.lex.token).into_owned(), ..Default::default() };
        self.lex.next()?;

        match &*to_lower(&self.lex.token) {
            "=" => {}
            "!=" => lfe.is_negative = true,
            "=~" => lfe.is_regexp = true,
            "!~" => {
                lfe.is_negative = true;
                lfe.is_regexp = true;
            }
            "," | "}" | "or" => {
                // Incomplete label filter 'lf' in the following forms:
                //
                //   - {lf}
                //   - {lf,other="filter"}
                //   - {lf or other="filter"}
                //
                // It must be substituted by complete label filter during WITH template expand.
                // A quoted label name without a value may also be the metric name, as per Prometheus 3.0:
                // https://github.com/prometheus/proposals/blob/main/proposals/2023-08-21-utf8.md
                lfe.is_possible_metric_name = is_quoted;
                return Ok(lfe);
            }
            _ => {
                return Err(anyhow!(
                    r#"labelFilterExpr: unexpected token {}; want "=", "!=", "=~", "!~", ",", "or", "}}""#,
                    quote(&self.lex.token)
                ));
            }
        }

        self.lex.next()?;
        lfe.value = Some(self.parse_string_expr()?);
        Ok(lfe)
    }

    fn parse_window_and_step(&mut self, re: &mut RollupExpr) -> Result<()> {
        if self.lex.token != "[" {
            return Err(anyhow!(r#"windowAndStep: unexpected token {}; want "[""#, quote(&self.lex.token)));
        }
        self.lex.next()?;
        if !self.lex.token.starts_with(':') {
            if self.lex.token == "$__interval" {
                // Skip $__interval, since it must be treated as missing lookbehind window,
                // e.g. rate(m[$__interval]) must be equivalent to rate(m).
                // In this case VictoriaMetrics automatically adjusts the lookbehind window
                // to the interval between samples.
                self.lex.next()?;
            } else {
                re.window = Some(self.parse_positive_duration()?);
            }
        }
        if self.lex.token.starts_with(':') {
            // Parse step
            self.lex.token.remove(0);
            if self.lex.token.is_empty() {
                self.lex.next()?;
                if self.lex.token == "]" {
                    re.inherit_step = true;
                }
            }
            if self.lex.token != "]" {
                re.step = Some(self.parse_positive_duration()?);
            }
        }
        if self.lex.token != "]" {
            return Err(anyhow!(r#"windowAndStep: unexpected token {}; want "]""#, quote(&self.lex.token)));
        }
        self.lex.next()
    }

    fn parse_at_expr(&mut self) -> Result<Expr> {
        if self.lex.token != "@" {
            return Err(anyhow!(r#"unexpected token {}; want "@""#, quote(&self.lex.token)));
        }
        self.lex.next()?;
        self.parse_single_expr_without_rollup_suffix().map_err(|err| anyhow!("cannot parse `@` expresion: {err}"))
    }

    fn parse_offset(&mut self) -> Result<DurationExpr> {
        if !is_offset(&self.lex.token) {
            return Err(anyhow!(r#"offset: unexpected token {}; want "offset""#, quote(&self.lex.token)));
        }
        self.lex.next()?;
        self.parse_duration()
    }

    fn parse_duration(&mut self) -> Result<DurationExpr> {
        let is_negative = self.lex.token == "-";
        if is_negative {
            self.lex.next()?;
        }
        let mut de = self.parse_positive_duration()?;
        if is_negative {
            de.s.insert(0, '-');
        }
        Ok(de)
    }

    pub(crate) fn parse_positive_duration(&mut self) -> Result<DurationExpr> {
        let mut s = self.lex.token.clone();
        if is_ident_prefix(&s) {
            if let Some(n) = s.find(':') {
                let tail = s.split_off(n);
                self.lex.push_back(s.clone(), &tail);
            }
            self.lex.next()?;
            return Ok(DurationExpr { s, needs_parsing: true });
        }
        if is_positive_duration(&s) {
            self.lex.next()?;
        } else {
            if !is_positive_number_prefix(&s) {
                return Err(anyhow!("duration: unexpected token {}; want valid duration", quote(&s)));
            }
            // Verify the duration in seconds without explicit suffix.
            self.parse_positive_number_expr().map_err(|err| anyhow!("duration: parse error: {err}"))?;
        }
        // Verify duration value.
        if s == "$__interval" {
            "1i".clone_into(&mut s);
        }
        DurationExpr::new(&s)
    }

    pub(crate) fn parse_rollup_expr(&mut self, arg: Expr) -> Result<RollupExpr> {
        let mut re = RollupExpr::new(arg);
        if self.lex.token == "[" {
            self.parse_window_and_step(&mut re)?;
            if !is_offset(&self.lex.token) && self.lex.token != "@" {
                return Ok(re);
            }
        }
        if self.lex.token == "@" {
            re.at = Some(Box::new(self.parse_at_expr()?));
        }
        if is_offset(&self.lex.token) {
            re.offset = Some(self.parse_offset()?);
        }
        if self.lex.token == "@" {
            if re.at.is_some() {
                return Err(anyhow!("duplicate `@` token"));
            }
            re.at = Some(Box::new(self.parse_at_expr()?));
        }
        Ok(re)
    }
}
