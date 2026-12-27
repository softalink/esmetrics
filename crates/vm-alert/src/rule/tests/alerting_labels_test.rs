//! The tests of the templates in labels and annotations.
use super::*;

const PARTIAL: &str = "{{ if $isPartial }} WARNING: Partial response detected - this alert may be incomplete. Please verify the results manually.{{ end }}";

type Pairs<'a> = &'a [(&'a str, &'a str)];

/// Executes the rule, and compares the alerts, given by labels and annotations.
#[track_caller]
fn check(rule: &Arc<AlertingRule>, metrics: Vec<Metric>, is_partial: bool, want: &[(Pairs, Pairs)]) {
    let fq = FakeQuerier::default();
    fq.add(metrics);
    fq.set_partial_response(is_partial);
    modify(rule, |s| s.q = Arc::new(fq));
    rule.exec(&Context::new(), Time::unix(3600, 0), 0, None).unwrap();
    for (l, annotations) in want {
        let id = hash(&strings(l));
        let alerts = rule.alerts.read();
        let got = alerts.get(&id).unwrap_or_else(|| panic!("alert {l:?} is missing"));
        assert_eq!(got.annotations, strings(annotations));
        assert_eq!(got.labels, strings(l));
    }
}

#[test]
fn alerting_rule_template() {
    let _lock = lock_globals();
    let rule = |name, group_name, eval_interval, l: &[(&str, &str)], annotations: &[(&str, &str)]| {
        let s = Settings { eval_interval, labels: strings(l), annotations: strings(annotations), ..settings() };
        alerting_rule(name, group_name, s)
    };

    check(
        &rule(
            "common",
            "",
            Duration::HOUR,
            &[("region", "east")],
            &[
                ("summary", r#"{{ $labels.alertname }}: Too high connection number for "{{ $labels.instance }}""#),
                (
                    "dashboard",
                    r#"&from={{ ($activeAt.Add (parseDurationTime (printf "-%s" .Interval))).UnixMilli }}&to={{ $activeAt.UnixMilli }}"#,
                ),
            ],
        ),
        vec![with_values(&[1.0], &[("instance", "foo")]), with_values(&[1.0], &[("instance", "bar")])],
        false,
        &[
            (
                &[("alertname", "common"), ("region", "east"), ("instance", "foo")],
                &[("summary", r#"common: Too high connection number for "foo""#), ("dashboard", "&from=0&to=3600000")],
            ),
            (
                &[("alertname", "common"), ("region", "east"), ("instance", "bar")],
                &[("summary", r#"common: Too high connection number for "bar""#), ("dashboard", "&from=0&to=3600000")],
            ),
        ],
    );

    let summary =
        format!(r#"{{{{ $labels.__name__ }}}}: Too high connection number for "{{{{ $labels.instance }}}}".{PARTIAL}"#);
    check(
        &rule(
            "override label",
            "",
            Duration::ZERO,
            &[("instance", "{{ $labels.instance }}")],
            &[
                ("summary", &summary),
                (
                    "description",
                    r#"{{ $labels.alertname}}: It is {{ $value }} connections for "{{ $labels.instance }}""#,
                ),
            ],
        ),
        vec![
            with_values(&[2.0], &[("__name__", "first"), ("instance", "foo"), ("alertname", "override")]),
            with_values(&[10.0], &[("__name__", "second"), ("instance", "bar"), ("alertname", "override")]),
        ],
        false,
        &[
            (
                &[("alertname", "override label"), ("exported_alertname", "override"), ("instance", "foo")],
                &[
                    ("summary", r#"first: Too high connection number for "foo"."#),
                    ("description", r#"override: It is 2 connections for "foo""#),
                ],
            ),
            (
                &[("alertname", "override label"), ("exported_alertname", "override"), ("instance", "bar")],
                &[
                    ("summary", r#"second: Too high connection number for "bar"."#),
                    ("description", r#"override: It is 10 connections for "bar""#),
                ],
            ),
        ],
    );

    let summary = format!(
        r#"Alert "{{{{ $labels.alertname }}}}({{{{ $labels.alertgroup }}}})" for instance {{{{ $labels.instance }}}}.{PARTIAL}"#
    );
    check(
        &rule(
            "OriginLabels",
            "Testing",
            Duration::ZERO,
            &[("instance", "{{ $labels.instance }}")],
            &[("summary", &summary)],
        ),
        vec![with_values(
            &[1.0],
            &[("alertname", "originAlertname"), ("alertgroup", "originGroupname"), ("instance", "foo")],
        )],
        true,
        &[(
            &[
                ("alertname", "OriginLabels"),
                ("exported_alertname", "originAlertname"),
                ("alertgroup", "Testing"),
                ("exported_alertgroup", "originGroupname"),
                ("instance", "foo"),
            ],
            &[(
                "summary",
                r#"Alert "originAlertname(originGroupname)" for instance foo. WARNING: Partial response detected - this alert may be incomplete. Please verify the results manually."#,
            )],
        )],
    );
}

#[test]
fn alerting_rule_to_labels() {
    let _lock = lock_globals();
    let m = metric(
        &[1.0],
        &[Time::now().unix_nanos()],
        &[
            ("instance", "0.0.0.0:8800"),
            ("group", "vmalert"),
            ("alertname", "ConfigurationReloadFailure"),
            ("pod", "vmalert-0"),
        ],
    );
    let rule_labels = [
        // this should override instance with new value
        ("instance", "override"),
        // this shouldn't have effect since value in metric is equal
        ("group", "vmalert"),
        ("invalid_label", "{{ .Values.mustRuntimeFail }}"),
        // this should be dropped
        ("empty_label", ""),
        // this should remove the pod label from query result
        ("pod", ""),
    ];
    let expr = "sum(vmalert_alerting_rules_error) by(instance, group, alertname) > 0".to_owned();
    let ar =
        alerting_rule("AlertingRulesError", "vmalert", Settings { expr, labels: strings(&rule_labels), ..settings() });

    let error = r#"error evaluating template: template: :1:326: executing "" at <.Values.mustRuntimeFail>: can't evaluate field Values in type notifier.tplData"#;
    let origin = strings(&[
        ("instance", "0.0.0.0:8800"),
        ("group", "vmalert"),
        ("alertname", "ConfigurationReloadFailure"),
        ("alertgroup", "vmalert"),
        ("pod", "vmalert-0"),
        ("invalid_label", error),
    ]);
    let processed = strings(&[
        ("instance", "override"),
        ("exported_instance", "0.0.0.0:8800"),
        ("alertname", "AlertingRulesError"),
        ("exported_alertname", "ConfigurationReloadFailure"),
        ("group", "vmalert"),
        ("alertgroup", "vmalert"),
        ("invalid_label", error),
    ]);
    let (ls, result) = ar.to_labels(&ar.settings(), &m, None);
    assert!(format!("{:#}", result.unwrap_err()).contains("error evaluating template"));
    assert_eq!(ls.origin, origin);
    assert_eq!(ls.processed, processed);
}

#[test]
fn alerting_rule_query_template_in_labels() {
    let _lock = lock_globals();
    let fq = FakeQuerier::default();
    // Add a metric that should trigger the alert
    fq.add([with_values(&[1.0], &[("device", "sda1")])]);
    let template = r#"{{ if (printf "ALERTS{alertname='SomeAlert', alertstate='firing', device='%s'} == 1" $labels.device | query) }}true{{ else }}false{{ end }}"#;
    let s = Settings {
        labels: strings(&[("suppress_for_mass_alert", template)]),
        annotations: strings(&[("summary", "Test alert with query template in labels")]),
        q: Arc::new(fq),
        ..settings()
    };
    let ar = alerting_rule("test_alert", "", s);
    ar.exec(&Context::new(), Time::now(), 0, None).unwrap();

    // Verify that the alert was created and the query template was executed
    let alerts = ar.get_alerts();
    assert_eq!(alerts.len(), 1);
    // The query template should have been executed (even if it returns false due to mock data)
    let label = alerts[0].labels["suppress_for_mass_alert"].as_str();
    assert!(label == "true" || label == "false", "{label}");
}

/// Ensures that the fix for <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/9543> is preserved
/// while allowing query templates in labels (<https://github.com/VictoriaMetrics/VictoriaMetrics/issues/9783>).
///
/// Go runs it in a `synctest` bubble for sleeping between the executions. Here the time is passed instead.
#[test]
fn alerting_rule_active_at_preserved_in_annotations() {
    let _lock = lock_globals();
    let fq = FakeQuerier::default();
    // Add a metric that should trigger the alert
    fq.add([with_values(&[1.0], &[("instance", "server1")])]);
    let s = Settings {
        labels: strings(&[("test_query_in_label", r#"{{ "static_value" }}"#)]),
        annotations: strings(&[("description", "Alert active since {{ $activeAt }}")]),
        q: Arc::new(fq),
        ..settings()
    };
    let ar = alerting_rule("TestActiveAtPreservation", "", s);
    let exec = |ts: Time| {
        ar.exec(&Context::new(), ts, 0, None).unwrap();
        let mut alerts = ar.get_alerts();
        assert_eq!(alerts.len(), 1);
        alerts.remove(0)
    };

    // First execution - creates new alert
    let ts1 = Time::now();
    let first = exec(ts1);
    // Verify first execution: activeAt should be ts1 and annotation should reflect it
    assert_eq!(first.active_at, ts1);
    let shown = |ts: Time| ts.format("2006-01-02 15:04:05");
    assert!(first.annotations["description"].contains(&shown(ts1)));

    // Second execution - should preserve activeAt in annotation
    let ts2 = ts1 + Duration::from_secs(2);
    let second = exec(ts2);
    // Critical test: activeAt should still be ts1, not ts2
    assert_eq!(second.active_at, ts1);
    // Critical test: annotation should still contain ts1 time, not ts2
    assert!(second.annotations["description"].contains(&shown(ts1)));
    // Additional verification: annotation should NOT contain ts2 time
    assert!(!second.annotations["description"].contains(&shown(ts2)));
    // Verify query template in labels still works (this would fail if query templates were broken)
    assert_eq!(first.labels["test_query_in_label"], "static_value");
}
