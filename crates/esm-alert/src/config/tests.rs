use std::io::Write;

use super::fs::Fs;
use super::*;
use crate::notifier::validate_templates;
use crate::testutil::{TestServer, expect_error};

fn owned(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

/// Parses `data` as the file `test.yaml`.
fn parse_data(data: &str, templates: bool, expressions: bool) -> Result<Vec<Group>> {
    let files = BTreeMap::from([("test.yaml".to_owned(), data.as_bytes().to_vec())]);
    parse_files(&files, templates.then_some(validate_templates as ValidateTemplateFn), expressions)
}

#[test]
fn new_fs() {
    let f = |path: &str, want: &str| assert_eq!(Fs::new(path).unwrap().to_string(), want);
    f("/foo/bar", "Local FS{MatchPattern: \"/foo/bar\"}");
    f("fs:///foo/bar", "Local FS{MatchPattern: \"/foo/bar\"}");
}

#[test]
fn new_fs_negative() {
    let f = |path: &str, want: &str| expect_error(Fs::new(path), want);
    f("", "path cannot be empty");
    f("fs://", "path cannot be empty");
    f("foobar://baz", r#"unsupported scheme "foobar""#);
}

#[test]
fn parse_from_url() {
    let srv = TestServer::new(|w, r| {
        let body = match r.path() {
            "/bad" => r#"foo bar"#,
            "/good-alert" => {
                r#"
groups:
  - name: TestGroup
    rules:
      - alert: Conns
        expr: vm_tcplistener_conns > 0"#
            }
            "/good-rr" => {
                r#"
groups:
  - name: TestGroup
    rules:
      - record: conns
        expr: max(vm_tcplistener_conns)"#
            }
            "/good-multi-doc" => {
                r#"
groups:
  - name: foo
    rules:
      - record: conns
        expr: max(vm_tcplistener_conns)
---
groups:
  - name: bar
    rules:
      - record: conns
        expr: max(vm_tcplistener_conns)"#
            }
            "/bad-multi-doc" => {
                r#"
bad_field:
  - name: foo
    rules:
      - record: conns
        expr: max(vm_tcplistener_conns)
---
groups:
  - name: bar
    rules:
      - record: conns
        expr: max(vm_tcplistener_conns)"#
            }
            path => panic!("unexpected {path}"),
        };
        w.write_all(body.as_bytes()).unwrap();
    });
    let f = |paths: &[&str], is_error: bool| {
        let urls: Vec<String> = paths.iter().map(|p| format!("{}{p}", srv.url)).collect();
        assert_eq!(parse(&urls, Some(validate_templates), true).is_err(), is_error, "{paths:?}");
    };

    f(&["/good-alert", "/good-rr", "/good-multi-doc"], false);
    f(&["/bad"], true);
    f(&["/bad-multi-doc"], true);
    f(&["/good-alert", "/bad"], true);
}

#[test]
fn parse_success() {
    let paths = owned(&["config/testdata/rules/*good.rules", "config/testdata/dir/*good.*"]);
    assert!(!parse(&paths, Some(validate_templates), true).unwrap().is_empty());
}

#[test]
fn parse_failure() {
    let f = |path: &str, want: &str| expect_error(parse(&owned(&[path]), Some(validate_templates), true), want);
    f("config/testdata/rules/rules_interval_bad.rules", "eval_offset should be smaller than interval");
    f("config/testdata/rules/rules0-bad.rules", "unexpected token");
    f("config/testdata/dir/rules0-bad.rules", "invalid annotations");
    f("config/testdata/dir/rules1-bad.rules", "duplicate in file");
    f("config/testdata/dir/rules2-bad.rules", "function \"unknown\" not defined");
    f("config/testdata/dir/rules3-bad.rules", "either `record` or `alert` must be set");
    f("config/testdata/dir/rules4-bad.rules", "either `record` or `alert` must be set");
    f("config/testdata/rules/rules1-bad.rules", "bad GraphiteQL expr");
    f("config/testdata/rules/vlog-rules0-bad.rules", "bad LogsQL expr");
    f("config/testdata/dir/rules6-bad.rules", "missing ':' in header");
    f("config/testdata/rules/rules-multi-doc-bad.rules", "unknown fields");
    f("config/testdata/rules/rules-multi-doc-duplicates-bad.rules", "duplicate");
    f("http://unreachable-url", "failed to");
}

#[test]
fn rule_validate() {
    let rule = |record: &str, alert: &str, expr: &str| Rule {
        record: record.to_owned(),
        alert: alert.to_owned(),
        expr: expr.to_owned(),
        ..Rule::default()
    };
    assert!(rule("", "", "").validate().is_err(), "expected empty name error");
    assert!(rule("", "alert", "").validate().is_err(), "expected empty expr error");
    let labels = BTreeMap::from([("__name__".to_owned(), "test".to_owned())]);
    assert!(Rule { labels, ..rule("record", "", "sum(test)") }.validate().is_err(), "invalid rule label");
    rule("", "alert", "test>0").validate().unwrap();
}

#[test]
fn group_validate_failure() {
    let f = |data: &str, expressions: bool, want: &str| expect_error(parse_data(data, false, expressions), want);

    f(
        r#"
groups:
- name: ""
"#,
        false,
        "group name must be set",
    );

    f(
        r#"
groups:
- name: both record and alert are not set
  rules:
  - expr: "sum(up == 0 ) by (host)"
    for: 10ms
  - expr: "sumSeries(time('foo.bar',10))"
"#,
        false,
        "invalid rule",
    );

    f(
        r#"
groups:
- name: negative interval
  interval: -1ms
"#,
        false,
        "interval shouldn't be lower than 0",
    );

    f(
        r#"
groups:
- name: overflowing interval
  interval: 100000000y
"#,
        false,
        "interval: duration \"100000000y\" must be in the range",
    );

    f(
        r#"
groups:
- name: too big eval_offset
  interval: 1m
  eval_offset: 2m
"#,
        false,
        "eval_offset should be smaller than interval",
    );

    f(
        r#"
groups:
- name: too big negative eval_offset
  interval: 1m
  eval_offset: -2m
"#,
        false,
        "eval_offset should be smaller than interval",
    );

    f(
        r#"
groups:
- name: wrong limit
  limit: -1
"#,
        false,
        "invalid limit",
    );

    f(
        r#"
groups:
- name: wrong concurrency
  concurrency: -1
"#,
        false,
        "invalid concurrency",
    );

    f(
        r#"
groups:
- name: test
  rules:
  - alert: alert
    expr: up == 1
  - alert: alert
    expr: up == 1
"#,
        false,
        "duplicate",
    );

    f(
        r#"
groups:
- name: test
  rules:
  - alert: alert
    expr: up == 1
    labels:
      summary: "{{ value|query }}"
  - alert: alert
    expr: up == 1
    labels:
      summary: "{{ value|query }}"
"#,
        false,
        "duplicate",
    );

    f(
        r#"
groups:
- name: test
  rules:
  - record: record
    expr: up == 1
    labels:
      summary: "{{ value|query }}"
  - record: record
    expr: up == 1
    labels:
      summary: "{{ value|query }}"
"#,
        false,
        "duplicate",
    );

    f(
        r#"
groups:
- name: test thanos
  type: thanos
  rules:
  - alert: alert
    expr: up == 1
    labels:
      description: "{{ value|query }}"
"#,
        true,
        "unknown datasource type",
    );

    // validate expressions
    f(
        r#"
groups:
- name: test prometheus expr
  type: prometheus
  rules:
  - record: record
    expr: "up | 0"
"#,
        true,
        "bad MetricsQL expr",
    );

    f(
        r#"
groups:
- name: test graphite expr
  type: graphite
  rules:
  - alert: alert
    expr: up == 1
    labels:
      description: some-description
"#,
        true,
        "bad GraphiteQL expr",
    );

    f(
        r#"
groups:
- name: test vlogs expr
  type: vlogs
  rules:
  - alert: alert
    expr: "stats count(*) as requests"
"#,
        true,
        "bad LogsQL expr",
    );

    f(
        r#"
groups:
- name: test vlogs expr multipart
  type: vlogs
  rules:
  - alert: alert
    expr: "_time: 1m | stats by (path, _time: 1m) count(*) as requests"
"#,
        true,
        "bad LogsQL expr",
    );

    f(
        r#"
groups:
- name: test graphite with prometheus expr
  type: graphite
  rules:
  - record: r1
    expr: "sumSeries(time('foo.bar',10))"
    for: 10ms
  - record: r2
    expr: "sum(up == 0 ) by (host)"
"#,
        true,
        "bad GraphiteQL expr",
    );

    f(
        r#"
groups:
- name: test vlogs with prometheus expr
  type: vlogs
  rules:
  - record: r1
    expr: "sum(up == 0 ) by (host)"
    for: 10ms
"#,
        true,
        "bad LogsQL expr",
    );

    f(
        r#"
groups:
- name: test prometheus with vlogs expr
  type: prometheus
  rules:
  - record: r1
    expr: "* | stats by (path) count()"
    for: 10ms
"#,
        true,
        "bad MetricsQL expr",
    );
}

#[test]
fn group_validate_success() {
    let f = |data: &str, templates: bool, expressions: bool| {
        parse_data(data, templates, expressions).unwrap();
    };

    f(
        r#"
groups:
- name: test
  rules:
  - record: record
    expr: "up | 0"
"#,
        false,
        false,
    );

    f(
        r#"
groups:
- name: test
  rules:
  - alert: alert
    expr: up == 1
    labels:
      summary: "{{ value|query }}"
"#,
        false,
        false,
    );

    // validate annotations
    f(
        r#"
groups:
- name: test
  rules:
  - alert: alert
    expr: up == 1
    labels:
      summary: "\n{{ with printf \"node_memory_MemTotal{job='node',instance='%s'}\" \"localhost\" | query }}\n  {{ . | first | value | humanize1024 }}B\n{{ end }}"
"#,
        true,
        false,
    );

    // validate expressions
    f(
        r#"
groups:
- name: test prometheus
  type: prometheus
  rules:
  - alert: alert
    expr: up == 1
    labels:
      description: "{{ value|query }}"
"#,
        false,
        true,
    );

    f(
        r#"
groups:
- name: test victorialogs
  type: vlogs
  rules:
  - alert: alert
    expr: " _time: 1m | stats count(*) as requests"
    labels:
      description: "{{ value|query }}"
"#,
        false,
        true,
    );
}

fn rule(is_alert: bool, name: &str, expr: &str, labels: &[(&str, &str)]) -> Rule {
    let mut r = Rule {
        expr: expr.to_owned(),
        labels: labels.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect(),
        ..Rule::default()
    };
    name.clone_into(if is_alert { &mut r.alert } else { &mut r.record });
    r
}

#[test]
fn hash_rule_not_equal() {
    let f = |a: Rule, b: Rule| assert_ne!(hash_rule(&a), hash_rule(&b), "{a} {b}");
    let up = "up == 1";
    let both = [("foo", "bar"), ("baz", "foo")];

    f(rule(true, "record", up, &[]), rule(false, "record", up, &[]));
    f(rule(false, "record", up, &[]), rule(false, "record", "up == 2", &[]));
    f(rule(true, "alert", up, &both), rule(true, "alert", up, &[("baz", "foo"), ("foo", "baz")]));
    f(rule(true, "alert", up, &both), rule(true, "alert", up, &[("baz", "foo")]));
    f(rule(true, "alert", up, &both), rule(true, "alert", up, &[]));
}

#[test]
fn hash_rule_equal() {
    let f = |a: Rule, b: Rule| assert_eq!(hash_rule(&a), hash_rule(&b), "{a} {b}");
    let up = "up == 1";
    let both = [("foo", "bar"), ("baz", "foo")];

    f(rule(false, "record", up, &[]), rule(false, "record", up, &[]));
    f(rule(true, "alert", up, &[]), rule(true, "alert", up, &[]));
    f(rule(true, "alert", up, &both), rule(true, "alert", up, &both));
    f(rule(true, "alert", up, &both), rule(true, "alert", up, &[both[1], both[0]]));
    f(rule(true, "record", up, &[]), rule(true, "record", up, &[]));
    let minute = Some(Duration::MINUTE);
    f(Rule { for_: minute, keep_firing_for: minute, ..rule(true, "alert", up, &[]) }, rule(true, "alert", up, &[]));
}

/// The group `data`.
fn parse_group(data: &str) -> Group {
    let indented: String = data.trim().lines().map(|l| format!("  {l}\n")).collect();
    let mut groups = parse_config(format!("groups:\n-\n{indented}").as_bytes()).unwrap();
    assert_eq!(groups.len(), 1);
    groups.remove(0)
}

#[test]
fn group_checksum() {
    let f = |name: &str, data: &str, new_data: &str| {
        let (g, ng) = (parse_group(data), parse_group(new_data));
        assert!(!g.checksum.is_empty());
        assert_ne!(g.checksum, ng.checksum, "{name}");
    };

    f(
        "Ok",
        r#"
name: TestGroup
rules:
  - alert: ExampleAlertAlwaysFiring
    expr: sum by(job) (up == 1)
  - record: handler:requests:rate5m
    expr: sum(rate(prometheus_http_requests_total[5m])) by (handler)
"#,
        r#"
name: TestGroup
rules:
  - record: handler:requests:rate5m
    expr: sum(rate(prometheus_http_requests_total[5m])) by (handler)
  - alert: ExampleAlertAlwaysFiring
    expr: sum by(job) (up == 1)
"#,
    );

    f(
        "`for` change",
        r#"
name: TestGroup
rules:
  - alert: ExampleAlertWithFor
    expr: sum by(job) (up == 1)
    for: 5m
"#,
        r#"
name: TestGroup
rules:
  - alert: ExampleAlertWithFor
    expr: sum by(job) (up == 1)
"#,
    );

    f(
        "`interval` change",
        r#"
name: TestGroup
interval: 2s
rules:
  - alert: ExampleAlertWithFor
    expr: sum by(job) (up == 1)
"#,
        r#"
name: TestGroup
interval: 4s
rules:
  - alert: ExampleAlertWithFor
    expr: sum by(job) (up == 1)
"#,
    );

    f(
        "`concurrency` change",
        r#"
name: TestGroup
concurrency: 2
rules:
  - alert: ExampleAlertWithFor
    expr: sum by(job) (up == 1)
"#,
        r#"
name: TestGroup
concurrency: 16
rules:
  - alert: ExampleAlertWithFor
    expr: sum by(job) (up == 1)
"#,
    );

    f(
        "`params` change",
        r#"
name: TestGroup
params:
    nocache: ["1"]
rules:
  - alert: foo
    expr: sum by(job) (up == 1)
"#,
        r#"
name: TestGroup
params:
    nocache: ["0"]
rules:
  - alert: foo
    expr: sum by(job) (up == 1)
"#,
    );

    f(
        "`limit` change",
        r#"
name: TestGroup
limit: 5
rules:
  - alert: foo
    expr: sum by(job) (up == 1)
"#,
        r#"
name: TestGroup
limit: 10
rules:
  - alert: foo
    expr: sum by(job) (up == 1)
"#,
    );

    f(
        "`headers` change",
        r#"
name: TestGroup
headers:
  - "TenantID: foo"
rules:
  - alert: foo
    expr: sum by(job) (up == 1)
"#,
        r#"
name: TestGroup
headers:
  - "TenantID: bar"
rules:
  - alert: foo
    expr: sum by(job) (up == 1)
"#,
    );

    f(
        "`notifier_headers` change",
        r#"
name: TestGroup
notifier_headers:
  - "TenantID: foo"
rules:
  - alert: foo
    expr: sum by(job) (up == 1)
"#,
        r#"
name: TestGroup
notifier_headers:
  - "TenantID: bar"
rules:
  - alert: foo
    expr: sum by(job) (up == 1)
"#,
    );

    f(
        "`debug` change",
        r#"
name: TestGroup
rules:
  - alert: foo
    expr: sum by(job) (up == 1)
"#,
        r#"
name: TestGroup
rules:
  - alert: foo
    expr: sum by(job) (up == 1)
    debug: true
"#,
    );

    f(
        "`update_entries_limit` change",
        r#"
name: TestGroup
rules:
  - alert: foo
    expr: sum by(job) (up == 1)
"#,
        r#"
name: TestGroup
rules:
  - alert: foo
    expr: sum by(job) (up == 1)
    update_entries_limit: 33
"#,
    );
}

#[test]
fn group_params() {
    let f = |data: &str, want: &[(&str, &str)]| {
        let mut params = Values::default();
        want.iter().for_each(|(k, v)| params.add(k, v));
        assert_eq!(parse_group(data).params.encode(), params.encode());
    };

    // no params
    f(
        r#"
name: TestGroup
rules:
  - alert: ExampleAlertAlwaysFiring
    expr: sum by(job) (up == 1)
"#,
        &[],
    );

    // params
    f(
        r#"
name: TestGroup
params:
  nocache: ["1"]
  denyPartialResponse: ["true"]
rules:
  - alert: ExampleAlertAlwaysFiring
    expr: sum by(job) (up == 1)
"#,
        &[("nocache", "1"), ("denyPartialResponse", "true")],
    );
}

/// The results of Go, which doesn't parse rule files strictly.
#[test]
fn yaml_is_not_strict() {
    let group = |fields: &str| {
        let data = format!("groups:\n- name: a\n  {fields}\n  rules: [{{record: x, expr: y}}]\n");
        parse_data(&data, true, true).map(|mut groups| groups.remove(0))
    };
    assert_eq!(group("interval: 1m\n  interval: 2m").unwrap().interval, Some(Duration(2 * Duration::MINUTE.0)));
    let labels = |s: &str| group(s).unwrap().labels.into_iter().collect::<Vec<_>>();
    let want = [("b".to_owned(), "2".to_owned())];
    assert_eq!(labels("labels: {b: 1, b: 2}"), want);
    assert_eq!(labels("labels: {<<: {b: 1}, b: 2}"), want);
    for (limit, want) in [("1_000", 1000), ("0x10", 16), ("010", 8), ("2.0", 2), ("1.5", 1), ("1e3", 1000), ("+7", 7)] {
        assert_eq!(group(&format!("limit: {limit}")).unwrap().limit, Some(want), "{limit}");
    }
    for limit in ["'5'", "a", "1e30", "[1]", "true"] {
        expect_error(group(&format!("limit: {limit}")), "into int");
    }
    let data = "groups: [{name: a, rules: [{id: 5, record: x, expr: y}]}]";
    let want = parse_data("groups: [{name: a, rules: [{record: x, expr: y}]}]", true, true).unwrap();
    assert_eq!(parse_data(data, true, true).unwrap()[0].rules[0].id, want[0].rules[0].id);
}
