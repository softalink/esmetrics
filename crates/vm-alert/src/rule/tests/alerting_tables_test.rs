//! The tables of `alerting_test.go`, which a script converted.
use super::alerting_test::{check_exec, new_rule, start_ts, with_custom_fields};
use super::*;

/// The time between the steps.
pub(super) const STEP: Duration = Duration(5 * Duration::MILLISECOND.0);

#[test]
fn alerting_rule_to_time_series() {
    let timestamp = Time::now();
    let f = |rule: &Arc<AlertingRule>, alert: Alert, want: Vec<TimeSeries>| {
        rule.alerts.write().insert(alert.id, alert);
        compare_time_series(&want, &rule.to_time_series(timestamp.unix_secs()));
    };

    f(
        &new_rule("instant", Duration::ZERO),
        Alert { state: AlertState::Firing, active_at: timestamp + Duration::SECOND, ..Alert::default() },
        vec![
            series(&[1.0], &[("__name__", ALERT_METRIC_NAME), (ALERT_STATE_LABEL, "firing")]),
            series(
                &[(timestamp + Duration(Duration::SECOND.0)).unix_secs() as f64],
                &[("__name__", ALERT_FOR_STATE_METRIC_NAME)],
            ),
        ],
    );

    f(
        &new_rule("instant extra labels", Duration::ZERO),
        Alert {
            state: AlertState::Firing,
            active_at: timestamp + Duration::SECOND,
            labels: strings(&[("job", "foo"), ("instance", "bar")]),
            ..Alert::default()
        },
        vec![
            series(
                &[1.0],
                &[("__name__", ALERT_METRIC_NAME), (ALERT_STATE_LABEL, "firing"), ("job", "foo"), ("instance", "bar")],
            ),
            series(
                &[(timestamp + Duration(Duration::SECOND.0)).unix_secs() as f64],
                &[("__name__", ALERT_FOR_STATE_METRIC_NAME), ("job", "foo"), ("instance", "bar")],
            ),
        ],
    );

    f(
        &new_rule("instant labels override", Duration::ZERO),
        Alert {
            state: AlertState::Firing,
            active_at: timestamp + Duration::SECOND,
            labels: strings(&[(ALERT_STATE_LABEL, "foo")]),
            ..Alert::default()
        },
        vec![
            series(&[1.0], &[("__name__", ALERT_METRIC_NAME), (ALERT_STATE_LABEL, "firing")]),
            series(
                &[(timestamp + Duration(Duration::SECOND.0)).unix_secs() as f64],
                &[("__name__", ALERT_FOR_STATE_METRIC_NAME), (ALERT_STATE_LABEL, "foo")],
            ),
        ],
    );

    f(
        &new_rule("for", Duration::SECOND),
        Alert { state: AlertState::Firing, active_at: timestamp + Duration::SECOND, ..Alert::default() },
        vec![
            series(&[1.0], &[("__name__", ALERT_METRIC_NAME), (ALERT_STATE_LABEL, "firing")]),
            series(
                &[(timestamp + Duration(Duration::SECOND.0)).unix_secs() as f64],
                &[("__name__", ALERT_FOR_STATE_METRIC_NAME)],
            ),
        ],
    );

    f(
        &new_rule("for pending", Duration(10 * Duration::SECOND.0)),
        Alert { state: AlertState::Pending, active_at: timestamp + Duration::SECOND, ..Alert::default() },
        vec![
            series(&[1.0], &[("__name__", ALERT_METRIC_NAME), (ALERT_STATE_LABEL, "pending")]),
            series(
                &[(timestamp + Duration(Duration::SECOND.0)).unix_secs() as f64],
                &[("__name__", ALERT_FOR_STATE_METRIC_NAME)],
            ),
        ],
    );
}

