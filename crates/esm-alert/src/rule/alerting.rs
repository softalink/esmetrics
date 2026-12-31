//! Alerting rules.
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow, bail};
use esm_gotemplate::time::{Duration, RFC3339, Time};
use esm_http::httpserver::ErrorWithStatusCode;
use esm_runtime::gofmt::{Quoted, quote};
use esm_runtime::metrics::Set;
use esm_runtime::{errorf, infof, warnf};
use esm_util::contextutil::Context;
use parking_lot::RwLock;

use super::eval::alerts_fired;
use super::flags::DISABLE_ALERT_GROUP_LABEL;
use super::series::*;
use super::utils::{is_partial_response, request_to_curl};
use super::web::{ApiRule, TYPE_ALERTING, new_alert_api};
use super::{
    ERR_DUPLICATE, Registered, RemoteReadQuerier, RuleContext, RuleMetrics, RuleState, StateEntry, state_size,
};
use crate::config::{self, Type};
use crate::datasource::{Metric, Querier, QuerierBuilder};
use crate::esmalertutil::Fnv64;
use crate::notifier::{Alert, AlertState, AlertTplData, exec_template};
use crate::remotewrite::TimeSeries;
use crate::templates::QueryFn;

/// For how long a resolved alert is kept, and so sent to the notifiers again.
const RESOLVED_RETENTION: Duration = Duration(15 * Duration::MINUTE.0);

type LabelMap = BTreeMap<String, String>;

/// What a reload of the config can change.
#[derive(Clone)]
pub(super) struct Settings {
    pub expr: String,
    pub for_: Duration,
    pub keep_firing_for: Duration,
    pub labels: LabelMap,
    pub annotations: LabelMap,
    pub eval_interval: Duration,
    pub debug: bool,
    pub q: Arc<dyn Querier>,
}

pub struct AlertingRule {
    pub kind: Type,
    pub rule_id: u64,
    pub name: String,
    pub group_id: u64,
    pub group_name: String,
    pub file: String,
    pub(super) settings: RwLock<Arc<Settings>>,
    /// The active alerts by the hash of their labels.
    pub(super) alerts: RwLock<BTreeMap<u64, Alert>>,
    pub(super) state: RwLock<Arc<RuleState>>,
    pub(super) metrics: RuleMetrics,
}

/// The labels of an alert.
#[derive(Default)]
pub(super) struct LabelSet {
    /// The labels of the series together with the extra ones, such as those of the group. In case of conflicts the
    /// former win. They are for the templates of annotations.
    pub origin: LabelMap,
    /// The same, but the extra ones win and the others get the prefix `exported_`. They are for the alert and its series.
    /// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/5161>
    pub processed: LabelMap,
}

impl LabelSet {
    fn add(&mut self, name: &str, value: &str) {
        // An empty value has no meaning. It removes a label of the query result, as with relabeling.
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/10766 and
        // https://github.com/VictoriaMetrics/VictoriaMetrics/issues/9984
        if value.is_empty() {
            self.processed.remove(name);
            return;
        }
        self.processed.insert(name.to_owned(), value.to_owned());
        match self.origin.get(name) {
            None => {
                self.origin.insert(name.to_owned(), value.to_owned());
            }
            Some(original) if original != value => {
                self.processed.insert(format!("exported_{name}"), original.clone());
            }
            Some(_) => {}
        }
    }
}

/// The hash of labels without the metric name, which Prometheus drops for alerts too.
pub(super) fn hash(labels: &LabelMap) -> u64 {
    let mut h = Fnv64::default();
    for (k, v) in labels.iter().filter(|(k, _)| *k != "__name__") {
        h.write(k.as_bytes());
        h.write(v.as_bytes());
        h.write(b"\xff");
    }
    h.0
}

fn first_value(m: &Metric) -> f64 {
    m.values.first().copied().unwrap_or(0.0)
}

/// A map as `%v` prints it.
fn show_map(m: &LabelMap) -> String {
    let members: Vec<String> = m.iter().map(|(k, v)| format!("{k}:{v}")).collect();
    format!("map[{}]", members.join(" "))
}

/// The templated labels and annotations of a series.
struct Expanded {
    labels: LabelSet,
    annotations: LabelMap,
}

