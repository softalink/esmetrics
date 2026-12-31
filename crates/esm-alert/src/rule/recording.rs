//! Recording rules.
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow, bail};
use esm_encoding::decimal::STALE_NAN;
use esm_encoding::encoding::{marshal_bytes, unmarshal_bytes};
use esm_gotemplate::fmt::format_float;
use esm_gotemplate::time::{RFC3339, Time};
use esm_protocol::prompb::{self, Sample};
use esm_runtime::gofmt::Quoted;
use esm_runtime::metrics::Set;
use esm_runtime::{infof, warnf};
use esm_util::contextutil::Context;
use parking_lot::{Mutex, RwLock};

use super::utils::{is_partial_response, new_time_series, request_to_curl};
use super::web::{ApiRule, TYPE_RECORDING};
use super::{ERR_DUPLICATE, Registered, RuleContext, RuleMetrics, RuleState, StateEntry, state_size};
use crate::config::{self, Type};
use crate::datasource::{Label, Metric, Querier, QuerierBuilder};
use crate::remotewrite::TimeSeries;

/// What a reload of the config can change.
#[derive(Clone)]
pub(super) struct Settings {
    pub expr: String,
    pub labels: BTreeMap<String, String>,
    pub debug: bool,
    pub q: Arc<dyn Querier>,
}

/// Stores the result of an expression as new series.
pub struct RecordingRule {
    pub kind: Type,
    pub rule_id: u64,
    pub name: String,
    pub group_id: u64,
    pub group_name: String,
    pub file: String,
    pub(super) settings: RwLock<Arc<Settings>>,
    pub(super) state: RuleState,
    /// The series of the previous evaluation, as [`marshal_labels_fast`] writes their labels.
    pub(super) last_evaluation: Mutex<BTreeSet<Vec<u8>>>,
    pub(super) metrics: RuleMetrics,
}

/// A metric as `%v` prints it.
fn show_metric(m: &Metric) -> String {
    let labels: Vec<String> = m.labels.iter().map(|l| format!("{{{} {}}}", l.name, l.value)).collect();
    let timestamps: Vec<String> = m.timestamps.iter().map(ToString::to_string).collect();
    let values: Vec<String> = m.values.iter().map(|v| format_float(*v, 'g', None)).collect();
    format!("{{[{}] [{}] [{}]}}", labels.join(" "), timestamps.join(" "), values.join(" "))
}

fn duplicate_error(original: &str, labels: &[Label]) -> anyhow::Error {
    let labels: Vec<_> = labels.iter().map(|l| prompb::Label::new(&l.name, &l.value)).collect();
    let labels = prompb::labels_to_string(&labels);
    anyhow!(ERR_DUPLICATE).context(format!("original metric {original}; resulting labels {}", Quoted(&labels)))
}

impl RecordingRule {
    pub(super) fn new(qb: &dyn QuerierBuilder, group: &RuleContext, cfg: &config::Rule) -> Arc<RecordingRule> {
        let (q, debug) = group.querier(qb, cfg);
        Arc::new(RecordingRule {
            kind: group.kind.clone(),
            rule_id: cfg.id,
            name: cfg.record.clone(),
            group_id: group.group_id,
            group_name: group.group_name.to_owned(),
            file: group.file.to_owned(),
            settings: RwLock::new(Arc::new(Settings { expr: cfg.expr.clone(), labels: cfg.labels.clone(), debug, q })),
            state: RuleState::new(state_size(cfg)),
            last_evaluation: Mutex::default(),
            metrics: RuleMetrics::default(),
        })
    }

    pub(super) fn settings(&self) -> Arc<Settings> {
        Arc::clone(&self.settings.read())
    }

    pub(super) fn register_metrics(self: &Arc<Self>, set: &Arc<Set>) {
        let labels = format!(
            "recording={}, group={}, file={}, id=\"{}\"",
            Quoted(&self.name),
            Quoted(&self.group_name),
            Quoted(&self.file),
            self.rule_id
        );
        let errors_name = format!("vmalert_recording_rules_errors_total{{{labels}}}");
        let samples_name = format!("vmalert_recording_rules_last_evaluation_samples{{{labels}}}");
        let errors = set.new_counter(&errors_name);
        // The rule owns its metrics.
        let rule = Arc::downgrade(self);
        set.new_gauge(&samples_name, move || rule.upgrade().map_or(0.0, |r| r.state.last().samples as f64));
        let names = vec![errors_name, samples_name];
        *self.metrics.0.write() = Some(Registered { set: Arc::clone(set), names, errors });
    }

    pub(super) fn to_api(&self) -> ApiRule {
        let settings = self.settings();
        ApiRule {
            kind: TYPE_RECORDING,
            ..ApiRule::new(&settings.expr, &settings.labels, &self.state, self.state.last())
        }
        .with_rule(self.rule_id, &self.name, &self.kind)
        .with_group(self.group_id, &self.group_name, &self.file)
    }

    pub(super) fn update_with(&self, new: &RecordingRule) {
        *self.settings.write() = new.settings();
    }

