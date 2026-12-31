//! `app/vmalert/datasource`: the clients which execute the queries of rules.
mod client;
mod client_graphite;
mod client_prom;
mod client_vlogs;
#[doc(hidden)]
pub mod faker;
mod flags;
mod init;
mod surrogates;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use esm_gotemplate::time::Time;
use esm_http::client::Request;
use esm_http::url::Values;
use esm_runtime::gofmt::quote;
use esm_util::contextutil::Context;

pub use client::Client;
pub use init::{init, init_secret_flags, show_datasource_url};

/// Executes queries. They stop once the context is canceled.
pub trait Querier: Send + Sync {
    /// Executes an instant query at `ts`. Returns the request too.
    fn query(&self, ctx: &Context, query: &str, ts: Time) -> Result<(QueryResult, Request)>;

    fn query_range(&self, ctx: &Context, query: &str, from: Time, to: Time) -> Result<QueryResult>;
}

/// Go's `datasource.Result`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QueryResult {
    pub data: Vec<Metric>,
    /// The number of series which the datasource processed, if it tells it. VictoriaMetrics does since v1.90.
    pub series_fetched: Option<i64>,
    /// Whether the response is partial, if the datasource tells it.
    pub is_partial: Option<bool>,
}

pub trait QuerierBuilder: Send + Sync {
    fn build_with_params(&self, params: QuerierParams) -> Arc<dyn Querier>;
}

#[derive(Clone, Default)]
pub struct QuerierParams {
    /// `prometheus`, `graphite` or `vlogs`. Empty keeps the type of the builder.
    pub data_source_type: String,
    /// For vlogs only: the rule expression has no time filter, so the evaluation interval is used as such.
    pub apply_interval_as_time_filter: bool,
    pub evaluation_interval: Duration,
    /// Overrides the `step` of instant queries if set. For prometheus only.
    pub query_step: Duration,
    pub query_params: Values,
    pub headers: BTreeMap<String, String>,
    pub debug: bool,
}

/// `prompb.Label` with owned strings.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Label {
    pub name: String,
    pub value: String,
}

impl Label {
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Label {
        Label { name: name.into(), value: value.into() }
    }
}

/// A series. Comparing slices of labels orders them as Go's `LabelCompare`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Metric {
    pub labels: Vec<Label>,
    /// Unix timestamps in seconds.
    pub timestamps: Vec<i64>,
    pub values: Vec<f64>,
}

impl Metric {
    /// Sets the label, replacing the value of an existing one.
    pub fn set_label(&mut self, key: &str, value: &str) {
        match self.labels.iter_mut().find(|l| l.name == key) {
            Some(l) => value.clone_into(&mut l.value),
            None => self.add_label(key, value),
        }
    }

    pub fn add_label(&mut self, key: &str, value: &str) {
        self.labels.push(Label::new(key, value));
    }

    /// Removes the first label called `key`.
    pub fn del_label(&mut self, key: &str) {
        if let Some(i) = self.labels.iter().position(|l| l.name == key) {
            self.labels.remove(i);
        }
    }

    /// The value of the label; empty if it is missing.
    pub fn label(&self, key: &str) -> &str {
        self.labels.iter().find(|l| l.name == key).map_or("", |l| l.value.as_str())
    }
}

/// `Labels.String`.
pub fn labels_string(labels: &[Label]) -> String {
    let labels: Vec<String> = labels.iter().map(|l| format!("{}={}", l.name, quote(&l.value))).collect();
    format!("{{{}}}", labels.join(", "))
}

/// The labels sorted by name.
pub fn convert_to_labels(m: &BTreeMap<String, String>) -> Vec<Label> {
    m.iter().map(|(k, v)| Label::new(k, v)).collect()
}