impl AlertingRule {
    pub(super) fn new(qb: &dyn QuerierBuilder, group: &RuleContext, cfg: &config::Rule) -> Arc<AlertingRule> {
        let (q, debug) = group.querier(qb, cfg);
        Arc::new(AlertingRule {
            kind: group.kind.clone(),
            rule_id: cfg.id,
            name: cfg.alert.clone(),
            group_id: group.group_id,
            group_name: group.group_name.to_owned(),
            file: group.file.to_owned(),
            settings: RwLock::new(Arc::new(Settings {
                expr: cfg.expr.clone(),
                for_: cfg.for_.unwrap_or_default(),
                keep_firing_for: cfg.keep_firing_for.unwrap_or_default(),
                labels: cfg.labels.clone(),
                annotations: cfg.annotations.clone(),
                eval_interval: group.interval,
                debug,
                q,
            })),
            alerts: RwLock::default(),
            state: RwLock::new(Arc::new(RuleState::new(state_size(cfg)))),
            metrics: RuleMetrics::default(),
        })
    }

    pub(super) fn settings(&self) -> Arc<Settings> {
        Arc::clone(&self.settings.read())
    }

    pub(super) fn state(&self) -> Arc<RuleState> {
        Arc::clone(&self.state.read())
    }

    pub(super) fn register_metrics(self: &Arc<Self>, set: &Arc<Set>) {
        let labels = format!(
            "alertname={}, group={}, file={}, id=\"{}\"",
            Quoted(&self.name),
            Quoted(&self.group_name),
            Quoted(&self.file),
            self.rule_id
        );
        let mut names = Vec::new();
        let mut gauge = |name: &str, f: fn(&AlertingRule) -> f64| {
            let name = format!("{name}{{{labels}}}");
            // The rule owns its metrics.
            let rule = Arc::downgrade(self);
            set.new_gauge(&name, move || rule.upgrade().map_or(0.0, |r| f(&r)));
            names.push(name);
        };
        gauge("vmalert_alerts_pending", |r| r.count(AlertState::Pending));
        gauge("vmalert_alerts_firing", |r| r.count(AlertState::Firing));
        gauge("vmalert_alerting_rules_last_evaluation_samples", |r| r.state().last().samples as f64);
        gauge("vmalert_alerting_rules_last_evaluation_series_fetched", |r| {
            let last = r.state().last();
            match last.series_fetched {
                // The datasource doesn't support it.
                None => -1.0,
                // `alert: 0.95` reads no series, but returns one.
                Some(0) => last.samples as f64,
                Some(n) => n as f64,
            }
        });
        let errors_name = format!("vmalert_alerting_rules_errors_total{{{labels}}}");
        let errors = set.new_counter(&errors_name);
        names.push(errors_name);
        *self.metrics.0.write() = Some(Registered { set: Arc::clone(set), names, errors });
    }

    fn count(&self, state: AlertState) -> f64 {
        self.alerts.read().values().filter(|a| a.state == state).count() as f64
    }

    pub(super) fn to_api(&self) -> ApiRule {
        let (settings, state) = (self.settings(), self.state());
        let last = state.last();
        let alerts: Vec<_> = self
            .alerts
            .read()
            .values()
            .filter(|a| a.state != AlertState::Inactive)
            .map(|a| new_alert_api(self, a))
            .collect();
        let firing = AlertState::Firing.to_string();
        let shown_state = if alerts.is_empty() {
            AlertState::Inactive
        } else if alerts.iter().any(|a| a.state == firing) {
            AlertState::Firing
        } else {
            AlertState::Pending
        };
        ApiRule {
            kind: TYPE_ALERTING,
            duration: settings.for_.seconds(),
            keep_firing_for: settings.keep_firing_for.seconds(),
            annotations: settings.annotations.clone(),
            state: shown_state.to_string(),
            alerts,
            ..ApiRule::new(&settings.expr, &settings.labels, &state, last)
        }
        .with_rule(self.rule_id, &self.name, &self.kind)
        .with_group(self.group_id, &self.group_name, &self.file)
        .with_debug(settings.debug)
    }

