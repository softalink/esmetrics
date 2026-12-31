//! The groups, rules and alerts for the web UI and the API.
use std::collections::BTreeMap;

use esm_gotemplate::time::Time;
use esm_http::url::Values;
use esm_runtime::redact;

use super::alerting::AlertingRule;
use super::utils::is_secret_header;
use super::{Group, RuleState, StateEntry};
use crate::config::Type;
use crate::json::{self, Object};
use crate::notifier::{Alert, AlertState, alert_url};

/// The URL parameter with the ID of a group.
pub const PARAM_GROUP_ID: &str = "group_id";
/// The URL parameter with the ID of an alert.
pub const PARAM_ALERT_ID: &str = "alert_id";
/// The URL parameter with the ID of a rule.
pub const PARAM_RULE_ID: &str = "rule_id";

pub const TYPE_RECORDING: &str = "recording";
pub const TYPE_ALERTING: &str = "alerting";

type StringMap = BTreeMap<String, String>;

#[derive(Clone, Debug, Default)]
pub struct ApiGroup {
    pub name: String,
    pub rules: Vec<ApiRule>,
    /// In seconds.
    pub interval: f64,
    pub last_evaluation: Time,
    /// The type of the datasource.
    pub kind: String,
    pub id: String,
    pub file: String,
    pub concurrency: i64,
    /// `name=value`, with the credentials hidden.
    pub params: Vec<String>,
    /// `name: value`, with the credentials hidden.
    pub headers: Vec<String>,
    pub notifier_headers: Vec<String>,
    pub labels: StringMap,
    pub eval_offset: f64,
    pub eval_delay: f64,
    /// The number of rules by state.
    pub states: BTreeMap<String, usize>,
}

impl ApiGroup {
    /// The link to the JSON representation.
    pub fn api_link(&self) -> String {
        format!("api/v1/group?{PARAM_GROUP_ID}={}", self.id)
    }

    pub fn to_json(&self) -> String {
        let strings = |items: &[String]| json::array(items.iter().map(|s| json::string(s)));
        let states = self.states.iter().map(|(k, v)| format!("{}:{v}", json::string(k))).collect::<Vec<_>>().join(",");
        Object::new()
            .str("name", &self.name)
            .raw("rules", json::array(self.rules.iter().map(ApiRule::to_json)))
            .float("interval", self.interval)
            .time("lastEvaluation", self.last_evaluation)
            .str("type", &self.kind)
            .str("id", &self.id)
            .str("file", &self.file)
            .raw("concurrency", self.concurrency)
            .raw_if(!self.params.is_empty(), "params", strings(&self.params))
            .raw_if(!self.headers.is_empty(), "headers", strings(&self.headers))
            .raw_if(!self.notifier_headers.is_empty(), "notifier_headers", strings(&self.notifier_headers))
            .raw_if(!self.labels.is_empty(), "labels", json::string_map(&self.labels))
            .raw_if(self.eval_offset != 0.0, "eval_offset", json::float(self.eval_offset))
            .raw_if(self.eval_delay != 0.0, "eval_delay", json::float(self.eval_delay))
            .raw("states", format_args!("{{{states}}}"))
            .finish()
    }
}

/// A group with its alerts.
pub struct GroupAlerts {
    pub group: ApiGroup,
    pub alerts: Vec<ApiAlert>,
}

/// See <https://github.com/prometheus/compliance/blob/main/alert_generator/specification.md#get-apiv1rules>
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ApiRule {
    /// One of these:
    /// - `pending`: there are pending alerts, but no firing ones.
    /// - `firing`: there are firing alerts.
    /// - `inactive`: there are no alerts.
    /// - `unhealthy`: the last evaluation failed.
    /// - `nomatch`: no series matched the expression.
    /// - `ok`: the last evaluation of the recording rule was successful.
    pub state: String,
    pub name: String,
    /// The expression.
    pub query: String,
    /// `for` in seconds.
    pub duration: f64,
    pub keep_firing_for: f64,
    pub labels: StringMap,
    pub annotations: StringMap,
    /// Empty if the last evaluation was successful.
    pub last_error: String,
    /// The duration of the last evaluation in seconds.
    pub evaluation_time: f64,
    pub last_evaluation: Time,
    /// The pending and firing alerts.
    pub alerts: Vec<ApiAlert>,
    /// `ok` or `err`.
    pub health: &'static str,
    /// [`TYPE_RECORDING`] or [`TYPE_ALERTING`].
    pub kind: &'static str,
    pub datasource_type: String,
    pub last_samples: usize,
    pub last_series_fetched: Option<i64>,
    /// Unique within the group.
    pub id: String,
    pub group_id: String,
    pub group_name: String,
    pub file: String,
    pub debug: bool,
    /// The maximum number of `updates`.
    pub max_updates: usize,
    /// The last executions, starting with the newest one.
    pub updates: Vec<StateEntry>,
}

