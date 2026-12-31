use super::alerting_tables_test::STEP;
use super::*;
use crate::testutil::expect_error;

/// The time of the first step.
pub(super) fn start_ts() -> Time {
    Time::utc_date(2024, 10, 29, 0, 0, 0, 0)
}

/// `newTestAlertingRule`.
pub(super) fn new_rule(name: &str, wait_for: Duration) -> Arc<AlertingRule> {
    alerting_rule(name, "", Settings { for_: wait_for, eval_interval: wait_for, ..settings() })
}

/// `newTestRuleWithLabels`.
pub(super) fn with_rule_labels(name: &str, l: &[(&str, &str)]) -> Arc<AlertingRule> {
    alerting_rule(name, "", Settings { labels: strings(l), ..settings() })
}

/// `newTestAlertingRuleWithCustomFields`.
pub(super) fn with_custom_fields(
    name: &str,
    wait_for: Duration,
    eval_interval: Duration,
    keep_firing_for: Duration,
    annotations: &[(&str, &str)],
) -> Arc<AlertingRule> {
    let rule = new_rule(name, wait_for);
    modify(&rule, |s| {
        if eval_interval != Duration::ZERO {
            s.eval_interval = eval_interval;
        }
        s.keep_firing_for = keep_firing_for;
        s.annotations = strings(annotations);
    });
    rule
}

/// The labels and the alert.
type TestAlert<'a> = (&'a [(&'a str, &'a str)], Alert);

/// Executes the rule for each step of data. The alerts and series are compared for the steps which are given.
#[track_caller]
pub(super) fn check_exec(
    rule: &Arc<AlertingRule>,
    steps: Vec<Vec<Metric>>,
    alerts: Vec<(usize, Vec<TestAlert>)>,
    series: Vec<(usize, Vec<TimeSeries>)>,
) {
    let fq = FakeQuerier::default();
    modify(rule, |s| s.q = Arc::new(fq.clone()));
    let mut ts = start_ts();
    for (i, step) in steps.into_iter().enumerate() {
        fq.reset();
        fq.add(step);
        let got = rule.exec(&Context::new(), ts, 0, None).unwrap();
        // check generate time series
        if let Some((_, want)) = series.iter().find(|(n, _)| *n == i) {
            compare_time_series(want, &got);
        }
        // shift the execution timestamp before the next iteration
        ts = ts + STEP;
        let Some((_, want)) = alerts.iter().find(|(n, _)| *n == i) else { continue };
        let got = rule.alerts.read();
        assert_eq!(got.len(), want.len(), "step {i}");
        for (l, want) in want {
            let mut l = strings(l);
            l.insert(ALERT_NAME_LABEL.to_owned(), rule.name.clone());
            let got = got.get(&hash(&l)).unwrap_or_else(|| panic!("step {i}: there is no alert {l:?}"));
            assert_eq!(got.state, want.state, "step {i}");
            if !want.annotations.is_empty() {
                assert_eq!(got.annotations, want.annotations, "step {i}");
            }
        }
    }
}

/// Executes the rule for the range from 1 to 5 seconds. There is an alert for every value of the data.
#[track_caller]
pub(super) fn check_exec_range(
    rule: &Arc<AlertingRule>,
    data: Vec<Metric>,
    alerts: Vec<Alert>,
    held: Option<Vec<Alert>>,
) {
    let fq = FakeQuerier::default();
    fq.add(data.clone());
    modify(rule, |s| s.q = Arc::new(fq));
    let got = rule.exec_range(&Context::new(), Time::unix(1, 0), Time::unix(5, 0)).unwrap();
    let timestamps = data.iter().flat_map(|m| &m.timestamps);
    let mut alerts = alerts.into_iter();
    let want: Vec<TimeSeries> = timestamps
        .flat_map(|ts| {
            let mut a = alerts.next().unwrap();
            a.labels.insert(ALERT_NAME_LABEL.to_owned(), rule.name.clone());
            alert_to_time_series(&a, *ts)
        })
        .collect();
    assert_eq!(got, want);
    if let Some(held) = held {
        let held: BTreeMap<u64, Alert> = held.into_iter().map(|a| (hash(&a.labels), a)).collect();
        assert_eq!(*rule.alerts.read(), held);
    }
}

fn context<'a>(
    kind: &'a config::Type,
    params: &'a esm_http::url::Values,
    headers: &'a BTreeMap<String, String>,
) -> RuleContext<'a> {
    let interval = Duration::ZERO;
    RuleContext { kind, group_id: GROUP_ID, group_name: "foo", file: "", interval, params, headers, debug: false }
}

/// Checks that `NewAlertingRule` takes over the settings.
#[track_caller]
pub(super) fn check_new_rule(l: &[(&str, &str)]) {
    let (kind, params, headers) = Default::default();
    let cfg = config::Rule { alert: "health".into(), expr: "up == 0".into(), labels: strings(l), ..Default::default() };
    let rule = AlertingRule::new(&FakeQuerier::default(), &context(&kind, &params, &headers), &cfg);
    let want = alerting_rule("health", "", Settings { expr: "up == 0".to_owned(), labels: strings(l), ..settings() });
    compare_rules(&Rule::Alerting(want), &Rule::Alerting(rule));
}

#[test]
fn new_alerting_rule() {
    let _lock = lock_globals();
    check_new_rule(&[("foo", "bar")]);
}