    /// The active alerts.
    pub fn get_alerts(&self) -> Vec<Alert> {
        self.alerts.read().values().cloned().collect()
    }

    /// Copies the settings. The alerts are updated by the next evaluations.
    pub(super) fn update_with(&self, new: &AlertingRule) {
        *self.settings.write() = new.settings();
        *self.state.write() = new.state();
    }

    /// The expression of the rule.
    pub fn expr(&self) -> String {
        self.settings().expr.clone()
    }

    fn debugf(&self, settings: &Settings, at: Time, alert: Option<&Alert>, msg: std::fmt::Arguments) {
        if !settings.debug {
            return;
        }
        let alert = alert.map_or_else(String::new, |a| {
            let labels: Vec<String> = a.labels.iter().map(|(k, v)| format!("{k}={}", Quoted(v))).collect();
            format!("alert {} {{{}}} ", a.id, labels.join(","))
        });
        infof!(
            "DEBUG alerting rule {}, {}:{} ({}) at {}: {}{}",
            Quoted(&self.file),
            Quoted(&self.group_name),
            Quoted(&self.name),
            self.rule_id,
            at.format(RFC3339),
            alert,
            msg
        );
    }

    /// The labels for the series, and the error of their templates.
    pub(super) fn to_labels(&self, settings: &Settings, m: &Metric, query: Option<QueryFn>) -> (LabelSet, Result<()>) {
        let mut ls = LabelSet::default();
        for l in &m.labels {
            ls.origin.insert(l.name.clone(), l.value.clone());
            // Drop __name__ to be consistent with Prometheus.
            if l.name != "__name__" {
                ls.processed.insert(l.name.clone(), l.value.clone());
            }
        }
        // Labels support only a few variables, as others could break the state of alerts or cause a high cardinality.
        let data = AlertTplData {
            labels: ls.origin.clone(),
            value: first_value(m),
            expr: settings.expr.clone(),
            ..AlertTplData::default()
        };
        let (extra, result) = exec_template(query, &settings.labels, data);
        extra.iter().for_each(|(k, v)| ls.add(k, v));
        if !self.name.is_empty() {
            ls.add(ALERT_NAME_LABEL, &self.name);
        }
        if !DISABLE_ALERT_GROUP_LABEL.get() && !self.group_name.is_empty() {
            ls.add(ALERT_GROUP_NAME_LABEL, &self.group_name);
        }
        (ls, result.context("failed to expand label templates"))
    }

    /// Executes the rule on the time range like [`exec`](Self::exec). Consecutive calls need consecutive ranges, since they
    /// build upon the state of the previous one.
    pub(super) fn exec_range(&self, ctx: &Context, start: Time, end: Time) -> Result<Vec<TimeSeries>> {
        let settings = self.settings();
        let res = settings.q.query_range(ctx, &settings.expr, start, end)?;
        let query: QueryFn = Arc::new(|_| {
            warnf!("`query` template isn't supported in replay mode, mocked data is used");
            // Allows for the usual template {{ query <$expr> | first | value }}
            Ok(vec![Metric { timestamps: vec![0], values: vec![f64::NAN], ..Metric::default() }])
        });
        let mut series = Vec::new();
        let mut held = BTreeMap::new();
        for m in &res.data {
            let (ls, result) = self.to_labels(&settings, m, Some(Arc::clone(&query)));
            result?;
            let id = hash(&ls.processed);
            let mut a = self.new_alert(&settings, m, Time::default(), ls.processed, LabelMap::new());
            let mut previous = Time::default();
            for &ts in &m.timestamps {
                let at = Time::unix(ts, 0);
                // Restore the state of the previous range.
                if at == start
                    && let Some(held) = self.alerts.read().get(&id)
                {
                    a = held.clone();
                    previous = at;
                }
                if at - previous > settings.eval_interval {
                    // There is a gap between the points.
                    a.state = AlertState::Pending;
                    a.active_at = at;
                    a.start = Time::default();
                } else if at - a.active_at >= settings.for_ && a.state != AlertState::Firing {
                    a.state = AlertState::Firing;
                    a.start = at;
                }
                previous = at;
                if settings.for_ == Duration::ZERO {
                    // Rules with `for: 0` are always firing when they have a value.
                    a.state = AlertState::Firing;
                }
                series.extend(alert_to_time_series(&a, ts));
                // Keep the state for the next range.
                if settings.for_ > Duration::ZERO && at == end {
                    held.insert(id, a.clone());
                }
            }
        }
        if !held.is_empty() {
            *self.alerts.write() = held;
        }
        Ok(series)
    }

