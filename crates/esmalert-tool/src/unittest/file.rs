//! The files with unit tests.
use std::collections::BTreeMap;

use anyhow::{Result, bail};
use esm_alert::config::yaml::{duration, list, optional};
use esm_alert::esmalertutil::parse_float;
use esm_gotemplate::time::{Duration, RFC3339, RFC3339_NANO, Time, parse_rfc3339};
use esm_http::promauth::yaml::{fill, mapping, parse, string, string_list};
use esm_runtime::gofmt::Quoted;
use yaml_rust2::Yaml;

use super::input::Series;

type LabelMap = BTreeMap<String, String>;

/// A `map[string]string`, whose keys have to differ.
fn string_map(v: &Yaml, field: &str) -> Result<LabelMap> {
    mapping(v, "map[string]string")?.into_iter().map(|(k, v)| Ok((k, string(v, field)?))).collect()
}

/// A file with unit tests.
#[derive(Default)]
pub(super) struct UnitTestFile {
    pub rule_files: Vec<String>,
    pub evaluation_interval: Duration,
    pub group_eval_order: Vec<String>,
    pub tests: Vec<TestGroup>,
}

/// A group of input series, and the test cases for them.
#[derive(Default)]
pub(super) struct TestGroup {
    /// The time between the samples of the input series.
    pub interval: Option<Duration>,
    pub input_series: Vec<Series>,
    pub alert_rule_tests: Vec<AlertTestCase>,
    pub metricsql_expr_tests: Vec<MetricsqlTestCase>,
    pub external_labels: Option<LabelMap>,
    pub name: String,
    pub start_timestamp: Option<Time>,
}

#[derive(Default)]
pub(super) struct AlertTestCase {
    pub eval_time: Option<Duration>,
    pub group_name: String,
    pub alert_name: String,
    pub exp_alerts: Vec<ExpAlert>,
}

#[derive(Clone, Default)]
pub(super) struct ExpAlert {
    pub labels: LabelMap,
    pub annotations: LabelMap,
}

#[derive(Default)]
pub(super) struct MetricsqlTestCase {
    pub expr: String,
    pub eval_time: Option<Duration>,
    pub exp_samples: Vec<ExpSample>,
}

#[derive(Default)]
pub(super) struct ExpSample {
    pub labels: String,
    pub value: f64,
}

fn items<T>(v: &Yaml, field: &str, parse: impl Fn(&Yaml) -> Result<T>) -> Result<Vec<T>> {
    list(v, field)?.iter().map(parse).collect()
}

fn float(v: &Yaml, field: &str) -> Result<f64> {
    match string(v, field)?.as_str() {
        "" => Ok(0.0),
        ".inf" | ".Inf" | ".INF" | "+.inf" | "+.Inf" | "+.INF" => Ok(f64::INFINITY),
        "-.inf" | "-.Inf" | "-.INF" => Ok(f64::NEG_INFINITY),
        ".nan" | ".NaN" | ".NAN" => Ok(f64::NAN),
        s => parse_float(s).or_else(|_| bail!("yaml: cannot unmarshal {} into float64", Quoted(s))),
    }
}

