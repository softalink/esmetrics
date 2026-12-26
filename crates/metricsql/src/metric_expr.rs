//! Series selectors (`parser.go`).
use anyhow::{Result, anyhow};

use crate::ast::StringExpr;
use crate::gostr::{append_quote_bytes, quote_bytes, to_runes};
use crate::ident::{
    append_escaped_ident, append_quoted_ident, has_escaped_chars, if_escaped_chars_append_quoted_ident,
};
use crate::regexp_cache::compile_regexp_anchored;
use crate::with::extract_string_value;

/// MetricsQL label filter like `foo="bar"`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct LabelFilter {
    /// Label name of the filter. Function args such as `label_set(q, "\xff", "v")` can put any
    /// bytes here.
    pub label: Vec<u8>,

    /// Unquoted value of the filter. It may hold any bytes, unless the filter is a regexp.
    pub value: Vec<u8>,

    /// Whether the filter is negative, i.e. `!=` or `!~`.
    pub is_negative: bool,

    /// Whether the filter is a regexp, i.e. `=~` or `!~`.
    pub is_regexp: bool,
}

impl LabelFilter {
    /// Appends string representation of the filter to `dst`.
    pub fn append_string(&self, dst: &mut String) {
        append_escaped_ident(dst, &to_runes(&self.label));
        append_label_filter_op(dst, self.is_negative, self.is_regexp);
        append_quote_bytes(dst, &self.value);
    }

    pub(crate) fn is_metric_name_filter(&self) -> bool {
        self.label == b"__name__" && !self.is_negative && !self.is_regexp
    }
}

fn append_label_filter_op(dst: &mut String, is_negative: bool, is_regexp: bool) {
    dst.push_str(match (is_negative, is_regexp) {
        (true, true) => "!~",
        (true, false) => "!=",
        (false, true) => "=~",
        (false, false) => "=",
    });
}

/// `foo <op> "bar"` before `WITH` templates are expanded.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct LabelFilterExpr {
    /// Either the label name or the `WITH` template reference.
    pub(crate) label: String,

    /// `None` if `label` is an unexpanded `WITH` template reference.
    pub(crate) value: Option<StringExpr>,

    pub(crate) is_regexp: bool,
    pub(crate) is_negative: bool,
    pub(crate) is_possible_metric_name: bool,
}

impl LabelFilterExpr {
    pub(crate) fn append_string(&self, dst: &mut String) {
        if_escaped_chars_append_quoted_ident(dst, &self.label);
        let Some(value) = &self.value else {
            return;
        };
        append_label_filter_op(dst, self.is_negative, self.is_regexp);
        value.append_string(dst);
    }

    /// Converts an already expanded filter with the given value.
    pub(crate) fn to_label_filter(&self, value: Vec<u8>) -> Result<LabelFilter> {
        let label = self.label.clone().into_bytes();
        let lf = LabelFilter { label, value, is_negative: self.is_negative, is_regexp: self.is_regexp };
        // Verify regexp.
        if lf.is_regexp
            && let Err(err) = check_regexp(&lf.value)
        {
            return Err(anyhow!("invalid regexp in {}={}: {err}", self.label, quote_bytes(&lf.value)));
        }
        Ok(lf)
    }
}

/// Verifies that `re` compiles when anchored. Go rejects patterns which aren't valid UTF-8.
fn check_regexp(re: &[u8]) -> Result<()> {
    match std::str::from_utf8(re) {
        Ok(re) => compile_regexp_anchored(re).map(drop),
        Err(err) => {
            let rest = to_runes(&re[err.valid_up_to()..]);
            Err(anyhow!("error parsing regexp: invalid UTF-8: `{rest})$`"))
        }
    }
}

/// Series selector with optional filters, i.e. `foo{...}`.
///
/// Curly braces may contain or-delimited list of filters. For example:
///
/// ```text
/// x{job="foo",instance="bar" or job="x",instance="baz"}
/// ```
///
/// In this case the filter returns all the series, which match at least one of the filter groups.
/// This allows using or-delimited list of filters inside rollup functions, e.g.
/// `rate(x{job="foo",instance="bar" or job="x",instance="baz"}[5m])`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MetricExpr {
    /// Or-delimited groups of label filters from curly braces.
    /// Filter for metric name (aka `__name__` label) must go first in every group.
    pub label_filterss: Vec<Vec<LabelFilter>>,

    /// Non-expanded filter groups. They are expanded into `label_filterss` with the `WITH` templates.
    pub(crate) raw_filterss: Vec<Vec<LabelFilterExpr>>,
}

impl MetricExpr {
    pub fn new(label_filterss: Vec<Vec<LabelFilter>>) -> Self {
        Self { label_filterss, raw_filterss: Vec::new() }
    }

    /// Returns `metric_name` selector.
    pub(crate) fn from_name(name: &str) -> Self {
        Self::new(vec![vec![metric_name_filter(name)]])
    }

