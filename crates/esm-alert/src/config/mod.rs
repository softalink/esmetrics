//! `app/vmalert/config`: the files of `-rule`.
mod fs;
pub mod fslocal;
pub mod fsurl;
pub mod log;
#[cfg(test)]
mod tests;
mod types;
pub mod yaml;

use std::collections::{BTreeMap, BTreeSet, HashSet};

use anyhow::{Context as _, Result, anyhow, bail};
use esm_gotemplate::time::Duration;
use esm_http::url::Values;
use esm_runtime::gofmt::Quoted;
use esm_runtime::redact;

use crate::esmalertutil::Fnv64;
use crate::flags::flag_var;

pub use fs::read_from_fs;
pub use types::{Header, Type, supported_type};
#[cfg(test)]
pub(crate) use yaml::parse_config;

flag_var!(DEFAULT_RULE_TYPE: String, "rule.defaultRuleType", "prometheus".to_owned(),
    r#"Default type for rule expressions, can be overridden via "type" parameter on the group level, see https://docs.victoriametrics.com/victoriametrics/vmalert/#groups. Supported values: "graphite", "prometheus" and "vlogs"."#);

/// The logger of this package, which [`parse_silent`] silences.
static LOGGER: log::Logger = log::Logger::new();

/// A list of rules with a common name and evaluation interval.
#[derive(Clone, Debug, Default)]
pub struct Group {
    pub kind: Type,
    pub file: String,
    pub name: String,
    pub interval: Option<Duration>,
    pub eval_offset: Option<Duration>,
    /// Shifts the `time` of the requests to compensate the delay of the datasource.
    /// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/5155>
    pub eval_delay: Option<Duration>,
    pub limit: Option<i64>,
    pub rules: Vec<Rule>,
    pub concurrency: i64,
    /// Added to every rule. They have priority over the external labels.
    pub labels: BTreeMap<String, String>,
    /// Tells changes of the definition, such as another order of the rules.
    pub checksum: String,
    /// The HTTP parameters of every request.
    pub params: Values,
    /// The HTTP headers of every request.
    pub headers: Vec<Header>,
    /// The HTTP headers for notifiers.
    pub notifier_headers: Vec<Header>,
    /// Aligns the timestamps of the queries with the interval.
    pub eval_alignment: Option<bool>,
    pub debug: bool,
    pub(crate) unknown_fields: Vec<String>,
}

/// Checks the templates of annotations or labels.
pub type ValidateTemplateFn = fn(&BTreeMap<String, String>) -> Result<()>;

impl Group {
    /// Checks the group and its rules.
    pub fn validate(&self, validate_templates: Option<ValidateTemplateFn>, validate_expressions: bool) -> Result<()> {
        if self.name.is_empty() {
            bail!("group name must be set");
        }
        let interval = self.interval.unwrap_or_default();
        if interval.0 < 0 {
            bail!("interval shouldn't be lower than 0");
        }
        // The offset needs an explicit interval, which must be bigger.
        let offset = self.eval_offset.unwrap_or_default();
        if offset.abs() > interval {
            bail!(
                "the abs value of eval_offset should be smaller than interval; now eval_offset: {offset}, interval: {interval}"
            );
        }
        if self.eval_offset.is_some() && self.eval_delay.is_some() {
            bail!("eval_offset cannot be used with eval_delay");
        }
        if let Some(limit) = self.limit.filter(|l| *l < 0) {
            bail!("invalid limit {limit}, shouldn't be less than 0");
        }
        if self.concurrency < 0 {
            bail!("invalid concurrency {}, shouldn't be less than 0", self.concurrency);
        }
        let mut ids = HashSet::new();
        for r in &self.rules {
            let name = Quoted(if r.alert.is_empty() { &r.record } else { &r.alert });
            if !ids.insert(r.id) {
                bail!("{} is a duplicate in group", Quoted(&r.to_string()));
            }
            r.validate().with_context(|| format!("invalid rule {name}"))?;
            if validate_expressions {
                self.kind.validate_expr(&r.expr).with_context(|| format!("invalid expression for rule {name}"))?;
            }
            if let Some(validate) = validate_templates {
                validate(&r.annotations).with_context(|| format!("invalid annotations for rule {name}"))?;
                validate(&r.labels).with_context(|| format!("invalid labels for rule {name}"))?;
            }
        }
        check_overflow(&self.unknown_fields, &format!("group {}", Quoted(&self.name)))
    }
}

/// A recording rule or an alerting rule.
#[derive(Clone, Debug, Default)]
pub struct Rule {
    pub id: u64,
    pub record: String,
    pub alert: String,
    pub expr: String,
    pub for_: Option<Duration>,
    /// For how long the alert keeps firing once the expression has no results any more.
    pub keep_firing_for: Option<Duration>,
    pub labels: BTreeMap<String, String>,
    pub annotations: BTreeMap<String, String>,
    pub debug: Option<bool>,
    /// The number of updates of the state kept in memory. Overrides `-rule.updateEntriesLimit`.
    pub update_entries_limit: Option<i64>,
    pub(crate) unknown_fields: Vec<String>,
}

impl Rule {
    pub fn name(&self) -> &str {
        if self.record.is_empty() { &self.alert } else { &self.record }
    }

    pub fn validate(&self) -> Result<()> {
        if self.record.is_empty() == self.alert.is_empty() {
            bail!("either `record` or `alert` must be set");
        }
        if self.expr.is_empty() {
            bail!("expression can't be empty");
        }
        if self.labels.contains_key("__name__") {
            bail!("invalid rule label __name__");
        }
        check_overflow(&self.unknown_fields, "rule")
    }
}

impl std::fmt::Display for Rule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kind = if self.alert.is_empty() { "recording" } else { "alerting" };
        write!(f, "{kind} rule {}; expr: {}", Quoted(self.name()), Quoted(&self.expr))?;
        if !self.labels.is_empty() {
            let labels: Vec<String> = self.labels.iter().map(|(k, v)| format!(" {k}={v}")).collect();
            write!(f, "; labels:{}", labels.join(","))?;
        }
        Ok(())
    }
}

