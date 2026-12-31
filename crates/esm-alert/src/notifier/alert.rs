//! An alert and the templates of its labels and annotations.
use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{Result, anyhow};
use esm_gotemplate::time::{Duration, Time};
use esm_gotemplate::{FuncMap, StructValue, Template, Value};
use esm_protocol::prompb;
use esm_protocol::promrelabel::{ParsedConfigs, sanitize_metric_name};
use esm_runtime::gofmt::Quoted;

use super::flags::SANITIZE_LABEL_NAMES;
use super::init::external_template_data;
use crate::datasource::Label;
use crate::templates::{QueryFn, funcs_with_query, get_with_funcs};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AlertState {
    /// Neither firing nor pending.
    #[default]
    Inactive,
    /// Active for less than the configured duration.
    Pending,
    /// Active for longer than the configured duration.
    Firing,
}

impl std::fmt::Display for AlertState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.pad(match self {
            AlertState::Firing => "firing",
            AlertState::Pending => "pending",
            AlertState::Inactive => "inactive",
        })
    }
}

/// A triggered alert.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Alert {
    pub group_id: u64,
    pub name: String,
    /// The type of the datasource.
    pub kind: String,
    pub labels: BTreeMap<String, String>,
    pub annotations: BTreeMap<String, String>,
    pub state: AlertState,
    /// The expression which generated the alert.
    pub expr: String,
    /// The evaluation interval of the group.
    pub interval: Duration,
    /// When the alert became active.
    pub active_at: Time,
    /// When the alert became firing.
    pub start: Time,
    /// When the alert is supposed to expire.
    pub end: Time,
    /// When the alert changed from firing to inactive.
    pub resolved_at: Time,
    pub last_sent: Time,
    /// Since when the alert is firing because of `keep_firing_for` only.
    pub keep_firing_since: Time,
    /// The value of the expression.
    pub value: f64,
    pub id: u64,
    /// Whether the alert was restored after a restart.
    pub restored: bool,
    /// For how long the alert has to be active to become firing.
    pub for_: Duration,
}

/// The data for templates.
#[derive(Clone, Debug, Default)]
pub struct AlertTplData {
    pub kind: String,
    pub labels: BTreeMap<String, String>,
    pub value: f64,
    pub expr: String,
    pub interval: Duration,
    pub alert_id: u64,
    pub group_id: u64,
    pub active_at: Time,
    pub for_: Duration,
    pub is_partial: bool,
}

/// Defines the variables of templates. It is put in front of each of them.
const TEMPLATE_HEADER: &str = concat!(
    "{{ $value := .Value }}",
    "{{ $type := .Type }}",
    "{{ $labels := .Labels }}",
    "{{ $expr := .Expr }}",
    "{{ $interval := .Interval }}",
    "{{ $externalLabels := .ExternalLabels }}",
    "{{ $externalURL := .ExternalURL }}",
    "{{ $alertID := .AlertID }}",
    "{{ $groupID := .GroupID }}",
    "{{ $activeAt := .ActiveAt }}",
    "{{ $for := .For }}",
    "{{ $isPartial := .IsPartial }}",
);

impl AlertTplData {
    fn into_value(self) -> Value {
        let (external_labels, external_url) = external_template_data();
        let map = |m: BTreeMap<String, String>| Value::StrMap(Arc::new(m));
        let data = StructValue {
            type_name: "notifier.AlertTplData",
            fields: vec![
                ("Type", self.kind.into()),
                ("Labels", map(self.labels)),
                ("Value", Value::Float(self.value)),
                ("Expr", self.expr.into()),
                ("Interval", Value::Duration(self.interval)),
                ("AlertID", Value::Uint64(self.alert_id)),
                ("GroupID", Value::Uint64(self.group_id)),
                ("ActiveAt", Value::Time(self.active_at)),
                ("For", Value::Duration(self.for_)),
                ("IsPartial", Value::Bool(self.is_partial)),
            ],
            embeds_first: false,
        };
        Value::Struct(Arc::new(StructValue {
            type_name: "notifier.tplData",
            fields: vec![
                ("AlertTplData", Value::Struct(Arc::new(data))),
                ("ExternalLabels", map(external_labels)),
                ("ExternalURL", external_url.into()),
            ],
            embeds_first: true,
        }))
    }
}

