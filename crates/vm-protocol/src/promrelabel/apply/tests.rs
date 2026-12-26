// Generated from lib/promrelabel/relabel_test.go.
use super::*;

mod apply_first;
mod apply_second;
use crate::promrelabel::config::parse_relabel_config;
use crate::promrelabel::{MultiLineRegex, RelabelConfig, parse_relabel_configs_data};
use crate::promutil::Labels;

fn step(rule: &str, input: &str, output: &str) -> DebugStep {
    DebugStep { rule: rule.into(), input: input.into(), output: output.into() }
}

fn matcher(pattern: &str, s: &str) -> bool {
    let rc =
        RelabelConfig { action: "labeldrop".into(), regex: Some(MultiLineRegex::new(pattern)), ..Default::default() };
    parse_relabel_config(&rc).expect("unexpected error in parse_relabel_config").regex.match_string(s)
}

#[test]
fn sanitize_metric_name() {
    let f = |s: &str, want: &str| {
        assert_eq!(super::sanitize_metric_name(s), want, "{s:?}");
    };
    f("", "");
    f("a", "a");
    f("foo.bar/baz:a", "foo_bar_baz:a");
    f("foo...bar", "foo___bar");
}

#[test]
fn sanitize_label_name() {
    let f = |s: &str, want: &str| {
        assert_eq!(super::sanitize_label_name(s), want, "{s:?}");
    };
    f("", "");
    f("a", "a");
    f("foo.bar/baz:a", "foo_bar_baz_a");
    f("foo...bar", "foo___bar");
}