    /// Executes the expression, and updates the alerts with the result.
    pub(super) fn exec(
        &self,
        ctx: &Context,
        ts: Time,
        limit: i64,
        remote_read: Option<RemoteReadQuerier>,
    ) -> Result<Vec<TimeSeries>> {
        let mut entry = StateEntry { time: Time::now(), at: ts, ..StateEntry::default() };
        let result = self.eval(ctx, ts, limit, remote_read, &mut entry);
        if entry.err.is_some() && !ctx.is_canceled() {
            self.metrics.inc_errors();
        }
        self.state().add(entry);
        result
    }

    fn eval(
        &self,
        ctx: &Context,
        ts: Time,
        limit: i64,
        remote_read: Option<RemoteReadQuerier>,
        entry: &mut StateEntry,
    ) -> Result<Vec<TimeSeries>> {
        let settings = self.settings();
        let result = settings.q.query(ctx, &settings.expr, ts);
        entry.duration = Time::now() - entry.time;
        if let Err(e) = &result {
            // Go keeps the error without the context here.
            entry.err = Some(format!("{e:#}"));
            entry.err_status = e.downcast_ref::<ErrorWithStatusCode>().map(|e| e.status_code);
        }
        let (res, req) = result.with_context(|| format!("failed to execute query {}", Quoted(&settings.expr)))?;
        entry.samples = res.data.len();
        entry.series_fetched = res.series_fetched;
        entry.curl = request_to_curl(&req);
        let is_partial = is_partial_response(&res);
        let fetched = res.series_fetched.unwrap_or(0);
        let (samples, elapsed) = (entry.samples, entry.duration);
        self.debugf(
            &settings,
            ts,
            None,
            format_args!(
                "query returned {samples} series (series_fetched: {fetched}, elapsed: {elapsed}, isPartial: {is_partial})"
            ),
        );
        // The templates may execute queries, which take a while, so they go before the lock of the alerts.
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/6079
        let expanded = self.expand_templates(ctx, &settings, &res.data, ts, is_partial, entry);
        let updated = self.update_alerts(&settings, &res.data, expanded, ts);
        let updated = updated.inspect_err(|e| entry.err = Some(format!("{e:#}")))?;
        if let Some(remote_read) = remote_read
            && let Err(e) = self.restore(ctx, &settings, &*remote_read(settings.debug), ts)
        {
            // The evaluation goes on.
            errorf!(
                "error while restoring ruleState for group {}(file {}) rule {}: {:#}",
                Quoted(&self.group_name),
                Quoted(&self.file),
                Quoted(&self.name),
                e
            );
        }
        let (mut series, active) = self.change_states(&settings, &updated, ts);
        if limit > 0 && active as i64 > limit {
            self.alerts.write().clear();
            let e = format!("exec exceeded limit of {limit} with {active} alerts");
            entry.err = Some(e.clone());
            bail!(e);
        }
        series.extend(self.to_time_series(ts.unix_secs()));
        Ok(series)
    }

    /// Errors of templates are logged and kept in `entry`, while their text becomes the result.
    fn expand_templates(
        &self,
        ctx: &Context,
        settings: &Settings,
        data: &[Metric],
        ts: Time,
        is_partial: bool,
        entry: &mut StateEntry,
    ) -> Vec<Expanded> {
        let (q, query_ctx) = (Arc::clone(&settings.q), ctx.clone());
        let query: QueryFn = Arc::new(move |query| Ok(q.query(&query_ctx, query, ts)?.0.data));
        let mut check = |result: Result<()>| {
            if let Err(e) = result {
                let e = format!("{e:#}");
                errorf!("got templating error in rule {}: {}", self.name, Quoted(&e));
                entry.err = Some(e);
            }
        };
        let expand = |m: &Metric| {
            let (labels, result) = self.to_labels(settings, m, Some(Arc::clone(&query)));
            check(result);
            let id = hash(&labels.processed);
            // An alert which was triggered before keeps its time.
            let active_at = match self.alerts.read().get(&id) {
                Some(a) if a.state != AlertState::Inactive => a.active_at,
                _ => ts,
            };
            let data = AlertTplData {
                value: first_value(m),
                kind: self.kind.to_string(),
                labels: labels.origin.clone(),
                expr: settings.expr.clone(),
                interval: settings.eval_interval,
                alert_id: id,
                group_id: self.group_id,
                active_at,
                for_: settings.for_,
                is_partial,
            };
            let (annotations, result) = exec_template(Some(Arc::clone(&query)), &settings.annotations, data);
            check(result.context("failed to expand annotation templates"));
            Expanded { labels, annotations }
        };
        data.iter().map(expand).collect()
    }