impl ApiRule {
    pub(super) fn new(expr: &str, labels: &StringMap, state: &RuleState, last: StateEntry) -> ApiRule {
        ApiRule {
            query: expr.to_owned(),
            labels: labels.clone(),
            last_evaluation: last.time,
            evaluation_time: last.duration.seconds(),
            health: if last.err.is_some() { "err" } else { "ok" },
            last_error: last.err.unwrap_or_default(),
            last_samples: last.samples,
            last_series_fetched: last.series_fetched,
            max_updates: state.size(),
            updates: state.all(),
            ..ApiRule::default()
        }
    }

    pub(super) fn with_rule(self, id: u64, name: &str, kind: &Type) -> ApiRule {
        // IDs are strings, since JSON numbers may get rounded.
        ApiRule { id: id.to_string(), name: name.to_owned(), datasource_type: kind.to_string(), ..self }
    }

    pub(super) fn with_group(self, id: u64, name: &str, file: &str) -> ApiRule {
        ApiRule { group_id: id.to_string(), group_name: name.to_owned(), file: file.to_owned(), ..self }
    }

    pub(super) fn with_debug(self, debug: bool) -> ApiRule {
        ApiRule { debug, ..self }
    }

    /// Whether the expression matched no series.
    pub fn is_no_match(&self) -> bool {
        self.last_samples == 0 && self.last_series_fetched == Some(0)
    }

    /// Sets the states other than those of alerts.
    pub fn extend_state(&mut self) {
        if !self.alerts.is_empty() {
            return;
        }
        let state = match self.health {
            "ok" if self.is_no_match() => "nomatch",
            "ok" if self.state.is_empty() => "ok",
            "ok" => return,
            _ => "unhealthy",
        };
        state.clone_into(&mut self.state);
    }

    /// The link to the JSON representation.
    pub fn api_link(&self) -> String {
        format!("api/v1/{}", self.web_link())
    }

    /// The link to the page.
    pub fn web_link(&self) -> String {
        format!("rule?{PARAM_GROUP_ID}={}&{PARAM_RULE_ID}={}", self.group_id, self.id)
    }

    fn json_object(&self) -> Object {
        Object::new()
            .str("state", &self.state)
            .str("name", &self.name)
            .str("query", &self.query)
            .float("duration", self.duration)
            .float("keep_firing_for", self.keep_firing_for)
            .raw_if(!self.labels.is_empty(), "labels", json::string_map(&self.labels))
            .raw_if(!self.annotations.is_empty(), "annotations", json::string_map(&self.annotations))
            .str("lastError", &self.last_error)
            .float("evaluationTime", self.evaluation_time)
            .time("lastEvaluation", self.last_evaluation)
            .raw_if(!self.alerts.is_empty(), "alerts", json::array(self.alerts.iter().map(ApiAlert::to_json)))
            .str("health", self.health)
            .str("type", self.kind)
            .str("datasourceType", &self.datasource_type)
            .raw("lastSamples", self.last_samples)
            .raw_if(
                self.last_series_fetched.is_some(),
                "lastSeriesFetched",
                self.last_series_fetched.unwrap_or_default(),
            )
            .str("id", &self.id)
            .str("group_id", &self.group_id)
            .str("group_name", &self.group_name)
            .str("file", &self.file)
            .raw("debug", self.debug)
            .raw("max_updates_entries", self.max_updates)
    }

    pub fn to_json(&self) -> String {
        self.json_object().finish()
    }

    /// The JSON with the last executions.
    pub fn to_json_with_updates(&self) -> String {
        let updates = json::array(self.updates.iter().map(StateEntry::to_json));
        self.json_object().raw_if(!self.updates.is_empty(), "updates", updates).finish()
    }
}