/// The hash of what makes a rule unique.
pub fn hash_rule(r: &Rule) -> u64 {
    let mut h = Fnv64::default();
    h.write(r.expr.as_bytes());
    if r.record.is_empty() {
        h.write(b"alerting");
        h.write(r.alert.as_bytes());
    } else {
        h.write(b"recording");
        h.write(r.record.as_bytes());
    }
    for (k, v) in &r.labels {
        h.write(k.as_bytes());
        h.write(v.as_bytes());
        h.write(b"\xff");
    }
    h.0
}

/// [`parse`] without log messages.
pub fn parse_silent(
    path_patterns: &[String],
    validate_templates: Option<ValidateTemplateFn>,
    validate_expressions: bool,
) -> Result<Vec<Group>> {
    LOGGER.suppress(true);
    let files = read_from_fs(path_patterns).context("failed to read from the config");
    let groups = files.and_then(|files| parse_files(&files, validate_templates, validate_expressions));
    LOGGER.suppress(false);
    groups
}

/// Parses the rule files which match the patterns.
pub fn parse(
    path_patterns: &[String],
    validate_templates: Option<ValidateTemplateFn>,
    validate_expressions: bool,
) -> Result<Vec<Group>> {
    let shown: Vec<_> = path_patterns.iter().map(|p| redact::url(p)).collect();
    let files = read_from_fs(path_patterns).context("failed to read from the config")?;
    let groups = parse_files(&files, validate_templates, validate_expressions)
        .with_context(|| format!("failed to parse [{}]", shown.join(" ")))?;
    if groups.is_empty() {
        LOGGER.warnf(format_args!("no groups found in {}", shown.join(";")));
    }
    Ok(groups)
}

fn parse_files(
    files: &BTreeMap<String, Vec<u8>>,
    validate_templates: Option<ValidateTemplateFn>,
    validate_expressions: bool,
) -> Result<Vec<Group>> {
    let mut errors = Vec::new();
    let mut groups = Vec::new();
    for (file, data) in files {
        let shown = redact::url(file);
        let shown = Quoted(&shown);
        let parsed = match yaml::parse_config(data) {
            Ok(parsed) => parsed,
            Err(e) => {
                errors.push(format!("failed to parse file {shown}: {e:#}"));
                continue;
            }
        };
        let mut names = BTreeSet::new();
        for g in parsed {
            if let Err(e) = g.validate(validate_templates, validate_expressions) {
                errors.push(format!("invalid group {} in file {shown}: {e:#}", Quoted(&g.name)));
            } else if !names.insert(g.name.clone()) {
                errors.push(format!("group name {} duplicate in file {shown}", Quoted(&g.name)));
            } else {
                groups.push(Group { file: file.clone(), ..g });
            }
        }
    }
    if errors.is_empty() { Ok(groups) } else { Err(anyhow!(errors.join("\n"))) }
}

fn check_overflow(unknown_fields: &[String], context: &str) -> Result<()> {
    if !unknown_fields.is_empty() {
        bail!("unknown fields in {context}: {}", unknown_fields.join(", "));
    }
    Ok(())
}