impl UnitTestFile {
    pub fn parse(data: &[u8]) -> Result<Self> {
        let mut f = Self::default();
        fill(&parse(&String::from_utf8_lossy(data))?, "unittest.unitTestFile", |key, v| {
            match key {
                "rule_files" => f.rule_files = string_list(v, key)?,
                "evaluation_interval" => f.evaluation_interval = duration(v, key)?.unwrap_or_default(),
                "group_eval_order" => f.group_eval_order = string_list(v, key)?,
                "tests" => f.tests = items(v, key, TestGroup::from_yaml)?,
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        Ok(f)
    }
}

impl TestGroup {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut g = Self::default();
        fill(v, "unittest.testGroup", |key, v| {
            match key {
                "interval" => g.interval = duration(v, key)?,
                "input_series" => g.input_series = items(v, key, Series::from_yaml)?,
                "alert_rule_test" => g.alert_rule_tests = items(v, key, AlertTestCase::from_yaml)?,
                "metricsql_expr_test" => g.metricsql_expr_tests = items(v, key, MetricsqlTestCase::from_yaml)?,
                "external_labels" => g.external_labels = optional(v, |v| string_map(v, key))?,
                "name" => g.name = string(v, key)?,
                "start_timestamp" => {
                    g.start_timestamp = optional(v, |v| parse_start_timestamp(&string(v, key)?))?;
                }
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        Ok(g)
    }

    /// The time the input series and the evaluations start from.
    pub fn start_time(&self) -> Time {
        self.start_timestamp.unwrap_or_else(|| Time::utc_date(2000, 1, 1, 0, 0, 0, 0))
    }

    /// The biggest evaluation time of the test cases.
    pub fn max_eval_time(&self) -> Duration {
        let alerts = self.alert_rule_tests.iter().map(|t| t.eval_time);
        let times = alerts.chain(self.metricsql_expr_tests.iter().map(|t| t.eval_time));
        times.flatten().fold(Duration::default(), Duration::max)
    }

    /// The first line of errors.
    fn title(&self) -> String {
        if self.name.is_empty() { String::new() } else { format!("testGroupName: {}\n", self.name) }
    }

    /// Checks the required fields.
    pub fn verify(&self, disable_alertgroup_label: bool) -> Result<()> {
        let title = self.title();
        for t in &self.alert_rule_tests {
            if t.alert_name.is_empty() {
                bail!("\n{title}    missing required field \"alertname\"");
            }
            if !disable_alertgroup_label && t.group_name.is_empty() {
                bail!(
                    "\n{title}    missing required field \"groupname\" when flag \"disableAlertgroupLabel\" is false"
                );
            }
            if disable_alertgroup_label && !t.group_name.is_empty() {
                bail!("\n{title}    shouldn't set field \"groupname\" when flag \"disableAlertgroupLabel\" is true");
            }
            if t.eval_time.is_none() {
                bail!("\n{title}    missing required field \"eval_time\"");
            }
        }
        for t in &self.metricsql_expr_tests {
            if t.expr.is_empty() {
                bail!("\n{title}    missing required field \"expr\"");
            }
            if t.eval_time.is_none() {
                bail!("\n{title}    missing required field \"eval_time\"");
            }
        }
        // 1970-01-01 can't be used, see https://github.com/VictoriaMetrics/VictoriaMetrics/pull/11219
        // and https://github.com/VictoriaMetrics/VictoriaMetrics/pull/11326
        let min = Time::utc_date(1970, 1, 2, 0, 0, 0, 0);
        let start = self.start_time();
        if start < min {
            let (min, start) = (min.format(RFC3339), start.format(RFC3339));
            bail!("\n{title}    \"start_timestamp\" must not be earlier than {min}; got {start}");
        }
        if self.external_labels.is_some() {
            println!(
                "\n{title}    warning: filed `external_labels` will be deprecated soon, please use `-external.label` cmd-line flag instead. \
                 Check https://github.com/VictoriaMetrics/VictoriaMetrics/issues/6735 for details."
            );
        }
        Ok(())
    }
}

impl Series {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut s = Self::default();
        fill(v, "unittest.series", |key, v| {
            match key {
                "series" => s.series = string(v, key)?,
                "values" => s.values = string(v, key)?,
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        Ok(s)
    }
}

impl AlertTestCase {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut t = Self::default();
        fill(v, "unittest.alertTestCase", |key, v| {
            match key {
                "eval_time" => t.eval_time = duration(v, key)?,
                "groupname" => t.group_name = string(v, key)?,
                "alertname" => t.alert_name = string(v, key)?,
                "exp_alerts" => t.exp_alerts = items(v, key, ExpAlert::from_yaml)?,
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        Ok(t)
    }
}

impl ExpAlert {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut a = Self::default();
        fill(v, "unittest.expAlert", |key, v| {
            match key {
                "exp_labels" => a.labels = string_map(v, key)?,
                "exp_annotations" => a.annotations = string_map(v, key)?,
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        Ok(a)
    }
}

impl MetricsqlTestCase {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut t = Self::default();
        fill(v, "unittest.metricsqlTestCase", |key, v| {
            match key {
                "expr" => t.expr = string(v, key)?,
                "eval_time" => t.eval_time = duration(v, key)?,
                "exp_samples" => t.exp_samples = items(v, key, ExpSample::from_yaml)?,
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        Ok(t)
    }
}

impl ExpSample {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut s = Self::default();
        fill(v, "unittest.expSample", |key, v| {
            match key {
                "labels" => s.labels = string(v, key)?,
                "value" => s.value = float(v, key)?,
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        Ok(s)
    }
}

/// A Unix timestamp in seconds or an RFC3339 string, like in promtool.
pub(super) fn parse_start_timestamp(s: &str) -> Result<Time> {
    if let Ok(v) = parse_float(s) {
        // Rejects NaN too. The bounds are those of int64 seconds.
        if !(-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&v) {
            bail!("cannot parse start_timestamp {}: Unix timestamp is out of range", Quoted(s));
        }
        return Ok(Time::unix(v.trunc() as i64, (v.fract() * 1e9).round() as i64).utc());
    }
    match parse_rfc3339(RFC3339_NANO, s) {
        Ok(t) => Ok(t.utc()),
        Err(_) => {
            bail!("cannot parse start_timestamp {}: must be a Unix timestamp in seconds or RFC3339 time", Quoted(s))
        }
    }
}
