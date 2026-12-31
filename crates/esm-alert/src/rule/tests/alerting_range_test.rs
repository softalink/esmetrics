//! The table of `TestAlertingRule_ExecRange`, which a script converted.
use super::alerting_test::{check_exec_range, new_rule, with_custom_fields, with_rule_labels};
use super::*;

#[test]
fn alerting_rule_exec_range() {
    let _lock = lock_globals();
    check_exec_range(&new_rule("empty", Duration::ZERO), vec![], Vec::new(), None);

    check_exec_range(
        &new_rule("empty labels", Duration::ZERO),
        vec![metric(&[1.0], &[1], &[])],
        vec![Alert { state: AlertState::Firing, active_at: Time::unix(1, 0), ..Alert::default() }],
        None,
    );

    check_exec_range(
        &new_rule("single-firing", Duration::ZERO),
        vec![with_labels(&[("name", "foo")])],
        vec![Alert {
            labels: strings(&[("name", "foo")]),
            state: AlertState::Firing,
            active_at: Time::unix(1, 0),
            ..Alert::default()
        }],
        None,
    );

    check_exec_range(
        &new_rule("single-firing-on-range", Duration::ZERO),
        vec![metric(&[1.0, 1.0, 1.0], &[1000, 2000, 3000], &[])],
        vec![
            Alert { state: AlertState::Firing, active_at: Time::unix(1000, 0), ..Alert::default() },
            Alert { state: AlertState::Firing, active_at: Time::unix(2000, 0), ..Alert::default() },
            Alert { state: AlertState::Firing, active_at: Time::unix(3000, 0), ..Alert::default() },
        ],
        None,
    );

    check_exec_range(
        &with_custom_fields(
            "for-pending",
            Duration::SECOND,
            Duration::ZERO,
            Duration::ZERO,
            &[("activeAt", "{{ $activeAt.UnixMilli }}")],
        ),
        vec![metric(&[1.0, 1.0, 1.0], &[1, 3, 5], &[])],
        vec![
            Alert { state: AlertState::Pending, active_at: Time::unix(1, 0), ..Alert::default() },
            Alert { state: AlertState::Pending, active_at: Time::unix(3, 0), ..Alert::default() },
            Alert { state: AlertState::Pending, active_at: Time::unix(5, 0), ..Alert::default() },
        ],
        Some(vec![Alert {
            group_id: GROUP_ID,
            name: "for-pending".to_owned(),
            kind: "prometheus".to_owned(),
            interval: Duration::SECOND,
            labels: strings(&[("alertname", "for-pending")]),
            annotations: strings(&[]),
            state: AlertState::Pending,
            active_at: Time::unix(5, 0),
            value: 1.0,
            for_: Duration::SECOND,
            ..Alert::default()
        }]),
    );

    check_exec_range(
        &with_custom_fields(
            "for-firing",
            Duration(3 * Duration::SECOND.0),
            Duration::ZERO,
            Duration::ZERO,
            &[("activeAt", "{{ $activeAt.UnixMilli }}")],
        ),
        vec![metric(&[1.0, 1.0, 1.0], &[1, 3, 5], &[])],
        vec![
            Alert { state: AlertState::Pending, active_at: Time::unix(1, 0), ..Alert::default() },
            Alert { state: AlertState::Pending, active_at: Time::unix(1, 0), ..Alert::default() },
            Alert { state: AlertState::Firing, active_at: Time::unix(1, 0), ..Alert::default() },
        ],
        Some(vec![Alert {
            group_id: GROUP_ID,
            name: "for-firing".to_owned(),
            kind: "prometheus".to_owned(),
            interval: Duration(3 * Duration::SECOND.0),
            labels: strings(&[("alertname", "for-firing")]),
            annotations: strings(&[]),
            state: AlertState::Firing,
            active_at: Time::unix(1, 0),
            start: Time::unix(5, 0),
            value: 1.0,
            for_: Duration(3 * Duration::SECOND.0),
            ..Alert::default()
        }]),
    );

    check_exec_range(
        &with_custom_fields(
            "for-hold-pending",
            Duration::SECOND,
            Duration::ZERO,
            Duration::ZERO,
            &[("activeAt", "{{ $activeAt.UnixMilli }}")],
        ),
        vec![metric(&[1.0, 1.0, 1.0], &[1, 2, 5], &[])],
        vec![
            Alert { state: AlertState::Pending, active_at: Time::unix(1, 0), ..Alert::default() },
            Alert { state: AlertState::Firing, active_at: Time::unix(1, 0), ..Alert::default() },
            Alert { state: AlertState::Pending, active_at: Time::unix(5, 0), ..Alert::default() },
        ],
        Some(vec![Alert {
            group_id: GROUP_ID,
            name: "for-hold-pending".to_owned(),
            kind: "prometheus".to_owned(),
            interval: Duration::SECOND,
            labels: strings(&[("alertname", "for-hold-pending")]),
            annotations: strings(&[]),
            state: AlertState::Pending,
            active_at: Time::unix(5, 0),
            value: 1.0,
            for_: Duration::SECOND,
            ..Alert::default()
        }]),
    );

    check_exec_range(
        &with_custom_fields(
            "firing=>inactive=>inactive=>firing=>firing",
            Duration::ZERO,
            Duration::SECOND,
            Duration::ZERO,
            &[],
        ),
        vec![metric(&[1.0, 1.0, 1.0, 1.0], &[1, 4, 5, 6], &[])],
        vec![
            Alert { state: AlertState::Firing, active_at: Time::unix(1, 0), ..Alert::default() },
            Alert { state: AlertState::Firing, active_at: Time::unix(4, 0), ..Alert::default() },
            Alert { state: AlertState::Firing, active_at: Time::unix(4, 0), ..Alert::default() },
            Alert { state: AlertState::Firing, active_at: Time::unix(4, 0), ..Alert::default() },
        ],
        None,
    );

    check_exec_range(
        &new_rule("for=>pending=>firing=>pending=>firing=>pending", Duration::SECOND),
        vec![metric(&[1.0, 1.0, 1.0, 1.0, 1.0], &[1, 2, 5, 6, 20], &[])],
        vec![
            Alert { state: AlertState::Pending, active_at: Time::unix(1, 0), ..Alert::default() },
            Alert { state: AlertState::Firing, active_at: Time::unix(1, 0), ..Alert::default() },
            Alert { state: AlertState::Pending, active_at: Time::unix(5, 0), ..Alert::default() },
            Alert { state: AlertState::Firing, active_at: Time::unix(5, 0), ..Alert::default() },
            Alert { state: AlertState::Pending, active_at: Time::unix(20, 0), ..Alert::default() },
        ],
        None,
    );

    check_exec_range(
        &new_rule("multi-series", Duration(3 * Duration::SECOND.0)),
        vec![metric(&[1.0, 1.0, 1.0], &[1, 3, 5], &[]), metric(&[1.0, 1.0], &[1, 5], &[("foo", "bar")])],
        vec![
            Alert { state: AlertState::Pending, active_at: Time::unix(1, 0), ..Alert::default() },
            Alert { state: AlertState::Pending, active_at: Time::unix(1, 0), ..Alert::default() },
            Alert { state: AlertState::Firing, active_at: Time::unix(1, 0), ..Alert::default() },
            Alert {
                state: AlertState::Pending,
                active_at: Time::unix(1, 0),
                labels: strings(&[("foo", "bar")]),
                ..Alert::default()
            },
            Alert {
                state: AlertState::Pending,
                active_at: Time::unix(5, 0),
                labels: strings(&[("foo", "bar")]),
                ..Alert::default()
            },
        ],
        Some(vec![
            Alert {
                group_id: GROUP_ID,
                name: "multi-series".to_owned(),
                kind: "prometheus".to_owned(),
                interval: Duration(3 * Duration::SECOND.0),
                labels: strings(&[("alertname", "multi-series")]),
                annotations: strings(&[]),
                state: AlertState::Firing,
                active_at: Time::unix(1, 0),
                start: Time::unix(5, 0),
                value: 1.0,
                for_: Duration(3 * Duration::SECOND.0),
                ..Alert::default()
            },
            Alert {
                group_id: GROUP_ID,
                name: "multi-series".to_owned(),
                kind: "prometheus".to_owned(),
                interval: Duration(3 * Duration::SECOND.0),
                labels: strings(&[("alertname", "multi-series"), ("foo", "bar")]),
                annotations: strings(&[]),
                state: AlertState::Pending,
                active_at: Time::unix(5, 0),
                value: 1.0,
                for_: Duration(3 * Duration::SECOND.0),
                ..Alert::default()
            },
        ]),
    );

    check_exec_range(
        &with_rule_labels("multi-series-firing", &[("source", "vm")]),
        vec![metric(&[1.0, 1.0], &[1, 100], &[]), metric(&[1.0, 1.0], &[1, 5], &[("foo", "bar")])],
        vec![
            Alert {
                state: AlertState::Firing,
                active_at: Time::unix(1, 0),
                labels: strings(&[("source", "vm")]),
                ..Alert::default()
            },
            Alert {
                state: AlertState::Firing,
                active_at: Time::unix(100, 0),
                labels: strings(&[("source", "vm")]),
                ..Alert::default()
            },
            Alert {
                state: AlertState::Firing,
                active_at: Time::unix(1, 0),
                labels: strings(&[("foo", "bar"), ("source", "vm")]),
                ..Alert::default()
            },
            Alert {
                state: AlertState::Firing,
                active_at: Time::unix(5, 0),
                labels: strings(&[("foo", "bar"), ("source", "vm")]),
                ..Alert::default()
            },
        ],
        None,
    );
}