/// The results by key, and the errors, if any. The result of a failed template is its error.
pub type Templated = (BTreeMap<String, String>, Result<()>);

impl Alert {
    /// Executes the templates of the annotations.
    pub fn exec_template(
        &self,
        query: Option<QueryFn>,
        labels: &BTreeMap<String, String>,
        annotations: &BTreeMap<String, String>,
    ) -> Templated {
        let data = AlertTplData {
            value: self.value,
            kind: self.kind.clone(),
            labels: labels.clone(),
            expr: self.expr.clone(),
            interval: self.interval,
            alert_id: self.id,
            group_id: self.group_id,
            active_at: self.active_at,
            for_: self.for_,
            is_partial: false,
        };
        exec_template(query, annotations, data)
    }

    /// The sorted labels for notifications.
    pub(super) fn apply_relabeling_if_needed(&self, configs: Option<&ParsedConfigs>) -> Vec<Label> {
        let sanitize = SANITIZE_LABEL_NAMES.get();
        let name = |k: &str| if sanitize { sanitize_metric_name(k) } else { k.to_owned() };
        let labels: Vec<Label> = self.labels.iter().map(|(k, v)| Label::new(name(k), v)).collect();
        let mut labels = configs.map_or_else(|| labels.clone(), |c| relabel(c, &labels));
        labels.sort_by(|a, b| a.name.cmp(&b.name));
        labels
    }
}

/// Applies the relabeling to a copy of the labels.
pub(crate) fn relabel(configs: &ParsedConfigs, labels: &[Label]) -> Vec<Label> {
    let mut relabeled: Vec<prompb::Label> = labels.iter().map(|l| prompb::Label::new(&l.name, &l.value)).collect();
    configs.apply(&mut relabeled, 0);
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    relabeled.iter().map(|l| Label::new(text(&l.name), text(&l.value))).collect()
}

/// Executes the templates of the annotations.
pub fn exec_template(query: Option<QueryFn>, annotations: &BTreeMap<String, String>, data: AlertTplData) -> Templated {
    match get_with_funcs(funcs_with_query(query)) {
        Ok(template) => template_annotations(annotations, data, &template, true),
        Err(e) => (BTreeMap::new(), Err(e.context("error cloning template"))),
    }
}

/// Checks the syntax of the templates.
pub fn validate_templates(annotations: &BTreeMap<String, String>) -> Result<()> {
    let template = get_with_funcs(FuncMap::new())?;
    template_annotations(annotations, AlertTplData::default(), &template, false).1
}

fn template_annotations(
    annotations: &BTreeMap<String, String>,
    data: AlertTplData,
    template: &Template,
    execute: bool,
) -> Templated {
    let data = data.into_value();
    let mut errors = Vec::new();
    let mut results = BTreeMap::new();
    for (key, text) in annotations {
        // A quick check for text without templates.
        if !text.contains("{{") || !text.contains("}}") {
            results.insert(key.clone(), text.clone());
            continue;
        }
        // Each one gets a copy, since it may define templates.
        let result = template_annotation(text, &data, template.clone(), execute).unwrap_or_else(|e| {
            errors.push(format!("(key: {}, value: {}): {e}", Quoted(key), Quoted(text)));
            e
        });
        results.insert(key.clone(), result);
    }
    let result = if errors.is_empty() { Ok(()) } else { Err(anyhow!(errors.join("\n"))) };
    (results, result)
}

fn template_annotation(
    text: &str,
    data: &Value,
    mut template: Template,
    execute: bool,
) -> std::result::Result<String, String> {
    template.parse(&format!("{TEMPLATE_HEADER}{text}")).map_err(|e| format!("error parsing template: {e}"))?;
    if !execute {
        return Ok(String::new());
    }
    template.execute(data.clone()).map_err(|e| format!("error evaluating template: {e}"))
}
