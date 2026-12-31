//! The series which describe the state of alerts.
use std::collections::BTreeMap;

use esm_encoding::decimal::STALE_NAN;

use super::utils::new_time_series;
use crate::datasource::Label;
use crate::notifier::{Alert, AlertState};
use crate::remotewrite::TimeSeries;

/// The name of the series with the state of an alert.
pub(super) const ALERT_METRIC_NAME: &str = "ALERTS";
/// The name of the series with the time when an alert became active.
pub(super) const ALERT_FOR_STATE_METRIC_NAME: &str = "ALERTS_FOR_STATE";

pub(super) const ALERT_NAME_LABEL: &str = "alertname";
pub(super) const ALERT_STATE_LABEL: &str = "alertstate";
/// Added unless `-disableAlertgroupLabel` is set.
pub(super) const ALERT_GROUP_NAME_LABEL: &str = "alertgroup";

type LabelMap = BTreeMap<String, String>;

fn alerts_series(labels: &LabelMap, state: AlertState, value: f64, ts: i64) -> TimeSeries {
    // `__name__` has been dropped already.
    let mut labels: Vec<Label> =
        labels.iter().filter(|(k, _)| *k != ALERT_STATE_LABEL).map(|(k, v)| Label::new(k, v)).collect();
    labels.push(Label::new("__name__", ALERT_METRIC_NAME));
    labels.push(Label::new(ALERT_STATE_LABEL, state.to_string()));
    new_time_series(&[value], &[ts], labels)
}

fn alerts_for_state_series(labels: &LabelMap, value: f64, ts: i64) -> TimeSeries {
    let mut labels: Vec<Label> = labels.iter().map(|(k, v)| Label::new(k, v)).collect();
    labels.push(Label::new("__name__", ALERT_FOR_STATE_METRIC_NAME));
    new_time_series(&[value], &[ts], labels)
}

/// The series of an alert at `ts` in seconds.
pub(super) fn alert_to_time_series(a: &Alert, ts: i64) -> [TimeSeries; 2] {
    [alerts_series(&a.labels, a.state, 1.0, ts), alerts_for_state_series(&a.labels, a.active_at.unix_secs() as f64, ts)]
}

/// The staleness markers for an alert which isn't in `state` any more.
pub(super) fn stale_time_series(
    labels: &LabelMap,
    state: AlertState,
    ts: i64,
    with_for_state: bool,
) -> Vec<TimeSeries> {
    let mut series = vec![alerts_series(labels, state, STALE_NAN, ts)];
    if with_for_state {
        series.push(alerts_for_state_series(labels, STALE_NAN, ts));
    }
    series
}