#[test]
fn alerting_rule_exec() {
    let _lock = lock_globals();
    check_exec(&new_rule("empty", Duration::ZERO), vec![], Vec::new(), Vec::new());

    check_exec(
        &new_rule("empty_labels", Duration::ZERO),
        vec![vec![metric(&[1.0], &[1], &[])]],
        vec![(0, vec![(&[], Alert { state: AlertState::Firing, ..Alert::default() })])],
        vec![(
            0,
            vec![
                series(
                    &[1.0],
                    &[("__name__", ALERT_METRIC_NAME), ("alertname", "empty_labels"), ("alertstate", "firing")],
                ),
                series(
                    &[(start_ts() + Duration(0)).unix_secs() as f64],
                    &[("__name__", ALERT_FOR_STATE_METRIC_NAME), ("alertname", "empty_labels")],
                ),
            ],
        )],
    );

    check_exec(
        &new_rule("single-firing=>inactive=>firing=>inactive=>inactive", Duration::ZERO),
        vec![vec![with_labels(&[("name", "foo")])], vec![], vec![with_labels(&[("name", "foo")])], vec![], vec![]],
        vec![
            (0, vec![(&[("name", "foo")], Alert { state: AlertState::Firing, ..Alert::default() })]),
            (1, vec![(&[("name", "foo")], Alert { state: AlertState::Inactive, ..Alert::default() })]),
            (2, vec![(&[("name", "foo")], Alert { state: AlertState::Firing, ..Alert::default() })]),
            (3, vec![(&[("name", "foo")], Alert { state: AlertState::Inactive, ..Alert::default() })]),
            (4, vec![(&[("name", "foo")], Alert { state: AlertState::Inactive, ..Alert::default() })]),
        ],
        vec![
            (
                0,
                vec![
                    series(
                        &[1.0],
                        &[
                            ("__name__", ALERT_METRIC_NAME),
                            ("alertname", "single-firing=>inactive=>firing=>inactive=>inactive"),
                            ("alertstate", "firing"),
                            ("name", "foo"),
                        ],
                    ),
                    series(
                        &[(start_ts() + Duration(0)).unix_secs() as f64],
                        &[
                            ("__name__", ALERT_FOR_STATE_METRIC_NAME),
                            ("alertname", "single-firing=>inactive=>firing=>inactive=>inactive"),
                            ("name", "foo"),
                        ],
                    ),
                ],
            ),
            (
                1,
                vec![
                    series(
                        &[STALE_NAN],
                        &[
                            ("__name__", ALERT_METRIC_NAME),
                            ("alertname", "single-firing=>inactive=>firing=>inactive=>inactive"),
                            ("alertstate", "firing"),
                            ("name", "foo"),
                        ],
                    ),
                    series(
                        &[STALE_NAN],
                        &[
                            ("__name__", ALERT_FOR_STATE_METRIC_NAME),
                            ("alertname", "single-firing=>inactive=>firing=>inactive=>inactive"),
                            ("name", "foo"),
                        ],
                    ),
                ],
            ),
            (
                2,
                vec![
                    series(
                        &[1.0],
                        &[
                            ("__name__", ALERT_METRIC_NAME),
                            ("alertname", "single-firing=>inactive=>firing=>inactive=>inactive"),
                            ("alertstate", "firing"),
                            ("name", "foo"),
                        ],
                    ),
                    series(
                        &[(start_ts() + Duration(2 * STEP.0)).unix_secs() as f64],
                        &[
                            ("__name__", ALERT_FOR_STATE_METRIC_NAME),
                            ("alertname", "single-firing=>inactive=>firing=>inactive=>inactive"),
                            ("name", "foo"),
                        ],
                    ),
                ],
            ),
        ],
    );

    check_exec(
        &new_rule("single-firing=>inactive=>firing=>inactive=>inactive=>firing", Duration::ZERO),
        vec![
            vec![with_labels(&[("name", "foo")])],
            vec![],
            vec![with_labels(&[("name", "foo")])],
            vec![],
            vec![],
            vec![with_labels(&[("name", "foo")])],
        ],
        vec![
            (0, vec![(&[("name", "foo")], Alert { state: AlertState::Firing, ..Alert::default() })]),
            (1, vec![(&[("name", "foo")], Alert { state: AlertState::Inactive, ..Alert::default() })]),
            (2, vec![(&[("name", "foo")], Alert { state: AlertState::Firing, ..Alert::default() })]),
            (3, vec![(&[("name", "foo")], Alert { state: AlertState::Inactive, ..Alert::default() })]),
            (4, vec![(&[("name", "foo")], Alert { state: AlertState::Inactive, ..Alert::default() })]),
            (5, vec![(&[("name", "foo")], Alert { state: AlertState::Firing, ..Alert::default() })]),
        ],
        Vec::new(),
    );

    check_exec(
        &new_rule("multiple-firing", Duration::ZERO),
        vec![vec![with_labels(&[("name", "foo")]), with_labels(&[("name", "foo1")]), with_labels(&[("name", "foo2")])]],
        vec![(
            0,
            vec![
                (&[("name", "foo")], Alert { state: AlertState::Firing, ..Alert::default() }),
                (&[("name", "foo1")], Alert { state: AlertState::Firing, ..Alert::default() }),
                (&[("name", "foo2")], Alert { state: AlertState::Firing, ..Alert::default() }),
            ],
        )],
        Vec::new(),
    );

    // 1: fire first alert
    // 2: fire second alert, set first inactive
    // 3: fire third alert, set second inactive
    check_exec(
        &new_rule("multiple-steps-firing", Duration::ZERO),
        vec![
            vec![with_labels(&[("name", "foo")])],
            vec![with_labels(&[("name", "foo1")])],
            vec![with_labels(&[("name", "foo2")])],
        ],
        vec![
            (0, vec![(&[("name", "foo")], Alert { state: AlertState::Firing, ..Alert::default() })]),
            (
                1,
                vec![
                    (&[("name", "foo")], Alert { state: AlertState::Inactive, ..Alert::default() }),
                    (&[("name", "foo1")], Alert { state: AlertState::Firing, ..Alert::default() }),
                ],
            ),
            (
                2,
                vec![
                    (&[("name", "foo")], Alert { state: AlertState::Inactive, ..Alert::default() }),
                    (&[("name", "foo1")], Alert { state: AlertState::Inactive, ..Alert::default() }),
                    (&[("name", "foo2")], Alert { state: AlertState::Firing, ..Alert::default() }),
                ],
            ),
        ],
        vec![
            (
                0,
                vec![
                    series(
                        &[1.0],
                        &[
                            ("__name__", ALERT_METRIC_NAME),
                            ("alertname", "multiple-steps-firing"),
                            ("alertstate", "firing"),
                            ("name", "foo"),
                        ],
                    ),
                    series(
                        &[(start_ts() + Duration(0)).unix_secs() as f64],
                        &[
                            ("__name__", ALERT_FOR_STATE_METRIC_NAME),
                            ("alertname", "multiple-steps-firing"),
                            ("name", "foo"),
                        ],
                    ),
                ],
            ),
            (
                1,
                vec![
                    series(
                        &[STALE_NAN],
                        &[
                            ("__name__", ALERT_METRIC_NAME),
                            ("alertname", "multiple-steps-firing"),
                            ("alertstate", "firing"),
                            ("name", "foo"),
                        ],
                    ),
                    series(
                        &[STALE_NAN],
                        &[
                            ("__name__", ALERT_FOR_STATE_METRIC_NAME),
                            ("alertname", "multiple-steps-firing"),
                            ("name", "foo"),
                        ],
                    ),
                    series(
                        &[1.0],
                        &[
                            ("__name__", ALERT_METRIC_NAME),
                            ("alertname", "multiple-steps-firing"),
                            ("alertstate", "firing"),
                            ("name", "foo1"),
                        ],
                    ),
                    series(
                        &[(start_ts() + Duration(STEP.0)).unix_secs() as f64],
                        &[
                            ("__name__", ALERT_FOR_STATE_METRIC_NAME),
                            ("alertname", "multiple-steps-firing"),
                            ("name", "foo1"),
                        ],
                    ),
                ],
            ),
            (
                2,
                vec![
                    series(
                        &[STALE_NAN],
                        &[
                            ("__name__", ALERT_METRIC_NAME),
                            ("alertname", "multiple-steps-firing"),
                            ("alertstate", "firing"),
                            ("name", "foo1"),
                        ],
                    ),
                    series(
                        &[STALE_NAN],
                        &[
                            ("__name__", ALERT_FOR_STATE_METRIC_NAME),
                            ("alertname", "multiple-steps-firing"),
                            ("name", "foo1"),
                        ],
                    ),
                    series(
                        &[1.0],
                        &[
                            ("__name__", ALERT_METRIC_NAME),
                            ("alertname", "multiple-steps-firing"),
                            ("alertstate", "firing"),
                            ("name", "foo2"),
                        ],
                    ),
                    series(
                        &[(start_ts() + Duration(2 * STEP.0)).unix_secs() as f64],
                        &[
                            ("__name__", ALERT_FOR_STATE_METRIC_NAME),
                            ("alertname", "multiple-steps-firing"),
                            ("name", "foo2"),
                        ],
                    ),
                ],
            ),
        ],
    );

    check_exec(
        &new_rule("for-pending", Duration::MINUTE),
        vec![vec![with_labels(&[("name", "foo")])]],
        vec![(0, vec![(&[("name", "foo")], Alert { state: AlertState::Pending, ..Alert::default() })])],
        Vec::new(),
    );

    check_exec(
        &new_rule("for-fired", STEP),
        vec![vec![with_labels(&[("name", "foo")])], vec![with_labels(&[("name", "foo")])]],
        vec![
            (0, vec![(&[("name", "foo")], Alert { state: AlertState::Pending, ..Alert::default() })]),
            (1, vec![(&[("name", "foo")], Alert { state: AlertState::Firing, ..Alert::default() })]),
        ],
        vec![
            (
                0,
                vec![
                    series(
                        &[1.0],
                        &[
                            ("__name__", ALERT_METRIC_NAME),
                            ("alertname", "for-fired"),
                            ("alertstate", "pending"),
                            ("name", "foo"),
                        ],
                    ),
                    series(
                        &[(start_ts() + Duration(0)).unix_secs() as f64],
                        &[("__name__", ALERT_FOR_STATE_METRIC_NAME), ("alertname", "for-fired"), ("name", "foo")],
                    ),
                ],
            ),
            (
                1,
                vec![
                    series(
                        &[STALE_NAN],
                        &[
                            ("__name__", ALERT_METRIC_NAME),
                            ("alertname", "for-fired"),
                            ("alertstate", "pending"),
                            ("name", "foo"),
                        ],
                    ),
                    series(
                        &[1.0],
                        &[
                            ("__name__", ALERT_METRIC_NAME),
                            ("alertname", "for-fired"),
                            ("alertstate", "firing"),
                            ("name", "foo"),
                        ],
                    ),
                    series(
                        &[(start_ts() + Duration(STEP.0)).unix_secs() as f64],
                        &[("__name__", ALERT_FOR_STATE_METRIC_NAME), ("alertname", "for-fired"), ("name", "foo")],
                    ),
                ],
            ),
        ],
    );

    check_exec(
        &new_rule("for-pending=>empty", Duration::SECOND),
        vec![
            vec![with_labels(&[("name", "foo"), ("a1", "b1"), ("a2", "b2"), ("a3", "b3")])],
            vec![with_labels(&[("name", "foo"), ("a1", "b1"), ("a2", "b2"), ("a3", "b3")])],
            vec![],
        ],
        vec![
            (
                0,
                vec![(
                    &[("name", "foo"), ("a1", "b1"), ("a2", "b2"), ("a3", "b3")],
                    Alert { state: AlertState::Pending, ..Alert::default() },
                )],
            ),
            (
                1,
                vec![(
                    &[("name", "foo"), ("a1", "b1"), ("a2", "b2"), ("a3", "b3")],
                    Alert { state: AlertState::Pending, ..Alert::default() },
                )],
            ),
            (2, vec![]),
        ],
        vec![
            (
                0,
                vec![
                    series(
                        &[1.0],
                        &[
                            ("__name__", ALERT_METRIC_NAME),
                            ("a1", "b1"),
                            ("a2", "b2"),
                            ("a3", "b3"),
                            ("alertname", "for-pending=>empty"),
                            ("alertstate", "pending"),
                            ("name", "foo"),
                        ],
                    ),
                    series(
                        &[(start_ts() + Duration(0)).unix_secs() as f64],
                        &[
                            ("__name__", ALERT_FOR_STATE_METRIC_NAME),
                            ("a1", "b1"),
                            ("a2", "b2"),
                            ("a3", "b3"),
                            ("alertname", "for-pending=>empty"),
                            ("name", "foo"),
                        ],
                    ),
                ],
            ),
            (
                1,
                vec![
                    series(
                        &[1.0],
                        &[
                            ("__name__", ALERT_METRIC_NAME),
                            ("a1", "b1"),
                            ("a2", "b2"),
                            ("a3", "b3"),
                            ("alertname", "for-pending=>empty"),
                            ("alertstate", "pending"),
                            ("name", "foo"),
                        ],
                    ),
                    series(
                        &[(start_ts() + Duration(0)).unix_secs() as f64],
                        &[
                            ("__name__", ALERT_FOR_STATE_METRIC_NAME),
                            ("a1", "b1"),
                            ("a2", "b2"),
                            ("a3", "b3"),
                            ("alertname", "for-pending=>empty"),
                            ("name", "foo"),
                        ],
                    ),
                ],
            ),
            (
                2,
                vec![
                    series(
                        &[STALE_NAN],
                        &[
                            ("__name__", ALERT_METRIC_NAME),
                            ("a1", "b1"),
                            ("a2", "b2"),
                            ("a3", "b3"),
                            ("alertname", "for-pending=>empty"),
                            ("alertstate", "pending"),
                            ("name", "foo"),
                        ],
                    ),
                    series(
                        &[STALE_NAN],
                        &[
                            ("__name__", ALERT_FOR_STATE_METRIC_NAME),
                            ("a1", "b1"),
                            ("a2", "b2"),
                            ("a3", "b3"),
                            ("alertname", "for-pending=>empty"),
                            ("name", "foo"),
                        ],
                    ),
                ],
            ),
        ],
    );

    check_exec(
        &with_custom_fields(
            "for-pending=>firing=>inactive=>pending=>firing",
            STEP,
            Duration::ZERO,
            Duration::ZERO,
            &[("activeAt", "{{ $activeAt.UnixMilli }}")],
        ),
        vec![
            vec![with_labels(&[("name", "foo")])],
            vec![with_labels(&[("name", "foo")])],
            vec![],
            vec![with_labels(&[("name", "foo")])],
            vec![with_labels(&[("name", "foo")])],
        ],
        vec![
            (
                0,
                vec![(
                    &[("name", "foo")],
                    Alert {
                        state: AlertState::Pending,
                        annotations: strings(&[("activeAt", &(start_ts()).unix_millis().to_string())]),
                        ..Alert::default()
                    },
                )],
            ),
            (
                1,
                vec![(
                    &[("name", "foo")],
                    Alert {
                        state: AlertState::Firing,
                        annotations: strings(&[("activeAt", &(start_ts()).unix_millis().to_string())]),
                        ..Alert::default()
                    },
                )],
            ),
            (
                2,
                vec![(
                    &[("name", "foo")],
                    Alert {
                        state: AlertState::Inactive,
                        annotations: strings(&[("activeAt", &(start_ts()).unix_millis().to_string())]),
                        ..Alert::default()
                    },
                )],
            ),
            (
                3,
                vec![(
                    &[("name", "foo")],
                    Alert {
                        state: AlertState::Pending,
                        annotations: strings(&[(
                            "activeAt",
                            &(start_ts() + Duration(3 * STEP.0)).unix_millis().to_string(),
                        )]),
                        ..Alert::default()
                    },
                )],
            ),
            (
                4,
                vec![(
                    &[("name", "foo")],
                    Alert {
                        state: AlertState::Firing,
                        annotations: strings(&[(
                            "activeAt",
                            &(start_ts() + Duration(3 * STEP.0)).unix_millis().to_string(),
                        )]),
                        ..Alert::default()
                    },
                )],
            ),
        ],
        Vec::new(),
    );

    check_exec(
        &with_custom_fields("for-pending=>firing=>keepfiring=>firing", STEP, Duration::ZERO, STEP, &[]),
        vec![
            vec![with_labels(&[("name", "foo")])],
            vec![with_labels(&[("name", "foo")])],
            vec![],
            vec![with_labels(&[("name", "foo")])],
        ],
        vec![
            (0, vec![(&[("name", "foo")], Alert { state: AlertState::Pending, ..Alert::default() })]),
            (1, vec![(&[("name", "foo")], Alert { state: AlertState::Firing, ..Alert::default() })]),
            (2, vec![(&[("name", "foo")], Alert { state: AlertState::Firing, ..Alert::default() })]),
            (3, vec![(&[("name", "foo")], Alert { state: AlertState::Firing, ..Alert::default() })]),
        ],
        Vec::new(),
    );

    check_exec(
        &with_custom_fields(
            "for-pending=>firing=>keepfiring=>keepfiring=>inactive=>pending=>firing",
            STEP,
            Duration::ZERO,
            Duration(2 * STEP.0),
            &[],
        ),
        vec![
            vec![with_labels(&[("name", "foo")])],
            vec![with_labels(&[("name", "foo")])],
            vec![],
            vec![],
            vec![],
            vec![with_labels(&[("name", "foo")])],
            vec![with_labels(&[("name", "foo")])],
        ],
        vec![
            (0, vec![(&[("name", "foo")], Alert { state: AlertState::Pending, ..Alert::default() })]),
            (1, vec![(&[("name", "foo")], Alert { state: AlertState::Firing, ..Alert::default() })]),
            (2, vec![(&[("name", "foo")], Alert { state: AlertState::Firing, ..Alert::default() })]),
            (3, vec![(&[("name", "foo")], Alert { state: AlertState::Firing, ..Alert::default() })]),
            (4, vec![(&[("name", "foo")], Alert { state: AlertState::Inactive, ..Alert::default() })]),
            (5, vec![(&[("name", "foo")], Alert { state: AlertState::Pending, ..Alert::default() })]),
            (6, vec![(&[("name", "foo")], Alert { state: AlertState::Firing, ..Alert::default() })]),
        ],
        Vec::new(),
    );
}
