//! Groups of rules.
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use anyhow::Result;
use crossbeam_channel::{Receiver, Sender, bounded, select};
use esm_gotemplate::time::{Duration, Time};
use esm_http::url::Values;
use esm_runtime::gofmt::Quoted;
use esm_runtime::metrics::{Counter, Set, Summary, register_set, unregister_set};
use esm_runtime::{infof, redact};
use esm_util::contextutil::Context;
use parking_lot::{Mutex, RwLock};

use super::flags::{EVAL_DELAY, RULE_RESULTS_LIMIT, RULE_STRIP_FILE_PATH};
use super::{AlertingRule, RecordingRule, Rule, RuleContext};
use crate::config::{self, Type};
use crate::datasource::QuerierBuilder;
use crate::esmalertutil::Fnv64;

type StringMap = BTreeMap<String, String>;

/// What a reload of the config can change.
pub(super) struct Settings {
    pub rules: Vec<Rule>,
    /// Shifts the timestamps of the requests to compensate the delay of the datasource.
    /// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/5155>
    pub eval_delay: Option<Duration>,
    /// The maximum number of results of a rule.
    pub limit: i64,
    pub concurrency: i64,
    /// Tells changes of the definition.
    pub checksum: String,
    pub debug: bool,
    pub labels: StringMap,
    pub params: Values,
    pub headers: StringMap,
    pub notifier_headers: StringMap,
    /// Whether to align the timestamps of the requests with the interval.
    pub eval_alignment: Option<bool>,
}

pub struct Group {
    pub(super) id: u64,
    pub name: String,
    pub file: String,
    pub kind: Type,
    pub(super) interval: Duration,
    pub(super) eval_offset: Option<Duration>,
    pub(super) settings: RwLock<Settings>,
    pub(super) last_evaluation: Mutex<Time>,
    /// Canceled by [`close`](Self::close).
    pub(super) done: Context,
    /// Canceled at the end of [`start`](Self::start).
    pub(super) finished: Context,
    /// New definitions of this group.
    pub(super) updates: (Sender<Arc<Group>>, Receiver<Arc<Group>>),
    /// For interrupting the evaluation in progress.
    pub(super) eval_ctx: Mutex<Option<Context>>,
    metrics: OnceLock<GroupMetrics>,
}

pub(super) struct GroupMetrics {
    set: Arc<Set>,
    pub iteration_total: Arc<Counter>,
    pub iteration_duration: Arc<Summary>,
    pub iteration_missed: Arc<Counter>,
    pub iteration_reset: Arc<Counter>,
}

/// Adds `labels` to `extra`, over which they have priority.
fn merge_labels(group: &str, rule: &str, extra: &StringMap, labels: &StringMap) -> StringMap {
    let mut merged = extra.clone();
    for (k, v) in labels {
        if let Some(previous) = merged.insert(k.clone(), v.clone()) {
            infof!(
                "label {}={} for rule {}.{} overwritten with external label {}={}",
                Quoted(k),
                Quoted(&previous),
                Quoted(group),
                Quoted(rule),
                Quoted(k),
                Quoted(v)
            );
        }
    }
    merged
}

fn new_id(cfg: &config::Group, interval: Duration) -> u64 {
    let mut h = Fnv64::default();
    h.write(cfg.file.as_bytes());
    h.write(b"\xff");
    h.write(cfg.name.as_bytes());
    h.write(cfg.kind.name().as_bytes());
    h.write(interval.to_string().as_bytes());
    if let Some(offset) = cfg.eval_offset {
        h.write(offset.to_string().as_bytes());
    }
    h.0
}