    /// Creates and updates the alerts for the series. Returns their IDs.
    fn update_alerts(
        &self,
        settings: &Settings,
        data: &[Metric],
        expanded: Vec<Expanded>,
        ts: Time,
    ) -> Result<HashSet<u64>> {
        let mut alerts = self.alerts.write();
        alerts.retain(|_, a| {
            let is_expired = a.state == AlertState::Inactive && ts - a.resolved_at > RESOLVED_RETENTION;
            if is_expired {
                self.debugf(settings, ts, Some(a), format_args!("deleted as inactive"));
            }
            !is_expired
        });
        let mut updated = HashSet::new();
        for (m, Expanded { labels, annotations }) in data.iter().zip(expanded) {
            let id = hash(&labels.processed);
            if !updated.insert(id) {
                // Series may become equal without `__name__`.
                return Err(anyhow!(ERR_DUPLICATE).context(format!("labels {}", show_map(&labels.processed))));
            }
            if let Some(a) = alerts.get_mut(&id) {
                if a.state == AlertState::Inactive {
                    // It was resolved less than RESOLVED_RETENTION ago.
                    a.state = AlertState::Pending;
                    a.active_at = ts;
                    self.debugf(settings, ts, Some(a), format_args!("INACTIVE => PENDING"));
                }
                a.value = first_value(m);
                a.interval = settings.eval_interval;
                a.annotations = annotations;
                a.keep_firing_since = Time::default();
                continue;
            }
            let mut a = self.new_alert(settings, m, ts, labels.processed, annotations);
            a.id = id;
            a.state = AlertState::Pending;
            self.debugf(settings, ts, Some(&a), format_args!("created in state PENDING"));
            alerts.insert(id, a);
        }
        Ok(updated)
    }

    /// Resolves the alerts which weren't updated, and fires those which are pending for long enough. Returns staleness
    /// markers and the number of active alerts.
    fn change_states(&self, settings: &Settings, updated: &HashSet<u64>, ts: Time) -> (Vec<TimeSeries>, usize) {
        let mut series = Vec::new();
        let mut active = 0;
        let now = ts.unix_secs();
        self.alerts.write().retain(|id, a| {
            let debugf = |a: &Alert, msg: std::fmt::Arguments| self.debugf(settings, ts, Some(a), msg);
            if !updated.contains(id) && a.state == AlertState::Pending {
                series.extend(stale_time_series(&a.labels, AlertState::Pending, now, true));
                debugf(a, format_args!("PENDING => DELETED: is absent in current evaluation round"));
                return false;
            }
            if !updated.contains(id) && a.state == AlertState::Firing {
                let keep = settings.keep_firing_for;
                if keep > Duration::ZERO && a.keep_firing_since.is_zero() {
                    a.keep_firing_since = ts;
                }
                if ts - a.keep_firing_since >= keep {
                    a.state = AlertState::Inactive;
                    a.resolved_at = ts;
                    series.extend(stale_time_series(&a.labels, AlertState::Firing, now, true));
                    debugf(a, format_args!("FIRING => INACTIVE: is absent in current evaluation round"));
                    return true;
                }
                let since = a.keep_firing_since;
                debugf(a, format_args!("KEEP_FIRING: will keep firing for {:.6}s since {since}", keep.seconds()));
            }
            active += 1;
            if a.state == AlertState::Pending && ts - a.active_at >= settings.for_ {
                a.state = AlertState::Firing;
                a.start = ts;
                alerts_fired().inc();
                if settings.for_ > Duration::ZERO {
                    series.extend(stale_time_series(&a.labels, AlertState::Pending, now, false));
                }
                let (elapsed, since) = (ts - a.active_at, a.active_at);
                debugf(a, format_args!("PENDING => FIRING: {elapsed} since becoming active at {since}"));
            }
            true
        });
        (series, active)
    }

