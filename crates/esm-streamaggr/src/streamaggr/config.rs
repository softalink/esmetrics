//! The YAML configuration.
use anyhow::{Context, Result, anyhow, bail};
use esm_http::promauth::yaml;
use esm_protocol::promrelabel::{IfExpression, RelabelConfig, relabel_configs_from_yaml};
use yaml_rust2::Yaml;

use super::merge::expand_merges;

/// Optional settings of [`super::Aggregators`]; the config options of the same names override them.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Only the last sample per series is left per interval; zero disables deduplication.
    pub dedup_interval: std::time::Duration,
    /// Labels dropped from samples before deduplication and aggregation.
    pub drop_input_labels: Vec<String>,
    pub no_align_flush_to_interval: bool,
    /// Flush the incomplete first and last intervals instead of dropping them.
    pub flush_on_shutdown: bool,
    pub keep_metric_names: bool,
    /// Ignore samples older than the current aggregation interval.
    pub ignore_old_samples: bool,
    /// The number of complete intervals ignored on start.
    pub ignore_first_intervals: i64,
    /// Keep the input samples after the aggregation.
    pub keep_input: bool,
    pub enable_windows: bool,
}

/// The configuration of one aggregation. See [`Options`] and
/// <https://docs.victoriametrics.com/victoriametrics/stream-aggregation/#stream-aggregation-config>
#[derive(Debug, Default)]
pub struct Config {
    /// The `name` label of the metrics.
    pub name: String,
    pub match_: Option<IfExpression>,
    pub interval: String,
    pub no_align_flush_to_interval: Option<bool>,
    pub flush_on_shutdown: Option<bool>,
    pub dedup_interval: String,
    pub staleness_interval: String,
    pub ignore_first_sample_interval: String,
    pub outputs: Vec<String>,
    pub keep_metric_names: Option<bool>,
    pub ignore_old_samples: Option<bool>,
    pub ignore_first_intervals: Option<i64>,
    pub by: Vec<String>,
    pub without: Vec<String>,
    pub drop_input_labels: Option<Vec<String>>,
    pub input_relabel_configs: Vec<RelabelConfig>,
    pub output_relabel_configs: Vec<RelabelConfig>,
    pub enable_windows: Option<bool>,
}

const FIELDS: [&str; 18] = [
    "name",
    "match",
    "interval",
    "no_align_flush_to_interval",
    "flush_on_shutdown",
    "dedup_interval",
    "staleness_interval",
    "ignore_first_sample_interval",
    "outputs",
    "keep_metric_names",
    "ignore_old_samples",
    "ignore_first_intervals",
    "by",
    "without",
    "drop_input_labels",
    "input_relabel_configs",
    "output_relabel_configs",
    "enable_windows",
];

/// Writes `node` as flow YAML for the parsers of `esm_protocol`, which take bytes.
/// [`yaml::parse`] gives plain scalars as `Real` and quoted ones as `String`.
fn emit(node: &Yaml, out: &mut String) {
    match node {
        Yaml::Real(s) if s.chars().all(|c| c.is_ascii_alphanumeric() || "_-+.".contains(c)) => out.push_str(s),
        // Any other plain scalar is a string, as a quoted one is.
        Yaml::Real(s) | Yaml::String(s) => out.push_str(&serde_json::Value::from(s.as_str()).to_string()),
        Yaml::Array(items) => {
            out.push('[');
            for item in items {
                emit(item, out);
                out.push(',');
            }
            out.push(']');
        }
        Yaml::Hash(h) => {
            out.push('{');
            for (k, v) in h {
                emit(k, out);
                out.push_str(": ");
                emit(v, out);
                out.push(',');
            }
            out.push('}');
        }
        Yaml::Integer(n) => out.push_str(&n.to_string()),
        Yaml::Boolean(b) => out.push_str(if *b { "true" } else { "false" }),
        _ => out.push_str("null"),
    }
}

fn emitted(node: &Yaml) -> String {
    let mut out = String::new();
    emit(node, &mut out);
    out
}

fn int(value: &Yaml, field: &str) -> Result<i64> {
    match value {
        Yaml::Integer(n) => Some(*n),
        Yaml::Real(s) => s.replace('_', "").parse().ok(),
        _ => None,
    }
    .ok_or_else(|| anyhow!("yaml: cannot unmarshal value into field {field} of type int"))
}

fn relabel_configs(value: &Yaml) -> Result<Vec<RelabelConfig>> {
    relabel_configs_from_yaml(emitted(value).as_bytes())
}

impl Config {
    /// Sets the field `key` to the non-null `v`; false if there is no such field.
    fn set(&mut self, key: &str, v: &Yaml) -> Result<bool> {
        match key {
            "name" => self.name = yaml::string(v, key)?,
            "match" => self.match_ = Some(IfExpression::from_yaml(emitted(v).as_bytes())?),
            "interval" => self.interval = yaml::string(v, key)?,
            "no_align_flush_to_interval" => self.no_align_flush_to_interval = Some(yaml::boolean(v, key)?),
            "flush_on_shutdown" => self.flush_on_shutdown = Some(yaml::boolean(v, key)?),
            "dedup_interval" => self.dedup_interval = yaml::string(v, key)?,
            "staleness_interval" => self.staleness_interval = yaml::string(v, key)?,
            "ignore_first_sample_interval" => self.ignore_first_sample_interval = yaml::string(v, key)?,
            "outputs" => self.outputs = yaml::string_list(v, key)?,
            "keep_metric_names" => self.keep_metric_names = Some(yaml::boolean(v, key)?),
            "ignore_old_samples" => self.ignore_old_samples = Some(yaml::boolean(v, key)?),
            "ignore_first_intervals" => self.ignore_first_intervals = Some(int(v, key)?),
            "by" => self.by = yaml::string_list(v, key)?,
            "without" => self.without = yaml::string_list(v, key)?,
            "drop_input_labels" => self.drop_input_labels = Some(yaml::string_list(v, key)?),
            "input_relabel_configs" => self.input_relabel_configs = relabel_configs(v)?,
            "output_relabel_configs" => self.output_relabel_configs = relabel_configs(v)?,
            "enable_windows" => self.enable_windows = Some(yaml::boolean(v, key)?),
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn from_node(node: &Yaml) -> Result<Self> {
        let mut cfg = Self::default();
        for (key, value) in yaml::mapping(node, "streamaggr.Config")? {
            // A null leaves a known field unset.
            let known = match value {
                Yaml::Null => FIELDS.contains(&key.as_str()),
                _ => cfg.set(&key, value)?,
            };
            if !known {
                bail!("yaml: unmarshal errors: field {key} not found in type streamaggr.Config");
            }
        }
        Ok(cfg)
    }
}

/// Parses a list of configs; `None` is a `null` item.
pub(super) fn parse_configs(data: &[u8]) -> Result<Vec<Option<Config>>> {
    let data = std::str::from_utf8(data).context("yaml: invalid UTF-8")?;
    match expand_merges(&yaml::parse(data)?)? {
        Yaml::Null => Ok(Vec::new()),
        Yaml::Array(items) => items
            .iter()
            .map(|item| match item {
                Yaml::Null => Ok(None),
                _ => Config::from_node(item).map(Some),
            })
            .collect(),
        _ => bail!("yaml: unmarshal errors: cannot unmarshal value into []*streamaggr.Config"),
    }
}
