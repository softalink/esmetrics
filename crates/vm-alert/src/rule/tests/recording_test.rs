use super::alerting_test::check_new_rule;
use super::recording::{marshal_labels_fast, set_interval_as_time_filter, unmarshal_labels_fast};
use super::*;
use crate::testutil::expect_error;

/// Executes the rule for each step of data.
#[track_caller]
pub(super) fn check_exec(name: &str, l: &[(&str, &str)], steps: Vec<Vec<Metric>>, want: Vec<Vec<TimeSeries>>) {
    let fq = FakeQuerier::default();
    let rule = recording_rule(name, "", l, &fq, false);
    let mut ts = Time::utc_date(2024, 10, 29, 0, 0, 0, 0);
    assert_eq!(steps.len(), want.len());
    for (step, want) in steps.into_iter().zip(want) {
        fq.reset();
        fq.add(step);
        compare_time_series(&want, &rule.exec(&Context::new(), ts, 0).unwrap());
        ts = ts + Duration(5 * Duration::MILLISECOND.0);
    }
}

#[track_caller]
pub(super) fn check_exec_range(name: &str, l: &[(&str, &str)], data: Vec<Metric>, want: Vec<TimeSeries>) {
    let fq = FakeQuerier::default();
    fq.add(data);
    let rule = recording_rule(name, "", l, &fq, false);
    compare_time_series(&want, &rule.exec_range(&Context::new(), Time::now(), Time::now()).unwrap());
}

/// Go's test creates an alerting rule too.
#[test]
fn new_recording_rule() {
    let _lock = lock_globals();
    check_new_rule(&[]);
}

fn exec_with_limit(limit: i64) -> Result<Vec<TimeSeries>> {
    let fq = FakeQuerier::default();
    fq.add([
        with_values(&[1.0], &[("__name__", "foo"), ("job", "foo")]),
        with_values(&[2.0, 3.0], &[("__name__", "bar"), ("job", "bar")]),
        with_values(&[4.0, 5.0, 6.0], &[("__name__", "baz"), ("job", "baz")]),
    ]);
    recording_rule("job:foo", "", &[("source", "test_limit")], &fq, false).exec(&Context::new(), Time::now(), limit)
}

#[test]
fn recording_rule_limit_failure() {
    expect_error(exec_with_limit(1), "exec exceeded limit of 1 with 3 series");
    expect_error(exec_with_limit(2), "exec exceeded limit of 2 with 3 series");
}

#[test]
fn recording_rule_limit_success() {
    exec_with_limit(0).unwrap();
    exec_with_limit(-1).unwrap();
}

#[test]
fn recording_rule_exec_negative() {
    let fq = FakeQuerier::default();
    let rr = recording_rule("job:foo", "", &[("job", "test")], &fq, false);
    fq.set_err(Some("connection reset by peer"));
    expect_error(rr.exec(&Context::new(), Time::now(), 0), "connection reset by peer");

    fq.reset();

    // add metrics which differs only by `job` label
    // which will be overridden by rule
    fq.add([with_values(&[1.0], &[("__name__", "foo"), ("job", "foo")])]);
    fq.add([with_values(&[2.0], &[("__name__", "foo"), ("job", "bar")])]);
    rr.exec(&Context::new(), Time::now(), 0).unwrap();
}

#[test]
fn recording_rule_exec_label_values_with_separators() {
    let fq = FakeQuerier::default();
    let rr = recording_rule("job:foo", "", &[], &fq, false);

    // these series have different labels, but would get the same key
    // if label values with ',' and '=' were not escaped
    fq.add([with_values(&[1.0], &[("__name__", "foo"), ("x", "1,y=2")])]);
    fq.add([with_values(&[2.0], &[("__name__", "foo"), ("x", "1"), ("y", "2")])]);
    assert_eq!(rr.exec(&Context::new(), Time::now(), 0).unwrap().len(), 2);
}

#[test]
fn marshal_unmarshal_labels_fast() {
    let f = |l: &[(&str, &str)]| assert_eq!(unmarshal_labels_fast(&marshal_labels_fast(&labels(l))), labels(l));

    f(&[]);
    f(&[("__name__", "foo")]);
    f(&[("__name__", "foo"), ("job", "")]);
    f(&[("x", "1,y=2"), ("z", r#""quoted" \ value"#)]);
    f(&[("", "empty name"), ("long", &"a".repeat(300))]);
}

#[test]
fn set_interval_as_time_filter_test() {
    let f = |expr: &str, kind: &str, want: bool| assert_eq!(set_interval_as_time_filter(kind, expr), want, "{expr}");

    f("* | count()", "prometheus", false);

    f("* | count()", "vlogs", true);
    f("error OR _time:5m  | count()", "vlogs", true);
    f("(_time: 5m AND error) OR (_time: 5m AND warn) | count()", "vlogs", true);

    f("_time:5m | count()", "vlogs", false);
    f("_time:2023-04-25T22:45:59Z | count()", "vlogs", false);
    f("error AND _time:5m | count()", "vlogs", false);
}

#[test]
fn recording_rule_exec_partial() {
    let fq = FakeQuerier::default();
    fq.add([with_values(&[10.0], &[("__name__", "bar")])]);
    fq.set_partial_response(true);
    let rule = recording_rule("foo", "Bar", &[], &fq, true);
    let got = rule.exec(&Context::new(), Time::utc_date(2024, 10, 29, 0, 0, 0, 0), 0).unwrap();
    compare_time_series(&[series(&[10.0], &[("__name__", "foo")])], &got);
}
