//! `app/vmalert/rule`: groups of alerting and recording rules.
mod alerting;
mod eval;
mod flags;
mod group;
mod recording;
mod replay;
mod series;
#[cfg(test)]
mod tests;
mod utils;
mod web;

use std::sync::Arc;

use anyhow::Result;
use esm_gotemplate::time::{Duration, Time};
use esm_runtime::metrics::{Counter, Set};
use esm_util::contextutil::Context;
use parking_lot::RwLock;

use crate::datasource::Querier;
use crate::remotewrite::TimeSeries;

pub use alerting::AlertingRule;
pub use eval::skip_rand_sleep_on_group_start;
pub use group::Group;
pub use recording::RecordingRule;
pub use replay::ReplayOptions;
pub use web::{
    ApiAlert, ApiGroup, ApiRule, GroupAlerts, PARAM_ALERT_ID, PARAM_GROUP_ID, PARAM_RULE_ID, TYPE_ALERTING,
    TYPE_RECORDING, new_alert_api,
};

/// Makes the querier for restoring the state of alerts, optionally with debug logs.
type RemoteReadQuerier<'a> = &'a (dyn Fn(bool) -> Arc<dyn Querier> + Sync);

const ERR_DUPLICATE: &str = "result contains metrics with the same labelset during evaluation. See https://docs.victoriametrics.com/victoriametrics/vmalert/#series-with-the-same-labelset for details";

#[derive(Clone)]
pub enum Rule {
    Alerting(Arc<AlertingRule>),
    Recording(Arc<RecordingRule>),
}

impl std::fmt::Display for Rule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.pad(match self {
            Rule::Alerting(r) => &r.name,
            Rule::Recording(r) => &r.name,
        })
    }
}

impl Rule {
    /// Unique within the group.
    pub fn id(&self) -> u64 {
        match self {
            Rule::Alerting(r) => r.rule_id,
            Rule::Recording(r) => r.rule_id,
        }
    }

    pub fn to_api(&self) -> ApiRule {
        match self {
            Rule::Alerting(r) => r.to_api(),
            Rule::Recording(r) => r.to_api(),
        }
    }

    /// Executes the rule at `ts`. Fails if there are more than `limit` results, unless it is 0.
    pub fn exec(
        &self,
        ctx: &Context,
        ts: Time,
        limit: i64,
        remote_read: Option<RemoteReadQuerier>,
    ) -> Result<Vec<TimeSeries>> {
        match self {
            Rule::Alerting(r) => r.exec(ctx, ts, limit, remote_read),
            Rule::Recording(r) => r.exec(ctx, ts, limit),
        }
    }

    /// Executes the rule on the time range.
    fn exec_range(&self, ctx: &Context, start: Time, end: Time) -> Result<Vec<TimeSeries>> {
        match self {
            Rule::Alerting(r) => r.exec_range(ctx, start, end),
            Rule::Recording(r) => r.exec_range(ctx, start, end),
        }
    }

    /// Takes over the settings of another rule with the same ID.
    fn update_with(&self, new: &Rule) -> Result<()> {
        match (self, new) {
            (Rule::Alerting(r), Rule::Alerting(new)) => r.update_with(new),
            (Rule::Recording(r), Rule::Recording(new)) => r.update_with(new),
            _ => anyhow::bail!("BUG: attempt to update rule {self} with wrong type"),
        }
        Ok(())
    }

    fn register_metrics(&self, set: &Arc<Set>) {
        match self {
            Rule::Alerting(r) => r.register_metrics(set),
            Rule::Recording(r) => r.register_metrics(set),
        }
    }

    fn unregister_metrics(&self) {
        match self {
            Rule::Alerting(r) => r.metrics.unregister(),
            Rule::Recording(r) => r.metrics.unregister(),
        }
    }
}

/// The metrics of a rule, once they are registered.
#[derive(Default)]
struct RuleMetrics(RwLock<Option<Registered>>);

struct Registered {
    set: Arc<Set>,
    names: Vec<String>,
    errors: Arc<Counter>,
}

impl RuleMetrics {
    fn inc_errors(&self) {
        if let Some(m) = &*self.0.read() {
            m.errors.inc();
        }
    }

    fn unregister(&self) {
        if let Some(m) = self.0.write().take() {
            m.names.iter().for_each(|name| {
                m.set.unregister_metric(name);
            });
        }
    }
}

/// The outcome of an execution.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StateEntry {
    /// When the rule was executed.
    pub time: Time,
    /// The time the rule was executed for.
    pub at: Time,
    pub duration: Duration,
    pub err: Option<String>,
    /// The status code which `err` has in the API of Go.
    pub err_status: Option<u16>,
    /// The number of the returned samples.
    pub samples: usize,
    /// The number of the series which were read. `None` if the datasource doesn't tell it.
    pub series_fetched: Option<i64>,
    /// The command which repeats the request.
    pub curl: String,
}

/// The last executions of a rule.
struct RuleState(RwLock<Entries>);

struct Entries {
    ring: Vec<StateEntry>,
    current: usize,
}

impl RuleState {
    fn new(size: i64) -> Self {
        let size = usize::try_from(size).unwrap_or(0).max(1);
        Self(RwLock::new(Entries { ring: vec![StateEntry::default(); size], current: 0 }))
    }

    fn size(&self) -> usize {
        self.0.read().ring.len()
    }

    fn last(&self) -> StateEntry {
        let entries = self.0.read();
        entries.ring[entries.current].clone()
    }

    /// The entries starting with the last one.
    fn all(&self) -> Vec<StateEntry> {
        let entries = self.0.read();
        let (older, newer) = entries.ring.split_at(entries.current + 1);
        let ordered = older.iter().rev().chain(newer.iter().rev());
        ordered.filter(|e| !e.time.is_zero() || !e.at.is_zero()).cloned().collect()
    }

    fn add(&self, e: StateEntry) {
        let mut entries = self.0.write();
        entries.current = (entries.current + 1) % entries.ring.len();
        let current = entries.current;
        entries.ring[current] = e;
    }
}

/// What a rule takes from its group.
struct RuleContext<'a> {
    kind: &'a crate::config::Type,
    group_id: u64,
    group_name: &'a str,
    file: &'a str,
    interval: Duration,
    params: &'a esm_http::url::Values,
    headers: &'a std::collections::BTreeMap<String, String>,
    debug: bool,
}

impl RuleContext<'_> {
    /// The querier for the rule and whether it logs requests.
    fn querier(
        &self,
        qb: &dyn crate::datasource::QuerierBuilder,
        cfg: &crate::config::Rule,
    ) -> (Arc<dyn Querier>, bool) {
        let debug = cfg.debug.unwrap_or(self.debug);
        let kind = self.kind.to_string();
        let querier = qb.build_with_params(crate::datasource::QuerierParams {
            apply_interval_as_time_filter: recording::set_interval_as_time_filter(&kind, &cfg.expr),
            data_source_type: kind,
            evaluation_interval: self.interval.to_std(),
            query_params: self.params.clone(),
            headers: self.headers.clone(),
            debug,
            ..Default::default()
        });
        (querier, debug)
    }
}

/// The number of state entries for the rule.
fn state_size(cfg: &crate::config::Rule) -> i64 {
    cfg.update_entries_limit.unwrap_or_else(|| flags::RULE_UPDATE_ENTRIES_LIMIT.get())
}
