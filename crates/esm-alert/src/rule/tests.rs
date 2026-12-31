mod alerting_labels_test;
mod alerting_range_test;
mod alerting_tables_test;
mod alerting_test;
mod group_restore_test;
mod group_test;
mod recording_tables_test;
mod recording_test;
mod rule_test;

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::Result;
use esm_encoding::decimal::{STALE_NAN, is_stale_nan};
use esm_gotemplate::time::{Duration, Time};
use esm_util::contextutil::Context;
use parking_lot::MutexGuard;

use super::alerting::{Settings, hash};
use super::series::*;
use super::utils::new_time_series;
use super::*;
use crate::config;
use crate::datasource::faker::FakeQuerier;
use crate::datasource::{Label, Metric};
use crate::notifier::{Alert, AlertState};

/// The ID of the group `Group{Name: ..}` in the tests of Go.
const GROUP_ID: u64 = 0;

/// Serialises the tests which depend on flags, the notifiers or the skipped sleep.
fn lock_globals() -> MutexGuard<'static, ()> {
    let lock = crate::testutil::lock_globals();
    skip_rand_sleep_on_group_start(true);
    lock
}

fn strings(items: &[(&str, &str)]) -> BTreeMap<String, String> {
    items.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
}

fn labels(items: &[(&str, &str)]) -> Vec<Label> {
    items.iter().map(|(k, v)| Label::new(*k, *v)).collect()
}

fn metric(values: &[f64], timestamps: &[i64], l: &[(&str, &str)]) -> Metric {
    Metric { labels: labels(l), timestamps: timestamps.to_vec(), values: values.to_vec() }
}

/// `metricWithLabels`.
fn with_labels(l: &[(&str, &str)]) -> Metric {
    metric(&[1.0], &[1], l)
}

/// `metricWithValuesAndLabels`.
fn with_values(values: &[f64], l: &[(&str, &str)]) -> Metric {
    let timestamps: Vec<i64> = std::iter::once(1).chain(0..).take(values.len() + 1).collect();
    Metric { values: values.to_vec(), timestamps, labels: labels(l) }
}

/// Expected series, whose timestamps aren't compared.
fn series(values: &[f64], l: &[(&str, &str)]) -> TimeSeries {
    new_time_series(values, &vec![0; values.len()], labels(l))
}

/// Compares everything but the timestamps, as Go does.
#[track_caller]
fn compare_time_series(want: &[TimeSeries], got: &[TimeSeries]) {
    let values = |s: &TimeSeries| -> Vec<f64> { s.samples.iter().map(|s| s.value).collect() };
    assert_eq!(want.len(), got.len(), "{want:?} {got:?}");
    for (want, got) in want.iter().zip(got) {
        assert_eq!(want.labels, got.labels);
        assert_eq!(want.samples.len(), got.samples.len());
        for (want, got) in values(want).into_iter().zip(values(got)) {
            assert!(want == got || (is_stale_nan(want) && is_stale_nan(got)), "{want} {got}");
        }
    }
}

/// `CompareRules`.
#[track_caller]
fn compare_rules(a: &Rule, b: &Rule) {
    match (a, b) {
        (Rule::Alerting(a), Rule::Alerting(b)) => {
            let kinds = (a.kind.to_string(), b.kind.to_string());
            let (a, b) = (a.settings(), b.settings());
            assert_eq!(
                (&a.expr, a.for_, a.keep_firing_for, &a.annotations, &a.labels, a.debug),
                (&b.expr, b.for_, b.keep_firing_for, &b.annotations, &b.labels, b.debug)
            );
            assert_eq!(kinds.0, kinds.1);
        }
        (Rule::Recording(a), Rule::Recording(b)) => {
            let (a, b) = (a.settings(), b.settings());
            assert_eq!((&a.expr, &a.labels, a.debug), (&b.expr, &b.labels, b.debug));
        }
        _ => panic!("the types of {a} and {b} differ"),
    }
}

/// The settings of an empty rule.
fn settings() -> Settings {
    Settings {
        expr: String::new(),
        for_: Duration::ZERO,
        keep_firing_for: Duration::ZERO,
        labels: BTreeMap::new(),
        annotations: BTreeMap::new(),
        eval_interval: Duration::ZERO,
        debug: false,
        q: Arc::new(FakeQuerier::default()),
    }
}

fn alerting_rule(name: &str, group_name: &str, settings: Settings) -> Arc<AlertingRule> {
    Arc::new(AlertingRule {
        kind: config::Type::default(),
        rule_id: 0,
        name: name.to_owned(),
        group_id: GROUP_ID,
        group_name: group_name.to_owned(),
        file: String::new(),
        settings: parking_lot::RwLock::new(Arc::new(settings)),
        alerts: Default::default(),
        state: parking_lot::RwLock::new(Arc::new(RuleState::new(10))),
        metrics: RuleMetrics::default(),
    })
}

/// Changes the settings of the rule.
fn modify(rule: &AlertingRule, f: impl FnOnce(&mut Settings)) {
    let mut s = Settings::clone(&rule.settings());
    f(&mut s);
    *rule.settings.write() = Arc::new(s);
}

fn recording_rule(
    name: &str,
    group_name: &str,
    l: &[(&str, &str)],
    q: &FakeQuerier,
    debug: bool,
) -> Arc<RecordingRule> {
    Arc::new(RecordingRule {
        kind: config::Type::default(),
        rule_id: 0,
        name: name.to_owned(),
        group_id: GROUP_ID,
        group_name: group_name.to_owned(),
        file: String::new(),
        settings: parking_lot::RwLock::new(Arc::new(recording::Settings {
            expr: String::new(),
            labels: strings(l),
            debug,
            q: Arc::new(q.clone()),
        })),
        state: RuleState::new(10),
        last_evaluation: Default::default(),
        metrics: RuleMetrics::default(),
    })
}