impl StateEntry {
    fn to_json(&self) -> String {
        // Go marshals the error value. Most of them have no exported fields.
        let error = match (&self.err, self.err_status) {
            (None, _) => "null".to_owned(),
            (_, None) => "{}".to_owned(),
            (_, Some(status)) => format!(r#"{{"Err":{{}},"StatusCode":{status}}}"#),
        };
        Object::new()
            .time("time", self.time)
            .time("at", self.at)
            .raw("duration", self.duration.0)
            .raw("error", error)
            .raw("samples", self.samples)
            .raw("series_fetched", self.series_fetched.map_or_else(|| "null".to_owned(), |n| n.to_string()))
            .str("curl", &self.curl)
            .finish()
    }
}

/// See <https://github.com/prometheus/compliance/blob/main/alert_generator/specification.md#get-apiv1rules>
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ApiAlert {
    pub state: String,
    pub name: String,
    pub value: String,
    pub labels: StringMap,
    pub annotations: StringMap,
    pub active_at: Time,
    pub id: String,
    pub rule_id: String,
    pub group_id: String,
    pub expression: String,
    /// The link to a system which shows why the alert was generated.
    pub source_link: String,
    pub restored: bool,
    /// Whether the alert is firing only because of `keep_firing_for`.
    pub stabilizing: bool,
}

impl ApiAlert {
    /// The link to the page.
    pub fn web_link(&self) -> String {
        format!("alert?{PARAM_GROUP_ID}={}&{PARAM_ALERT_ID}={}", self.group_id, self.id)
    }

    /// The link to the JSON representation.
    pub fn api_link(&self) -> String {
        format!("api/v1/{}", self.web_link())
    }

    pub fn to_json(&self) -> String {
        Object::new()
            .str("state", &self.state)
            .str("name", &self.name)
            .str("value", &self.value)
            .raw_if(!self.labels.is_empty(), "labels", json::string_map(&self.labels))
            .raw("annotations", json::string_map(&self.annotations))
            .time("activeAt", self.active_at)
            .str("id", &self.id)
            .str("rule_id", &self.rule_id)
            .str("group_id", &self.group_id)
            .str("expression", &self.expression)
            .str("source", &self.source_link)
            .raw("restored", self.restored)
            .raw("stabilizing", self.stabilizing)
            .finish()
    }
}

/// `strconv.FormatFloat(v, 'f', -1, 32)`.
fn format_float32(v: f64) -> String {
    match v as f32 {
        v if v.is_nan() => "NaN".to_owned(),
        v if v.is_infinite() => if v > 0.0 { "+Inf" } else { "-Inf" }.to_owned(),
        v => v.to_string(),
    }
}

pub fn new_alert_api(rule: &AlertingRule, a: &Alert) -> ApiAlert {
    ApiAlert {
        id: a.id.to_string(),
        group_id: a.group_id.to_string(),
        rule_id: rule.rule_id.to_string(),
        name: a.name.clone(),
        expression: rule.expr(),
        labels: a.labels.clone(),
        annotations: a.annotations.clone(),
        state: a.state.to_string(),
        active_at: a.active_at,
        restored: a.restored,
        value: format_float32(a.value),
        source_link: alert_url(a),
        stabilizing: a.state == AlertState::Firing && !a.keep_firing_since.is_zero(),
    }
}

impl Group {
    pub fn to_api(&self) -> ApiGroup {
        let s = self.settings.read();
        ApiGroup {
            id: self.id.to_string(),
            name: self.name.clone(),
            kind: self.kind.to_string(),
            file: self.file.clone(),
            interval: self.interval.seconds(),
            last_evaluation: *self.last_evaluation.lock(),
            concurrency: s.concurrency,
            params: params_to_strings(&s.params),
            headers: headers_to_strings(&s.headers),
            notifier_headers: headers_to_strings(&s.notifier_headers),
            labels: s.labels.clone(),
            eval_offset: self.eval_offset.unwrap_or_default().seconds(),
            eval_delay: s.eval_delay.unwrap_or_default().seconds(),
            rules: s.rules.iter().map(super::Rule::to_api).collect(),
            states: BTreeMap::new(),
        }
    }
}

const MASK: &str = "<secret>";

/// `name=value` sorted by name. Unlike in Go, the credentials are hidden.
pub(super) fn params_to_strings(params: &Values) -> Vec<String> {
    let mut sorted: Vec<(&str, &str)> = params.iter().collect();
    sorted.sort_by_key(|(k, _)| *k);
    let show = |(k, v): (&str, &str)| {
        let is_secret = redact::is_secret_name(k.as_bytes());
        let v = if is_secret { MASK.into() } else { redact::query_value(v, &redact::is_secret_name, MASK) };
        format!("{k}={v}")
    };
    sorted.into_iter().map(show).collect()
}

/// `name: value`. Unlike in Go, the credentials are hidden.
fn headers_to_strings(headers: &StringMap) -> Vec<String> {
    let show = |(k, v): (&String, &String)| format!("{k}: {}", if is_secret_header(k) { MASK } else { v });
    headers.iter().map(show).collect()
}
