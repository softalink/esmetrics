//! The `if` option: a list of series selectors.
use anyhow::{Context, Result, anyhow, bail};
use esm_util::regexutil::PromRegex;
use metricsql::{Expr, LabelFilter, MetricExpr};

use super::apply::get_label_value;
use super::config::Matcher;
use crate::goyaml::{self, Node, Resolved};
use crate::prompb::Label;
use crate::promutil::json_string;
use crate::quote_bytes;

#[derive(Clone, Debug)]
enum Op {
    Eq,
    Ne,
    Re(Matcher),
    NotRe(Matcher),
}

#[derive(Clone, Debug)]
struct Filter {
    /// Empty for `__name__`.
    label: Vec<u8>,
    op: Op,
    value: Vec<u8>,
}

#[derive(Clone, Debug)]
struct Selector {
    source: String,
    filterss: Vec<Vec<Filter>>,
    metric_name: Vec<u8>,
}

/// Matches label sets against one or several series selectors.
#[derive(Clone, Debug, Default)]
pub struct IfExpression {
    selectors: Vec<Selector>,
}

fn canonical(name: &[u8]) -> &[u8] {
    if name == b"__name__" { b"" } else { name }
}

impl Filter {
    fn new(f: &LabelFilter) -> Result<Self> {
        let value = f.value.clone();
        let regex = || {
            let expr = String::from_utf8_lossy(&value);
            Matcher::new(&expr)
                .map_err(|e| anyhow!("cannot parse regexp for {}: {e:#}", String::from_utf8_lossy(&f.label)))
        };
        let op = match (f.is_negative, f.is_regexp) {
            (false, false) => Op::Eq,
            (true, false) => Op::Ne,
            (false, true) => Op::Re(regex()?),
            (true, true) => Op::NotRe(regex()?),
        };
        Ok(Self { label: canonical(&f.label).to_vec(), op, value })
    }

    fn equal_value(&self, labels: &[Label]) -> bool {
        if self.label.is_empty() {
            return labels.iter().find(|l| *l.name == *b"__name__").is_some_and(|l| *l.value == *self.value);
        }
        let mut same_name = labels.iter().filter(|l| *l.name == *self.label).peekable();
        if same_name.peek().is_none() {
            return self.value.is_empty();
        }
        same_name.any(|l| *l.value == *self.value)
    }

    fn match_regexp(&self, re: &PromRegex, labels: &[Label]) -> bool {
        let mut same_name = labels.iter().filter(|l| canonical(&l.name) == self.label).peekable();
        if same_name.peek().is_none() {
            return re.match_string("");
        }
        same_name.any(|l| re.match_string(&l.value))
    }

    fn matches(&self, labels: &[Label]) -> bool {
        match &self.op {
            Op::Eq => self.equal_value(labels),
            Op::Ne => !self.equal_value(labels),
            Op::Re(re) => self.match_regexp(re, labels),
            Op::NotRe(re) => !self.match_regexp(re, labels),
        }
    }
}

impl Selector {
    fn parse(s: &str) -> Result<Self> {
        let expr = metricsql::parse(s)?;
        let Expr::Metric(me) = &expr else {
            bail!("expecting series selector; got {}", quote_bytes(expr.to_string().as_bytes()));
        };
        Self::from_metric_expr(me, s.to_owned())
    }

    fn from_metric_expr(me: &MetricExpr, source: String) -> Result<Self> {
        let filterss: Vec<Vec<Filter>> = me
            .label_filterss
            .iter()
            .map(|fs| fs.iter().map(Filter::new).collect::<Result<_>>())
            .collect::<Result<_>>()
            .context("cannot parse series selector")?;
        let metric_name = match filterss.as_slice() {
            [filters] => filters
                .iter()
                .find(|f| f.label.is_empty() && matches!(f.op, Op::Eq) && !f.value.is_empty())
                .map(|f| f.value.clone())
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        Ok(Self { source, filterss, metric_name })
    }

    fn matches(&self, labels: &[Label]) -> bool {
        self.filterss.iter().any(|fs| fs.iter().all(|f| f.matches(labels)))
    }
}

impl IfExpression {
    /// An expression with the single selector `s`.
    pub fn parse(s: &str) -> Result<Self> {
        Ok(Self { selectors: vec![Selector::parse(s)?] })
    }