    /// `ALERTS` and `ALERTS_FOR_STATE` of the active alerts at `ts` in seconds.
    pub(super) fn to_time_series(&self, ts: i64) -> Vec<TimeSeries> {
        let alerts = self.alerts.read();
        alerts.values().filter(|a| a.state != AlertState::Inactive).flat_map(|a| alert_to_time_series(a, ts)).collect()
    }

    pub(super) fn new_alert(
        &self,
        settings: &Settings,
        m: &Metric,
        active_at: Time,
        labels: LabelMap,
        annotations: LabelMap,
    ) -> Alert {
        Alert {
            group_id: self.group_id,
            name: self.name.clone(),
            kind: self.kind.to_string(),
            expr: settings.expr.clone(),
            interval: settings.eval_interval,
            for_: settings.for_,
            active_at,
            value: first_value(m),
            labels,
            annotations,
            ..Alert::default()
        }
    }

    /// Restores `active_at` of the pending alerts from the series `ALERTS_FOR_STATE`, if the rule has a `for`.
    fn restore(&self, ctx: &Context, settings: &Settings, q: &dyn Querier, ts: Time) -> Result<()> {
        if settings.for_ < Duration(1) || self.alerts.read().is_empty() {
            return Ok(());
        }
        let mut filters = vec![format!("{ALERT_NAME_LABEL}={}", quote(&self.name))];
        if !DISABLE_ALERT_GROUP_LABEL.get() {
            filters.insert(0, format!("{ALERT_GROUP_NAME_LABEL}={}", quote(&self.group_name)));
        }
        // Templated labels are left out of the filter, since the hashes are compared anyway.
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/9305
        let is_template = |v: &str| v.contains("{{") && v.contains("}}");
        filters
            .extend(settings.labels.iter().filter(|(_, v)| !is_template(v)).map(|(k, v)| format!("{k}={}", quote(v))));
        // A plain selector accounts for staleness markers, and works with Prometheus as -remoteRead.url.
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/11574
        let expr = format!("{ALERT_FOR_STATE_METRIC_NAME}{{{}}}", filters.join(","));
        let (res, _) =
            q.query(ctx, &expr, ts).with_context(|| format!("failed to execute restore query {}", Quoted(&expr)))?;
        if res.data.is_empty() {
            self.debugf(settings, ts, None, format_args!("no response was received from restore query"));
            return Ok(());
        }
        let mut alerts = self.alerts.write();
        for m in &res.data {
            let labels = m.labels.iter().map(|l| (l.name.clone(), l.value.clone())).collect();
            let Some(a) = alerts.get_mut(&hash(&labels)) else { continue };
            if a.restored || a.state != AlertState::Pending {
                continue;
            }
            a.active_at = Time::unix(first_value(m) as i64, 0);
            a.restored = true;
            infof!("alert {} ({}) restored to state at {}", Quoted(&a.name), a.id, a.active_at);
        }
        Ok(())
    }

    /// The alerts for the notifiers.
    pub(super) fn alerts_to_send(&self, resolve_duration: Duration, resend_delay: Duration) -> Vec<Alert> {
        let now = Time::now();
        let needs_sending = |a: &Alert| match a.state {
            AlertState::Pending => false,
            AlertState::Firing if a.end < a.last_sent => true,
            AlertState::Inactive if a.resolved_at > a.last_sent => true,
            _ => a.last_sent + resend_delay < now,
        };
        let mut alerts = self.alerts.write();
        let send = |a: &mut Alert| {
            a.end = if a.state == AlertState::Inactive { a.resolved_at } else { now + resolve_duration };
            a.last_sent = now;
            a.clone()
        };
        alerts.values_mut().filter(|a| needs_sending(a)).map(send).collect()
    }
}
