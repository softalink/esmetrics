//! Relabeling rules: YAML form and validation.
use super::apply::Replacers;
use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use esm_runtime::{envtemplate, fscore};
use esm_util::regexutil::{self, PromRegex};

use super::IfExpression;
use super::graphite::{LabelRule, MatchTemplate};
use crate::goyaml::{self, Node, Resolved};
use crate::quote_bytes;

/// The `regex` option: a string or a list of alternatives.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MultiLineRegex {
    pub s: String,
}

fn string_value(node: &Node) -> Result<String> {
    Ok(match node.resolve() {
        Some(Resolved::Null) => "null".to_owned(),
        Some(Resolved::Str(s)) => s.to_owned(),
        Some(Resolved::Float(f)) if f.is_infinite() => if f > 0.0 { "+Inf" } else { "-Inf" }.to_owned(),
        Some(Resolved::Float(f)) => f.to_string(),
        Some(Resolved::Int(i)) => i.to_string(),
        Some(Resolved::Bool(b)) => b.to_string(),
        None => match node {
            Node::Seq(items) => items.iter().map(string_value).collect::<Result<Vec<_>>>()?.join("|"),
            _ => bail!("unexpected type for `regex`: {}; want string or []string", node.kind()),
        },
    })
}

impl MultiLineRegex {
    pub fn new(s: impl Into<String>) -> Self {
        Self { s: s.into() }
    }

    pub fn from_yaml(data: &[u8]) -> Result<Self> {
        let node = goyaml::parse(data)?;
        // A null document leaves the value unset.
        let s = if node.is_null() { String::new() } else { string_value(&node)? };
        Ok(Self { s })
    }

    /// The YAML value following `key:` indented by `indent`.
    fn yaml_value(&self, indent: &str) -> String {
        let items: Vec<&str> = self.s.split('|').collect();
        if self.s.contains(['(', '[']) || items.len() == 1 {
            return format!(" {}\n", goyaml::scalar(&self.s, false));
        }
        let list: String = items.iter().map(|i| format!("{indent}- {}\n", goyaml::scalar(i, false))).collect();
        format!("\n{list}")
    }

    pub fn to_yaml(&self) -> String {
        let v = self.yaml_value("");
        v.strip_prefix([' ', '\n']).unwrap_or(&v).to_owned()
    }
}

/// One entry of `relabel_configs`.
#[derive(Clone, Debug, Default)]
pub struct RelabelConfig {
    pub if_expr: Option<IfExpression>,
    pub action: String,
    pub source_labels: Vec<String>,
    pub separator: Option<String>,
    pub target_label: String,
    pub regex: Option<MultiLineRegex>,
    pub modulus: u64,
    pub replacement: Option<String>,
    /// For `action=graphite`.
    pub match_: String,
    pub labels: BTreeMap<String, String>,
}

impl RelabelConfig {
    fn from_node(node: &Node) -> Result<Self> {
        let mut rc = Self::default();
        if node.is_null() {
            return Ok(rc);
        }
        let Node::Map(entries) = node else {
            bail!("yaml: unmarshal errors: cannot unmarshal {} into promrelabel.RelabelConfig", node.kind());
        };
        rc.apply(entries)?;
        Ok(rc)
    }

