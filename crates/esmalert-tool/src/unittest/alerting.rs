//! The cases of `alert_rule_test`.
use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::anyhow;
use esm_alert::datasource::convert_to_labels;
use esm_alert::notifier::AlertState;
use esm_alert::rule::{Group, Rule};
use esm_gotemplate::time::Duration;

use super::file::{ExpAlert, TestGroup};
use super::types::{LabelAndAnnotation, alerts_string, indent_lines};

/// The expected alerts by the group and the name of the alert.
type Expected<'a> = BTreeMap<(&'a str, &'a str), &'a [ExpAlert]>;

/// The expected alerts by the evaluation time.
pub(super) fn expected_alerts(tg: &TestGroup) -> BTreeMap<Duration, Expected<'_>> {
    let mut expected: BTreeMap<Duration, Expected<'_>> = BTreeMap::new();
    for t in &tg.alert_rule_tests {
        let at_time = expected.entry(t.eval_time.unwrap_or_default()).or_default();
        at_time.insert((&t.group_name, &t.alert_name), &t.exp_alerts);
    }
    expected
}

/// The firing alerts called `alert_name` of the groups called `group_name`, which is empty if the label is disabled.
fn firing_alerts(
    groups: &[Arc<Group>],
    group_name: &str,
    alert_name: &str,
    disable_alertgroup_label: bool,
) -> Vec<LabelAndAnnotation> {
    let groups = groups.iter().filter(|g| disable_alertgroup_label || g.name == group_name);
    let mut result = Vec::new();
    for rule in groups.flat_map(|g| g.rules()) {
        let Rule::Alerting(rule) = rule else { continue };
        if rule.name != alert_name {
            continue;
        }
        for mut alert in rule.get_alerts().into_iter().filter(|a| a.state == AlertState::Firing) {
            if disable_alertgroup_label {
                alert.labels.remove("alertgroup");
            }
            let annotations = convert_to_labels(&alert.annotations);
            result.push(LabelAndAnnotation { labels: convert_to_labels(&alert.labels), annotations });
        }
    }
    result.sort();
    result
}

/// The errors of the alerts at `time` which differ from the expected ones.
pub(super) fn check_alerts(
    tg: &TestGroup,
    groups: &[Arc<Group>],
    time: Duration,
    expected: &Expected<'_>,
    disable_alertgroup_label: bool,
) -> Vec<anyhow::Error> {
    let mut errors = Vec::new();
    for ((group_name, alert_name), alerts) in expected {
        let want = |a: &ExpAlert| {
            let mut labels = a.labels.clone();
            // vmalert adds these labels.
            if !disable_alertgroup_label {
                labels.insert("alertgroup".to_owned(), (*group_name).to_owned());
            }
            labels.insert("alertname".to_owned(), (*alert_name).to_owned());
            LabelAndAnnotation { labels: convert_to_labels(&labels), annotations: convert_to_labels(&a.annotations) }
        };
        let mut want: Vec<LabelAndAnnotation> = alerts.iter().map(want).collect();
        want.sort();
        let got = firing_alerts(groups, group_name, alert_name, disable_alertgroup_label);
        if want == got {
            continue;
        }
        let title = if tg.name.is_empty() { String::new() } else { format!("testGroupName: {},\n", tg.name) };
        let text = |alerts: &[LabelAndAnnotation]| indent_lines(&alerts_string(alerts), "            ");
        errors.push(anyhow!(
            "\n{title}    groupname: {group_name}, alertname: {alert_name}, time: {time}, \n        exp:{}, \n        got:{} ",
            text(&want),
            text(&got)
        ));
    }
    errors
}