#[test]
fn labels_to_string() {
    let f = |labels: &[(&str, &str)], want: &str| {
        let labels: Vec<Label> = labels.iter().map(|&(n, v)| Label::owned(n, v)).collect();
        assert_eq!(super::labels_to_string(&labels), want);
    };
    f(&[], "{}");
    f(&[("__name__", "foo")], "foo");
    f(&[("foo", "bar")], r#"{foo="bar"}"#);
    f(&[("foo", "bar"), ("a", "bc")], r#"{a="bc",foo="bar"}"#);
    f(&[("foo", "bar"), ("__name__", "xxx"), ("a", "bc")], r#"xxx{a="bc",foo="bar"}"#);
}

#[test]
fn parsed_relabel_configs_apply_debug() {
    let f = |config: &str, metric: &str, want: &[DebugStep]| {
        let pcs = parse_relabel_configs_data(config.as_bytes()).unwrap();
        let labels = Labels::must_from_string(metric);
        let mut l = labels.labels;
        assert_eq!(pcs.apply_debug(&mut l), want, "{config} {metric}");
    };
    f("", "foo", &[]);
    f(
        r#"
- target_label: abc
  replacement: xyz
"#,
        r#"foo{bar="baz"}"#,
        &[step(
            r#"target_label: abc
replacement: xyz
"#,
            r#"foo{bar="baz"}"#,
            r#"foo{abc="xyz",bar="baz"}"#,
        )],
    );
    f(
        r#"
- target_label: bar
  replacement: ''
"#,
        r#"foo{bar="baz"}"#,
        &[
            step(
                r#"target_label: bar
replacement: ""
"#,
                r#"foo{bar="baz"}"#,
                r#"foo{bar=""}"#,
            ),
            step("remove empty labels", r#"foo{bar=""}"#, "foo"),
        ],
    );
    f(
        r#"
- action: drop
  source_labels: [bar]
  regex: baz
"#,
        r#"foo{bar="baz",abc="def"}"#,
        &[step(
            r#"action: drop
source_labels: [bar]
regex: baz
"#,
            r#"foo{abc="def",bar="baz"}"#,
            "{}",
        )],
    );
    f(
        r#"
- action: labeldrop
  regex: "foo.*"
- target_label: foobar
  replacement: "abc"
"#,
        r#"m{foo="x",foobc="123",a="b"}"#,
        &[
            step(
                r#"action: labeldrop
regex: foo.*
"#,
                r#"m{a="b",foo="x",foobc="123"}"#,
                r#"m{a="b"}"#,
            ),
            step(
                r#"target_label: foobar
replacement: abc
"#,
                r#"m{a="b"}"#,
                r#"m{a="b",foobar="abc"}"#,
            ),
        ],
    );
}

#[test]
fn parsed_relabel_configs_apply() {
    let f = |config: &str, metric: &str, is_finalize: bool, want: &str| {
        let pcs = parse_relabel_configs_data(config.as_bytes()).unwrap();
        let labels = Labels::must_from_string(metric);
        let mut l = labels.labels;
        pcs.apply(&mut l, 0);
        if is_finalize {
            finalize_labels(&mut l);
        }
        sort_labels(&mut l);
        assert_eq!(super::labels_to_string(&l), want, "{config} {metric}");
    };
    apply_first::rows(f);
    apply_second::rows(f);
}

#[test]
fn test_finalize_labels() {
    let f = |metric: &str, want: &str| {
        let labels = Labels::must_from_string(metric);
        let mut l = labels.labels;
        finalize_labels(&mut l);
        assert_eq!(super::labels_to_string(&l), want, "{metric}");
    };
    f("{}", "{}");
    f(r#"{foo="bar",__aaa="ass",instance="foo.com"}"#, r#"{foo="bar",instance="foo.com"}"#);
    f(r#"{foo="bar",instance="ass",__address__="foo.com"}"#, r#"{foo="bar",instance="ass"}"#);
    f(r#"{foo="bar",abc="def",__address__="foo.com"}"#, r#"{abc="def",foo="bar"}"#);
}

#[test]
fn fill_label_references() {
    let f = |replacement: &str, metric: &str, want: &str| {
        let labels = Labels::must_from_string(metric);
        let mut dst = Vec::new();
        super::fill_label_references(&mut dst, replacement, &labels.labels);
        assert_eq!(String::from_utf8_lossy(&dst), want, "{replacement} {metric}");
    };
    f("", r#"foo{bar="baz"}"#, "");
    f("abc", r#"foo{bar="baz"}"#, "abc");
    f("foo{{bar", r#"foo{bar="baz"}"#, "foo{{bar");
    f("foo-$1", r#"foo{bar="baz"}"#, "foo-$1");
    f("foo{{bar}}", r#"foo{bar="baz"}"#, "foobaz");
    f("{{bar}}", r#"foo{bar="baz"}"#, "baz");
    f("{{bar}}-aa", r#"foo{bar="baz"}"#, "baz-aa");
    f("{{bar}}-aa{{__name__}}.{{bar}}{{non-existing-label}}", r#"foo{bar="baz"}"#, "baz-aafoo.baz");
}

#[test]
fn regex_match_string_success() {
    let f = |pattern: &str, s: &str| {
        assert!(matcher(pattern, s), "{pattern:?} {s:?}");
    };
    f("", "");
    f("foo", "foo");
    f(".*", "");
    f(".*", "foo");
    f("foo.*", "foobar");
    f("foo.+", "foobar");
    f("f.+o", "foo");
    f("foo|bar", "bar");
    f("^(foo|bar)$", "foo");
    f("foo.+", "foobar");
    f("^foo$", "foo");
}

#[test]
fn regexp_match_string_failure() {
    let f = |pattern: &str, s: &str| {
        assert!(!matcher(pattern, s), "{pattern:?} {s:?}");
    };
    f("", "foo");
    f("foo", "");
    f("foo.*", "foa");
    f("foo.+", "foo");
    f("f.+o", "foor");
    f("foo|bar", "barz");
    f("^(foo|bar)$", "xfoo");
    f("foo.+", "foo");
    f("^foo$", "foobar");
}

#[test]
fn parsed_relabel_configs_apply_for_multiple_series() {
    let f = |config: &str, metrics: &[&str], want: &[&str]| {
        let pcs = parse_relabel_configs_data(config.as_bytes()).unwrap();
        let mut labels = Vec::new();
        let mut total = 0;
        for metric in metrics {
            labels.extend(Labels::must_from_string(metric).labels);
            pcs.apply(&mut labels, total);
            sort_labels(&mut labels);
            total = labels.len();
        }
        let got: Vec<String> = labels.iter().map(|l| super::labels_to_string(std::slice::from_ref(l))).collect();
        assert_eq!(got, want, "{config}");
    };
    f(
        r#"
- action: drop
  if: '{__name__!~"smth"}' 
"#,
        &["smth", "notthis"],
        &["smth"],
    );
    f(
        r#"
- action: drop
  if: '{__name__!~"smth"}'
"#,
        &["notthis", "smth"],
        &["smth"],
    );
}