    /// Sets the fields of one mapping. Merge keys apply where they are, so later keys win.
    fn apply(&mut self, entries: &[(Node, Node)]) -> Result<()> {
        let mut seen = Vec::new();
        for (k, v) in entries {
            if k.is_merge_key() {
                for merged in v.merged_maps()? {
                    self.apply(merged)?;
                }
                continue;
            }
            let key = k.as_string()?;
            if seen.contains(&key) {
                bail!("yaml: unmarshal errors: field {key} already set in type promrelabel.RelabelConfig");
            }
            seen.push(key.clone());
            // A null value unsets the field.
            let null = v.is_null();
            let string = || if null { Ok(String::new()) } else { v.as_string() };
            match key.as_str() {
                "if" => self.if_expr = if null { None } else { Some(IfExpression::from_yaml_node(v)?) },
                "action" => self.action = string()?,
                "source_labels" => {
                    self.source_labels = match v {
                        _ if null => Vec::new(),
                        Node::Seq(items) => items.iter().map(Node::as_string).collect::<Result<_>>()?,
                        _ => bail!("yaml: unmarshal errors: cannot unmarshal {} into []string", v.kind()),
                    }
                }
                "separator" => self.separator = if null { None } else { Some(v.as_string()?) },
                "target_label" => self.target_label = string()?,
                "regex" => self.regex = if null { None } else { Some(MultiLineRegex::new(string_value(v)?)) },
                "modulus" => {
                    self.modulus = match v.resolve() {
                        _ if null => 0,
                        Some(Resolved::Int(i)) if i >= 0 => i as u64,
                        _ => bail!("yaml: unmarshal errors: cannot unmarshal `modulus` into uint64"),
                    }
                }
                "replacement" => self.replacement = if null { None } else { Some(v.as_string()?) },
                "match" => self.match_ = string()?,
                "labels" if null => self.labels.clear(),
                "labels" => v.merge_string_map(&mut self.labels)?,
                _ => bail!("yaml: unmarshal errors: field {key} not found in type promrelabel.RelabelConfig"),
            }
        }
        Ok(())
    }

    /// The YAML map entries, unindented.
    fn to_yaml(&self) -> Vec<String> {
        let mut out = Vec::new();
        let field = |key: &str, value: &str| format!("{key}: {}\n", goyaml::scalar(value, false));
        if let Some(e) = &self.if_expr {
            out.push(format!("if:{}", e.yaml_value("")));
        }
        if !self.action.is_empty() {
            out.push(field("action", &self.action));
        }
        if !self.source_labels.is_empty() {
            let items: Vec<String> = self.source_labels.iter().map(|s| goyaml::scalar(s, true)).collect();
            out.push(format!("source_labels: [{}]\n", items.join(", ")));
        }
        if let Some(s) = &self.separator {
            out.push(field("separator", s));
        }
        if !self.target_label.is_empty() {
            out.push(field("target_label", &self.target_label));
        }
        if let Some(r) = &self.regex {
            out.push(format!("regex:{}", r.yaml_value("")));
        }
        if self.modulus != 0 {
            out.push(format!("modulus: {}\n", self.modulus));
        }
        if let Some(s) = &self.replacement {
            out.push(field("replacement", s));
        }
        if !self.match_.is_empty() {
            out.push(field("match", &self.match_));
        }
        if !self.labels.is_empty() {
            let items: String =
                self.labels.iter().map(|(k, v)| format!("  {}", field(&goyaml::scalar(k, false), v))).collect();
            out.push(format!("labels:\n{items}"));
        }
        out
    }
}

/// Prefixes the first line of `item` with `- ` and indents the rest.
fn list_item(item: &str) -> String {
    item.split_inclusive('\n')
        .enumerate()
        .map(|(i, line)| match i {
            0 => format!("- {line}"),
            _ => format!("  {line}"),
        })
        .collect()
}

pub fn relabel_configs_from_yaml(data: &[u8]) -> Result<Vec<RelabelConfig>> {
    let node = goyaml::parse(data)?;
    if node.is_null() {
        return Ok(Vec::new());
    }
    let Node::Seq(items) = &node else {
        bail!("yaml: unmarshal errors: cannot unmarshal {} into []promrelabel.RelabelConfig", node.kind());
    };
    items.iter().map(RelabelConfig::from_node).collect()
}