    /// Executes the rule on the time range, for backfilling. It doesn't change the state of the rule.
    pub(super) fn exec_range(&self, ctx: &Context, start: Time, end: Time) -> Result<Vec<TimeSeries>> {
        let settings = self.settings();
        let res = settings.q.query_range(ctx, &settings.expr, start, end)?;
        let mut seen = HashSet::new();
        let mut series = Vec::with_capacity(res.data.len());
        for m in res.data {
            let original = m.labels.clone();
            let ts = self.to_time_series(&settings, m);
            if !seen.insert(marshal_labels_fast(&ts.labels)) {
                let labels: Vec<String> = original.iter().map(|l| format!("{{{} {}}}", l.name, l.value)).collect();
                return Err(duplicate_error(&format!("[{}]", labels.join(" ")), &ts.labels));
            }
            series.push(ts);
        }
        Ok(series)
    }

    /// Executes the expression.
    pub(super) fn exec(&self, ctx: &Context, ts: Time, limit: i64) -> Result<Vec<TimeSeries>> {
        let mut entry = StateEntry { time: Time::now(), at: ts, ..StateEntry::default() };
        let result = self.eval(ctx, ts, limit, &mut entry);
        if let Err(e) = &result {
            entry.err = Some(format!("{e:#}"));
            if !ctx.is_canceled() {
                self.metrics.inc_errors();
            }
        }
        self.state.add(entry);
        result
    }

    fn eval(&self, ctx: &Context, ts: Time, limit: i64, entry: &mut StateEntry) -> Result<Vec<TimeSeries>> {
        let settings = self.settings();
        let result = settings.q.query(ctx, &settings.expr, ts);
        entry.duration = Time::now() - entry.time;
        let (res, req) = result.with_context(|| format!("failed to execute query {}", Quoted(&settings.expr)))?;
        entry.samples = res.data.len();
        entry.series_fetched = res.series_fetched;
        entry.curl = request_to_curl(&req);
        if settings.debug {
            infof!(
                "DEBUG recording rule {}, {}:{} ({}) at {}: query returned {} samples (series_fetched: {}, elapsed: {}, isPartial: {})",
                Quoted(&self.file),
                Quoted(&self.group_name),
                Quoted(&self.name),
                self.rule_id,
                ts.format(RFC3339),
                entry.samples,
                res.series_fetched.unwrap_or(0),
                entry.duration,
                is_partial_response(&res)
            );
        }
        let count = res.data.len();
        if limit > 0 && count as i64 > limit {
            bail!("exec exceeded limit of {limit} with {count} series");
        }
        let mut current = BTreeSet::new();
        let mut series = Vec::with_capacity(count);
        for m in res.data {
            let original = m.clone();
            let ts = self.to_time_series(&settings, m);
            if !current.insert(marshal_labels_fast(&ts.labels)) {
                return Err(duplicate_error(&show_metric(&original), &ts.labels));
            }
            series.push(ts);
        }
        let mut last = self.last_evaluation.lock();
        // Mark the series which are gone as stale.
        let marker = Sample { value: STALE_NAN, timestamp: ts.unix_millis() };
        series.extend(
            last.difference(&current)
                .map(|key| TimeSeries { labels: unmarshal_labels_fast(key), samples: vec![marker] }),
        );
        *last = current;
        Ok(series)
    }

    pub(super) fn to_time_series(&self, settings: &Settings, mut m: Metric) -> TimeSeries {
        m.set_label("__name__", &self.name);
        for (name, value) in &settings.labels {
            // An empty value has no meaning. It removes a label of the query result, as with relabeling.
            // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/10766 and
            // https://github.com/VictoriaMetrics/VictoriaMetrics/issues/9984
            if value.is_empty() {
                m.del_label(name);
                continue;
            }
            match m.labels.iter_mut().find(|l| l.name == *name) {
                Some(l) if l.value == *value => continue,
                Some(l) => l.name = format!("exported_{name}"),
                None => {}
            }
            m.add_label(name, value);
        }
        new_time_series(&m.values, &m.timestamps, m.labels)
    }
}

pub(super) fn marshal_labels_fast(labels: &[Label]) -> Vec<u8> {
    let mut dst = Vec::new();
    for l in labels {
        marshal_bytes(&mut dst, l.name.as_bytes());
        marshal_bytes(&mut dst, l.value.as_bytes());
    }
    dst
}

/// Reads what [`marshal_labels_fast`] wrote.
pub(super) fn unmarshal_labels_fast(mut b: &[u8]) -> Vec<Label> {
    let mut labels = Vec::new();
    let mut next = || {
        let (s, n) = unmarshal_bytes(b)?;
        let s = String::from_utf8_lossy(s).into_owned();
        b = &b[n..];
        Some(s)
    };
    while let (Some(name), Some(value)) = (next(), next()) {
        labels.push(Label { name, value });
    }
    labels
}

/// Whether the interval has to be the time filter, as the LogsQL expression has none.
pub(super) fn set_interval_as_time_filter(kind: &str, expr: &str) -> bool {
    if kind != "vlogs" {
        return false;
    }
    match esm_logsql::parse_stats_query(expr, 0) {
        Ok(q) => !q.has_global_time_filter(),
        Err(e) => {
            // The config parser has checked the expression.
            warnf!("BUG: the LogsQL query must be valid here; got error: {}; query=[{}]", e, expr);
            false
        }
    }
}