    /// Returns true if the selector equals to `{}`.
    pub fn is_empty(&self) -> bool {
        self.label_filterss.is_empty()
    }

    pub(crate) fn is_only_metric_name(&self) -> bool {
        !self.metric_name().is_empty() && self.label_filterss.iter().all(|lfs| lfs.len() <= 1)
    }

    /// Returns the metric name common to all the or-delimited groups, or `""`.
    pub(crate) fn metric_name(&self) -> &[u8] {
        let name_of = |lfs: &[LabelFilter]| match lfs.first() {
            Some(lf) if lf.is_metric_name_filter() => Some(lf.value.clone()),
            _ => None,
        };
        let Some(first) = self.label_filterss.first().and_then(|lfs| lfs.first()) else {
            return b"";
        };
        let same = self.label_filterss.iter().all(|lfs| name_of(lfs).as_ref() == Some(&first.value));
        if first.is_metric_name_filter() && same { &first.value } else { b"" }
    }

    /// Appends string representation of the selector to `dst`.
    pub fn append_string(&self, dst: &mut String) {
        if !self.raw_filterss.is_empty() {
            append_raw_filterss(dst, &self.raw_filterss);
            return;
        }
        let lfss = &self.label_filterss;
        if lfss.is_empty() {
            dst.push_str("{}");
            return;
        }
        let metric_name = to_runes(self.metric_name());
        let offset = usize::from(!metric_name.is_empty());
        if offset > 0 {
            append_escaped_ident(dst, &metric_name);
        }
        if self.is_only_metric_name() {
            return;
        }
        dst.push('{');
        for (i, lfs) in lfss.iter().enumerate() {
            let lfs = lfs.get(offset..).unwrap_or_default();
            if lfs.is_empty() {
                continue;
            }
            for (j, lf) in lfs.iter().enumerate() {
                if j > 0 {
                    dst.push(',');
                }
                lf.append_string(dst);
            }
            if lfss.get(i + 1).is_some_and(|next| next.len() > offset) {
                dst.push_str(" or ");
            }
        }
        dst.push('}');
    }
}

pub(crate) fn metric_name_filter(name: impl Into<Vec<u8>>) -> LabelFilter {
    LabelFilter { label: b"__name__".to_vec(), value: name.into(), ..Default::default() }
}

fn append_raw_filterss(dst: &mut String, lfss: &[Vec<LabelFilterExpr>]) {
    let name = raw_metric_name(lfss);
    let metric_name = to_runes(&name);
    let has_escaped = has_escaped_chars(&metric_name);
    let mut offset = 0;
    if !metric_name.is_empty() {
        offset = 1;
        if has_escaped {
            dst.push('{');
            append_quoted_ident(dst, &metric_name);
        } else {
            append_escaped_ident(dst, &metric_name);
        }
    }
    if is_only_raw_metric_name(lfss) {
        if has_escaped {
            dst.push('}');
        }
        return;
    }
    dst.push_str(if has_escaped { ", " } else { "{" });
    for (i, lfs) in lfss.iter().enumerate() {
        let lfs = lfs.get(offset..).unwrap_or_default();
        if lfs.is_empty() {
            continue;
        }
        append_label_filter_exprs(dst, lfs);
        if lfss.get(i + 1).is_some_and(|next| next.len() > offset) {
            dst.push_str(" or ");
        }
    }
    dst.push('}');
}

pub(crate) fn append_label_filter_exprs(dst: &mut String, lfs: &[LabelFilterExpr]) {
    for (i, lf) in lfs.iter().enumerate() {
        if i > 0 {
            dst.push(',');
        }
        lf.append_string(dst);
    }
}

pub(crate) fn is_only_raw_metric_name(lfss: &[Vec<LabelFilterExpr>]) -> bool {
    !raw_metric_name(lfss).is_empty() && lfss.iter().all(|lfs| lfs.len() <= 1)
}

/// Returns the metric name common to all the unexpanded filter groups, or `""`.
pub(crate) fn raw_metric_name(lfss: &[Vec<LabelFilterExpr>]) -> Vec<u8> {
    let Some((first, rest)) = lfss.split_first() else {
        return Vec::new();
    };
    let name = group_metric_name(first);
    if !name.is_empty() && rest.iter().all(|lfs| group_metric_name(lfs) == name) { name } else { Vec::new() }
}

fn group_metric_name(lfs: &[LabelFilterExpr]) -> Vec<u8> {
    let Some(lf) = lfs.first() else {
        return Vec::new();
    };
    if lf.label == "__name__"
        && !lf.is_regexp
        && !lf.is_negative
        && let Some([token]) = lf.value.as_ref().map(|v| v.tokens.as_slice())
        // Go panics here if the token isn't a valid literal, e.g. in `{__name__=foo}`.
        && let Ok(name) = extract_string_value(token)
    {
        return name;
    }
    if lf.is_possible_metric_name { lf.label.clone().into_bytes() } else { Vec::new() }
}