pub fn relabel_configs_to_yaml(rcs: &[RelabelConfig]) -> String {
    if rcs.is_empty() {
        return "[]\n".to_owned();
    }
    rcs.iter()
        .map(|rc| {
            let fields = rc.to_yaml().concat();
            if fields.is_empty() { "- {}\n".to_owned() } else { list_item(&fields) }
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    Graphite,
    Replace,
    ReplaceAll,
    KeepIfContains,
    DropIfContains,
    KeepIfEqual,
    DropIfEqual,
    KeepEqual,
    DropEqual,
    Keep,
    Drop,
    HashMod,
    LabelMap,
    LabelMapAll,
    LabelDrop,
    LabelKeep,
    Uppercase,
    Lowercase,
}

/// A Prometheus regex which can be shared and printed.
#[derive(Clone)]
pub(super) struct Matcher(Arc<PromRegex>);

impl Matcher {
    pub(super) fn new(expr: &str) -> Result<Self> {
        PromRegex::new(expr).map(|r| Self(Arc::new(r)))
    }
}

impl std::ops::Deref for Matcher {
    type Target = PromRegex;

    fn deref(&self) -> &PromRegex {
        &self.0
    }
}

impl std::fmt::Debug for Matcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&*self.0, f)
    }
}

/// The compiled form of a `regex` which isn't the default one.
#[derive(Debug)]
pub(super) struct CustomRegex {
    /// The regex anchored unless the action replaces substrings.
    pub anchored: Arc<metricsql::Regexp>,
    pub original: Arc<metricsql::Regexp>,
    pub original_source: String,
    /// The literal every match of `original` starts with, and whether it is the whole regex.
    pub literal_prefix: String,
    pub literal_complete: bool,
}

/// A validated rule.
#[derive(Debug)]
pub(super) struct ParsedRule {
    pub rule_original: String,
    pub source_labels: Vec<String>,
    pub separator: String,
    pub target_label: String,
    /// `None` is the default `^(.*)$`.
    pub custom: Option<CustomRegex>,
    pub modulus: u64,
    pub replacement: String,
    pub action: Action,
    pub if_expr: Option<IfExpression>,
    pub graphite_match: Option<MatchTemplate>,
    pub graphite_rules: Vec<LabelRule>,
    /// The Prometheus matcher of `regex`.
    pub regex: Matcher,
    pub replacers: Replacers,
    pub has_capture_group_in_target_label: bool,
    pub has_capture_group_in_replacement: bool,
    pub has_label_reference_in_replacement: bool,
}

/// A parsed list of relabeling rules.
#[derive(Debug, Default)]
pub struct ParsedConfigs {
    pub(super) rules: Vec<ParsedRule>,
}

impl ParsedConfigs {
    pub fn len(&self) -> usize {
        self.rules.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }
}

impl std::fmt::Display for ParsedConfigs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for rule in &self.rules {
            f.write_str(&list_item(&rule.rule_original))?;
        }
        Ok(())
    }
}

/// Reads rules from a file or URL; returns them with the data after `%{ENV}` substitution.
pub fn load_relabel_configs(path: &str) -> Result<(ParsedConfigs, Vec<u8>)> {
    let p = quote_bytes(path.as_bytes());
    let data = fscore::read_file_or_http(path).with_context(|| format!("cannot read `relabel_configs` from {p}"))?;
    let data = envtemplate::replace_bytes(&data);
    let pcs =
        parse_relabel_configs_data(&data).with_context(|| format!("cannot unmarshal `relabel_configs` from {p}"))?;
    Ok((pcs, data))
}

pub fn parse_relabel_configs_data(data: &[u8]) -> Result<ParsedConfigs> {
    parse_relabel_configs(&relabel_configs_from_yaml(data)?)
}

pub fn parse_relabel_configs(rcs: &[RelabelConfig]) -> Result<ParsedConfigs> {
    let rules = rcs
        .iter()
        .enumerate()
        .map(|(i, rc)| {
            parse_relabel_config(rc).with_context(|| format!("error when parsing `relabel_config` #{}", i + 1))
        })
        .collect::<Result<_>>()?;
    Ok(ParsedConfigs { rules })
}

pub(super) fn is_default_regex(expr: &str) -> bool {
    let (prefix, suffix) = regexutil::simplify_prom_regex(expr);
    prefix.is_empty() && suffix == "(?s:.*)"
}