impl Group {
    /// Creates the group with its rules, which get the external `labels`.
    pub fn new(
        cfg: &config::Group,
        qb: &dyn QuerierBuilder,
        default_interval: Duration,
        labels: &StringMap,
    ) -> Arc<Group> {
        let interval = cfg.interval.filter(|i| *i != Duration::ZERO).unwrap_or(default_interval);
        let id = new_id(cfg, interval);
        // The file may be a URL. It is shown in logs, metrics and the API.
        let mut file = redact::url(&cfg.file).into_owned();
        if RULE_STRIP_FILE_PATH.get() {
            file = format!("{id}/{}", file.rsplit('/').next().unwrap_or_default());
        }
        let headers = |headers: &[config::Header]| headers.iter().map(|h| (h.key.clone(), h.value.clone())).collect();
        let request_headers = headers(&cfg.headers);
        let context = RuleContext {
            kind: &cfg.kind,
            group_id: id,
            group_name: &cfg.name,
            file: &file,
            interval,
            params: &cfg.params,
            headers: &request_headers,
            debug: cfg.debug,
        };
        let new_rule = |r: &config::Rule| {
            let mut r = r.clone();
            // The labels of the group have priority over the external ones, and those of the rule over both.
            let mut extra = labels.clone();
            if !cfg.labels.is_empty() {
                extra = merge_labels(&cfg.name, r.name(), &extra, &cfg.labels);
            }
            if !extra.is_empty() {
                r.labels = merge_labels(&cfg.name, r.name(), &extra, &r.labels);
            }
            if r.alert.is_empty() {
                Rule::Recording(RecordingRule::new(qb, &context, &r))
            } else {
                Rule::Alerting(AlertingRule::new(qb, &context, &r))
            }
        };
        let settings = Settings {
            rules: cfg.rules.iter().map(new_rule).collect(),
            eval_delay: cfg.eval_delay,
            limit: cfg.limit.unwrap_or_else(|| RULE_RESULTS_LIMIT.get()),
            concurrency: cfg.concurrency.max(1),
            checksum: cfg.checksum.clone(),
            debug: cfg.debug,
            labels: cfg.labels.clone(),
            params: cfg.params.clone(),
            notifier_headers: headers(&cfg.notifier_headers),
            eval_alignment: cfg.eval_alignment,
            headers: request_headers,
        };
        Arc::new(Group {
            id,
            name: cfg.name.clone(),
            file,
            kind: cfg.kind.clone(),
            interval,
            eval_offset: cfg.eval_offset,
            settings: RwLock::new(settings),
            last_evaluation: Mutex::default(),
            done: Context::new(),
            finished: Context::new(),
            updates: bounded(0),
            eval_ctx: Mutex::default(),
            metrics: OnceLock::new(),
        })
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn checksum(&self) -> String {
        self.settings.read().checksum.clone()
    }

    pub fn rules(&self) -> Vec<Rule> {
        self.settings.read().rules.clone()
    }

    pub fn interval(&self) -> Duration {
        self.interval
    }

    /// Takes over the settings and rules of a new definition. The rules which are in both keep their state.
    pub(super) fn apply(&self, new: &Group) -> Result<()> {
        let new = new.settings.read();
        let mut s = self.settings.write();
        let mut added: Vec<Rule> = new.rules.clone();
        let mut rules = Vec::with_capacity(added.len());
        for rule in &s.rules {
            match added.iter().position(|r| r.id() == rule.id()) {
                Some(i) => {
                    rule.update_with(&added.remove(i))?;
                    rules.push(rule.clone());
                }
                None => rule.unregister_metrics(),
            }
        }
        if let Some(m) = self.metrics.get() {
            added.iter().for_each(|r| r.register_metrics(&m.set));
        }
        rules.append(&mut added);
        *s = Settings {
            rules,
            eval_delay: new.eval_delay,
            limit: new.limit,
            concurrency: new.concurrency,
            checksum: new.checksum.clone(),
            debug: new.debug,
            labels: new.labels.clone(),
            params: new.params.clone(),
            headers: new.headers.clone(),
            notifier_headers: new.notifier_headers.clone(),
            eval_alignment: new.eval_alignment,
        };
        Ok(())
    }

    /// Makes the running group take over the new definition. It has to be [interrupted](Self::interrupt_eval) before.
    pub fn update_with(&self, new: Arc<Group>) {
        select! {
            send(self.updates.0, new) -> _ => {}
            recv(self.finished.done()) -> _ => {}
        }
    }

    /// Interrupts the evaluation in progress.
    pub fn interrupt_eval(&self) {
        let ctx = self.eval_ctx.lock().clone();
        if let Some(ctx) = ctx {
            ctx.cancel();
        }
    }

    /// Stops the group, which was started, and unregisters its metrics.
    pub fn close(&self) {
        self.done.cancel();
        self.interrupt_eval();
        let _ = self.finished.done().recv();
        if let Some(m) = self.metrics.get() {
            unregister_set(&m.set, true);
        }
    }

    /// Registers the metrics. Must be called before [`start`](Self::start).
    pub fn init(self: &Arc<Self>) {
        let set = Arc::new(Set::new());
        let labels = format!("group={}, file={}", Quoted(&self.name), Quoted(&self.file));
        let name = |name: &str| format!("{name}{{{labels}}}");
        let interval = self.interval.seconds();
        set.new_gauge(&name("vmalert_iteration_interval_seconds"), move || interval);
        // The group owns its metrics.
        let group = Arc::downgrade(self);
        set.new_gauge(&name("vmalert_group_rule_results_limit"), move || {
            group.upgrade().map_or(0.0, |g| g.settings.read().limit as f64)
        });
        let metrics = GroupMetrics {
            iteration_total: set.new_counter(&name("vmalert_iteration_total")),
            iteration_duration: set.new_summary(&name("vmalert_iteration_duration_seconds")),
            iteration_missed: set.new_counter(&name("vmalert_iteration_missed_total")),
            iteration_reset: set.new_counter(&name("vmalert_iteration_reset_total")),
            set,
        };
        self.settings.read().rules.iter().for_each(|r| r.register_metrics(&metrics.set));
        register_set(&metrics.set);
        let _ = self.metrics.set(metrics);
    }

    pub(super) fn metrics(&self) -> Option<&GroupMetrics> {
        self.metrics.get()
    }

    pub(super) fn infof(&self, msg: std::fmt::Arguments) {
        infof!(
            "group {} (file={}; interval={}; eval_offset={}; concurrency={}) {}",
            Quoted(&self.name),
            Quoted(&self.file),
            self.interval,
            self.eval_offset.map_or_else(|| "<nil>".to_owned(), |d| d.to_string()),
            self.settings.read().concurrency,
            msg
        );
    }

    /// The timestamp of the requests for an evaluation at `ts`.
    pub(super) fn adjust_req_timestamp(&self, ts: Time) -> Time {
        // With an offset the timestamp is aligned already.
        if self.eval_offset.is_some() {
            return ts;
        }
        let s = self.settings.read();
        let delay = s.eval_delay.unwrap_or_else(|| Duration(EVAL_DELAY.get().as_nanos() as i64));
        let ts = ts - delay;
        // The alignment gives results similar to those of Grafana.
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/5049
        // and https://github.com/VictoriaMetrics/VictoriaMetrics/issues/1232
        if s.eval_alignment.unwrap_or(true) { ts.truncate(self.interval) } else { ts }
    }
}

/// How long to wait before the first evaluation of the group `id`, so that the groups don't start all at once.
///
/// Without an offset it is a part of the interval, but at most `max_delay`, which depends on the ID.
pub(super) fn delay_before_start(
    id: u64,
    interval: Duration,
    eval_offset: Option<Duration>,
    ts: Time,
    max_delay: Duration,
) -> Duration {
    if let Some(mut offset) = eval_offset {
        // `eval_offset: -6m` is the same as `eval_offset: 4m` for `interval: 10m`.
        if offset < Duration::ZERO {
            offset = Duration(offset.0 + interval.0);
        }
        let point = ts.truncate(interval) + offset;
        return if point < ts { point + interval - ts } else { point - ts };
    }
    let interval = interval.min(max_delay).0;
    // Go panics here if -group.maxStartDelay is 0.
    if interval <= 0 {
        return Duration::ZERO;
    }
    let mut delay = (interval as f64 * (id as f64 / 2f64.powi(64))) as i64;
    let offset = ts.unix_nanos() % interval;
    if delay < offset {
        delay += interval;
    }
    Duration(delay - offset)
}