#[test]
fn alerting_rule_exec_negative() {
    let _lock = lock_globals();
    let fq = FakeQuerier::default();
    let ar = with_rule_labels("test", &[("job", "test")]);
    modify(&ar, |s| s.q = Arc::new(fq.clone()));
    let ctx = Context::new();

    // successful attempt
    // label `job` will be overridden by rule extra label, the original value will be reserved by "exported_job"
    fq.add([with_values(&[1.0], &[("__name__", "foo"), ("job", "bar")])]);
    fq.add([with_values(&[1.0], &[("__name__", "foo"), ("job", "baz")])]);
    ar.exec(&ctx, Time::now(), 0, None).unwrap();

    // label `__name__` will be omitted and get duplicated results here
    fq.add([with_values(&[1.0], &[("__name__", "foo_1"), ("job", "bar")])]);
    expect_error(ar.exec(&ctx, Time::now(), 0, None), ERR_DUPLICATE);

    fq.reset();

    fq.set_err(Some("connection reset by peer"));
    expect_error(ar.exec(&ctx, Time::now(), 0, None), "connection reset by peer");
}

fn exec_with_limit(limit: i64) -> Result<Vec<TimeSeries>> {
    let fq = FakeQuerier::default();
    fq.add([with_values(&[1.0], &[("__name__", "foo"), ("job", "bar")])]);
    fq.add([with_values(&[1.0], &[("__name__", "foo"), ("bar", "job")])]);
    let ar = with_rule_labels("test", &[("job", "test")]);
    modify(&ar, |s| {
        s.q = Arc::new(fq);
        s.for_ = Duration::MINUTE;
    });
    ar.exec(&Context::new(), Time::now(), limit, None)
}

#[test]
fn alerting_rule_limit_failure() {
    let _lock = lock_globals();
    expect_error(exec_with_limit(1), "exec exceeded limit of 1 with 2 alerts");
}

#[test]
fn alerting_rule_limit_success() {
    let _lock = lock_globals();
    for limit in [0, -1, 4] {
        exec_with_limit(limit).unwrap();
    }
}

#[test]
fn alerts_to_send() {
    let ts = Time::now();
    let secs = Duration::from_secs;
    let f = |alerts: Vec<Alert>, want: &[&str]| {
        let ar = new_rule("", Duration::ZERO);
        *ar.alerts.write() = (0..).zip(alerts).collect();
        let mut got: Vec<String> = ar.alerts_to_send(secs(300), Duration::MINUTE).into_iter().map(|a| a.name).collect();
        got.sort();
        assert_eq!(got, want);
    };

    // check if firing alerts need to be sent with non-zero resendDelay
    let firing = |name: &str| Alert { name: name.to_owned(), state: AlertState::Firing, start: ts, ..Alert::default() };
    f(
        vec![
            firing("a"),
            // no need to resend firing
            Alert { last_sent: ts - secs(30), end: ts + secs(300), ..firing("b") },
            // last message is for resolved, send firing message this time
            Alert { last_sent: ts - secs(30), end: ts - secs(60), ..firing("c") },
            // resend firing
            Alert { last_sent: ts - secs(60), ..firing("d") },
        ],
        &["a", "c", "d"],
    );

    // check if resolved alerts need to be sent with non-zero resendDelay
    let resolved = |name: &str, resolved_at: Time, last_sent: Time| Alert {
        name: name.to_owned(),
        state: AlertState::Inactive,
        resolved_at,
        last_sent,
        ..Alert::default()
    };
    f(
        vec![
            resolved("a", ts, ts - secs(30)),
            // no need to resend resolved
            resolved("b", ts, ts),
            // resend resolved
            resolved("c", ts - secs(60), ts - secs(60)),
        ],
        &["a", "c"],
    );
}

#[test]
fn alerting_rule_exec_partial() {
    let _lock = lock_globals();
    let fq = FakeQuerier::default();
    fq.add([with_values(&[10.0], &[("__name__", "bar")])]);
    fq.set_partial_response(true);
    let ar = with_rule_labels("test", &[("job", "test")]);
    modify(&ar, |s| {
        s.debug = true;
        s.q = Arc::new(fq.clone());
        s.for_ = Duration::SECOND;
    });
    fq.add([with_values(&[1.0], &[("__name__", "foo"), ("job", "bar")])]);
    ar.exec(&Context::new(), Time::now(), 0, None).unwrap();
}

/// Go keeps the last error of an evaluation.
#[test]
fn later_errors_replace_those_of_templates() {
    let _lock = lock_globals();
    let q = FakeQuerier::default();
    q.add([with_labels(&[("__name__", "a"), ("x", "1")]), with_labels(&[("__name__", "b"), ("x", "1")])]);
    let rule = config::Rule {
        alert: "dup".to_owned(),
        expr: "e".to_owned(),
        annotations: strings(&[("a", "{{ $labels.x.y }}")]),
        ..config::Rule::default()
    };
    let cfg = config::Group { name: "g".to_owned(), rules: vec![rule], ..config::Group::default() };
    let g = Group::new(&cfg, &q, Duration::MINUTE, &strings(&[]));
    assert_eq!(g.exec_once(&Context::new(), None, Time::now()).len(), 1);
    let error = g.to_api().rules[0].last_error.clone();
    assert!(error.starts_with("labels map[") && error.contains(ERR_DUPLICATE), "{error}");
}