/// A prefix every match must start with, and whether the expression is a plain literal.
fn literal_prefix(expr: &str) -> (String, bool) {
    const META: &str = "\\.+*?()|[]{}^$";
    let n = expr.find(|c| META.contains(c)).unwrap_or(expr.len());
    if n == expr.len() {
        return (expr.to_owned(), true);
    }
    if expr.contains('|') {
        return (String::new(), false);
    }
    let mut prefix = expr[..n].to_owned();
    if expr[n..].starts_with(['*', '?', '{']) {
        prefix.pop();
    }
    (prefix, false)
}

fn compile(expr: &str) -> Result<Arc<metricsql::Regexp>> {
    metricsql::compile_regexp(expr).map_err(|e| anyhow!("cannot parse `regex` {}: {e:#}", quote_bytes(expr.as_bytes())))
}

pub(super) fn parse_relabel_config(rc: &RelabelConfig) -> Result<ParsedRule> {
    let mut source_labels = rc.source_labels.clone();
    let separator = rc.separator.clone().unwrap_or_else(|| ";".to_owned());
    let mut action_name = rc.action.to_lowercase();
    if action_name.is_empty() {
        action_name = "replace".to_owned();
    }
    let target_label = rc.target_label.clone();
    let mut custom = None;
    let mut prom_source = ".*".to_owned();
    if let Some(r) = rc.regex.as_ref().filter(|r| !is_default_regex(&r.s)) {
        let mut anchored = r.s.clone();
        let mut original = r.s.clone();
        if rc.action != "replace_all" && rc.action != "labelmap_all" {
            original = regexutil::remove_start_end_anchors(&r.s).to_string();
            anchored = format!("^(?:{original})$");
        }
        let anchored = compile(&anchored)?;
        let original_re = compile(&original)?;
        prom_source = original.clone();
        let (literal_prefix, literal_complete) = literal_prefix(&original);
        custom = Some(CustomRegex {
            anchored,
            original: original_re,
            original_source: original,
            literal_prefix,
            literal_complete,
        });
    }
    let regex = Matcher::new(&prom_source)
        .map_err(|e| anyhow!("cannot parse `regex` {}: {e:#}", quote_bytes(prom_source.as_bytes())))?;
    let modulus = rc.modulus;
    let replacement = rc.replacement.clone().unwrap_or_else(|| "$1".to_owned());
    let graphite_match = (!rc.match_.is_empty()).then(|| MatchTemplate::new(&rc.match_));
    let graphite_rules: Vec<LabelRule> = rc.labels.iter().map(|(k, v)| LabelRule::new(k, v)).collect();

    let has_regex = rc.regex.is_some();
    let empty_regex = rc.regex.as_ref().is_none_or(|r| r.s.is_empty());
    let a = action_name.as_str();
    let no_regex = || match has_regex {
        true => Err(anyhow!("`regex` cannot be used for `action={a}`")),
        false => Ok(()),
    };
    let need_target = || match target_label.is_empty() {
        true => Err(anyhow!("missing `target_label` for `action={a}`")),
        false => Ok(()),
    };
    let need_source = || match source_labels.is_empty() {
        true => Err(anyhow!("missing `source_labels` for `action={a}`")),
        false => Ok(()),
    };
    const GRAPHITE_DOCS: &str = "see https://docs.victoriametrics.com/victoriametrics/vmagent/#graphite-relabeling";
    let go_list = |v: &[String]| {
        let items: Vec<String> = v.iter().map(|s| quote_bytes(s.as_bytes())).collect();
        format!("[{}]", items.join(" "))
    };
    let mut rewrite_source = false;
    let action = match a {
        "graphite" => {
            if graphite_match.is_none() {
                bail!("missing `match` for `action=graphite`; {GRAPHITE_DOCS}");
            }
            if graphite_rules.is_empty() {
                bail!("missing `labels` for `action=graphite`; {GRAPHITE_DOCS}");
            }
            if !source_labels.is_empty() {
                bail!("`source_labels` cannot be used with `action=graphite`; {GRAPHITE_DOCS}");
            }
            if !target_label.is_empty() {
                bail!("`target_label` cannot be used with `action=graphite`; {GRAPHITE_DOCS}");
            }
            if rc.replacement.is_some() {
                bail!("`replacement` cannot be used with `action=graphite`; {GRAPHITE_DOCS}");
            }
            if has_regex {
                bail!("`regex` cannot be used for `action=graphite`; {GRAPHITE_DOCS}");
            }
            Action::Graphite
        }
        "replace" => {
            need_target()?;
            Action::Replace
        }
        "replace_all" => {
            need_source()?;
            need_target()?;
            Action::ReplaceAll
        }
        "keep_if_contains" | "drop_if_contains" => {
            if target_label.is_empty() {
                bail!("`target_label` must be set for `action={a}`");
            }
            if source_labels.is_empty() {
                bail!("`source_labels` must contain at least a single entry for `action={a}`");
            }
            no_regex()?;
            if a == "keep_if_contains" { Action::KeepIfContains } else { Action::DropIfContains }
        }
        "keep_if_equal" | "drop_if_equal" => {
            if source_labels.len() < 2 {
                bail!(
                    "`source_labels` must contain at least two entries for `action={a}`; got {}",
                    go_list(&source_labels)
                );
            }
            if !target_label.is_empty() {
                bail!("`target_label` cannot be used for `action={a}`");
            }
            no_regex()?;
            if a == "keep_if_equal" { Action::KeepIfEqual } else { Action::DropIfEqual }
        }
        "keepequal" | "dropequal" => {
            need_target()?;
            no_regex()?;
            if a == "keepequal" { Action::KeepEqual } else { Action::DropEqual }
        }
        "keep" | "drop" => {
            if source_labels.is_empty() && rc.if_expr.is_none() {
                bail!("missing `source_labels` for `action={a}`");
            }
            if a == "keep" { Action::Keep } else { Action::Drop }
        }
        "hashmod" => {
            need_source()?;
            need_target()?;
            if modulus < 1 {
                bail!("unexpected `modulus` for `action=hashmod`: {modulus}; must be greater than 0");
            }
            Action::HashMod
        }
        "keep_metrics" | "drop_metrics" => {
            if empty_regex && rc.if_expr.is_none() {
                bail!("`regex` must be non-empty for `action={a}`");
            }
            if !source_labels.is_empty() {
                bail!("`source_labels` must be empty for `action={a}`; got {}", go_list(&source_labels));
            }
            rewrite_source = true;
            if a == "keep_metrics" { Action::Keep } else { Action::Drop }
        }
        "uppercase" | "lowercase" => {
            need_source()?;
            need_target()?;
            if a == "uppercase" { Action::Uppercase } else { Action::Lowercase }
        }
        "labelmap" => Action::LabelMap,
        "labelmap_all" => Action::LabelMapAll,
        "labeldrop" => Action::LabelDrop,
        "labelkeep" => Action::LabelKeep,
        _ => bail!("unknown `action` {}", quote_bytes(a.as_bytes())),
    };
    if rewrite_source {
        source_labels = vec!["__name__".to_owned()];
    }
    if action != Action::Graphite {
        if graphite_match.is_some() {
            bail!("`match` config cannot be applied to `action={a}`; it is applied only to `action=graphite`");
        }
        if !graphite_rules.is_empty() {
            bail!("`labels` config cannot be applied to `action={a}`; it is applied only to `action=graphite`");
        }
    }
    Ok(ParsedRule {
        rule_original: rc.to_yaml().concat(),
        replacers: Replacers::new(custom.as_ref(), &replacement),
        has_capture_group_in_target_label: target_label.contains('$'),
        has_capture_group_in_replacement: replacement.contains('$'),
        has_label_reference_in_replacement: replacement.contains("{{"),
        source_labels,
        separator,
        target_label,
        custom,
        modulus,
        replacement,
        action,
        if_expr: rc.if_expr.clone(),
        graphite_match,
        graphite_rules,
        regex,
    })
}

#[cfg(test)]
mod tests;