    pub fn from_metric_expr(me: &MetricExpr) -> Result<Self> {
        let source = Expr::Metric(me.clone()).to_string();
        Ok(Self { selectors: vec![Selector::from_metric_expr(me, source)?] })
    }

    /// Returns true if any of the selectors matches. An empty expression matches everything.
    pub fn matches(&self, labels: &[Label]) -> bool {
        match self.selectors.as_slice() {
            [] => true,
            [s] => s.matches(labels),
            selectors => {
                let mut metric_name = None;
                selectors.iter().any(|s| {
                    if !s.metric_name.is_empty()
                        && s.metric_name != *metric_name.get_or_insert_with(|| get_label_value(labels, b"__name__"))
                    {
                        return false;
                    }
                    s.matches(labels)
                })
            }
        }
    }

    /// The `metricName` shortcut of the first selector.
    #[cfg(test)]
    pub(super) fn metric_name(&self) -> &[u8] {
        self.selectors.first().map_or(b"", |s| &s.metric_name)
    }

    fn from_strings<'a>(items: impl Iterator<Item = Result<&'a str>>) -> Result<Self> {
        let selectors = items.map(|s| Selector::parse(s?).context("unexpected `match` item")).collect::<Result<_>>()?;
        Ok(Self { selectors })
    }

    pub fn from_json(data: &[u8]) -> Result<Self> {
        let want = "want string or an array of strings";
        match serde_json::from_slice(data)? {
            serde_json::Value::String(s) => Self::parse(&s).context("unexpected `match` option"),
            serde_json::Value::Array(a) => Self::from_strings(
                a.iter().map(|v| v.as_str().ok_or_else(|| anyhow!("unexpected `match` item type; {want}"))),
            ),
            _ => bail!("unexpected `match` type; {want}"),
        }
    }

    pub fn to_json(&self) -> String {
        match self.selectors.as_slice() {
            [] => String::new(),
            [s] => json_string(&s.source),
            selectors => {
                let items: Vec<String> = selectors.iter().map(|s| json_string(&s.source)).collect();
                format!("[{}]", items.join(","))
            }
        }
    }

    pub(crate) fn from_yaml_node(node: &Node) -> Result<Self> {
        let want = "want string or an array of strings";
        match (node, node.resolve()) {
            (_, Some(Resolved::Str(s))) => Self::parse(s).context("unexpected `match` option"),
            (Node::Seq(items), _) => Self::from_strings(items.iter().map(|v| match v.resolve() {
                Some(Resolved::Str(s)) => Ok(s),
                _ => Err(anyhow!("unexpected `match` item type; {want}")),
            })),
            _ => bail!("unexpected `match` type; {want}"),
        }
    }

    pub fn from_yaml(data: &[u8]) -> Result<Self> {
        Self::from_yaml_node(&goyaml::parse(data)?)
    }

    /// The YAML value following `key:` indented by `indent`.
    pub(super) fn yaml_value(&self, indent: &str) -> String {
        match self.selectors.as_slice() {
            [] => " null\n".to_owned(),
            [s] => format!(" {}\n", goyaml::scalar(&s.source, false)),
            selectors => {
                let list: String =
                    selectors.iter().map(|s| format!("{indent}- {}\n", goyaml::scalar(&s.source, false))).collect();
                format!("\n{list}")
            }
        }
    }

    pub fn to_yaml(&self) -> String {
        let v = self.yaml_value("");
        v.strip_prefix([' ', '\n']).unwrap_or(&v).to_owned()
    }
}

impl std::fmt::Display for IfExpression {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let sources: Vec<&str> = self.selectors.iter().map(|s| s.source.as_str()).collect();
        f.write_str(&sources.join(","))
    }
}

#[cfg(test)]
mod tests;
