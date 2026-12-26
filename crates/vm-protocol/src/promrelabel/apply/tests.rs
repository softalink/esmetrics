// Generated from lib/promrelabel/relabel_test.go.
use super::*;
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
    f("", "{}", false, "{}");
    f("", "{}", true, "{}");
    f("", r#"{foo="bar"}"#, false, r#"{foo="bar"}"#);
    f("", r#"xxx{foo="bar",__aaa="yyy"}"#, false, r#"xxx{__aaa="yyy",foo="bar"}"#);
    f("", r#"xxx{foo="bar",__aaa="yyy"}"#, true, r#"xxx{foo="bar"}"#);
    f(
        r#"
- action: replace
  target_label: bar
"#,
        "{}",
        false,
        "{}",
    );
    f(
        r#"
- action: replace
  source_labels: ["foo"]
  target_label: bar
"#,
        "{}",
        false,
        "{}",
    );
    f(
        r#"
- action: replace
  source_labels: ["foo"]
  target_label: "bar"
"#,
        r#"{xxx="yyy"}"#,
        false,
        r#"{xxx="yyy"}"#,
    );
    f(
        r#"
- action: replace
  source_labels: ["foo"]
  target_label: "bar"
  regex: ".+"
"#,
        r#"{xxx="yyy"}"#,
        false,
        r#"{xxx="yyy"}"#,
    );
    f(
        r#"
- action: replace
  source_labels: ["foo"]
  target_label: "xxx"
  regex: ".+"
"#,
        r#"{xxx="yyy"}"#,
        false,
        r#"{xxx="yyy"}"#,
    );
    f(
        r#"
- action: replace
  if: '{foo="bar"}'
  source_labels: ["xxx", "foo"]
  target_label: "bar"
  replacement: "a-$1-b"
"#,
        r#"{xxx="yyy"}"#,
        false,
        r#"{xxx="yyy"}"#,
    );
    f(
        r#"
- action: replace
  source_labels: ["xxx", "foo"]
  target_label: "bar"
  replacement: "a-$1-b"
"#,
        r#"{xxx="yyy"}"#,
        false,
        r#"{bar="a-yyy;-b",xxx="yyy"}"#,
    );
    f(
        r#"
- action: replace
  source_labels: ["xxx", "foo"]
  target_label: "xxx"
"#,
        r#"{xxx="yyy"}"#,
        false,
        r#"{xxx="yyy;"}"#,
    );
    f(
        r#"
- action: replace
  source_labels: ["foo"]
  target_label: "xxx"
"#,
        r#"{xxx="yyy"}"#,
        false,
        "{}",
    );
    f(
        r#"
- action: replace
  if: '{xxx=~".y."}'
  source_labels: ["xxx", "foo"]
  target_label: "bar"
  replacement: "a-$1-b"
"#,
        r#"{xxx="yyy"}"#,
        false,
        r#"{bar="a-yyy;-b",xxx="yyy"}"#,
    );
    f(
        r#"
- action: replace
  source_labels: ["foo"]
  target_label: "foo"
  regex: "xxx"
  replacement: ""
"#,
        r#"{foo="xxx",bar="baz"}"#,
        false,
        r#"{bar="baz"}"#,
    );
    f(
        r#"
- action: replace
  source_labels: ["foo"]
  target_label: "foo"
  regex: "xxx"
  replacement: ""
"#,
        r#"{foo="yyy",bar="baz"}"#,
        false,
        r#"{bar="baz",foo="yyy"}"#,
    );
    f(
        r#"
- action: replace
  source_labels: ["xxx", "foo"]
  regex: "yyy;.+"
  target_label: "foo"
  replacement: ""
"#,
        r#"{xxx="yyy",foo="bar"}"#,
        false,
        r#"{xxx="yyy"}"#,
    );
    f(
        r#"
- action: replace
  source_labels: ["xxx", "foo"]
  regex: "yyy;.+"
  target_label: "foo"
  replacement: ""
"#,
        r#"{xxx="yyyz",foo="bar"}"#,
        false,
        r#"{foo="bar",xxx="yyyz"}"#,
    );
    f(
        r#"
- action: replace
  source_labels: ["xxx", "foo"]
  target_label: "bar-$1"
  replacement: "a-$1-b"
"#,
        r#"{xxx="yyy"}"#,
        false,
        r#"{bar-yyy;="a-yyy;-b",xxx="yyy"}"#,
    );
    f(
        r#"
- action: replace_all
  source_labels: [foo]
  target_label: "bar"
"#,
        "{}",
        false,
        "{}",
    );
    f(
        r#"
- action: replace_all
  source_labels: ["foo"]
  target_label: "bar"
"#,
        "{}",
        false,
        "{}",
    );
    f(
        r#"
- action: replace_all
  source_labels: ["foo"]
  target_label: "bar"
"#,
        r#"{xxx="yyy"}"#,
        false,
        r#"{xxx="yyy"}"#,
    );
    f(
        r#"
- action: replace_all
  source_labels: ["foo"]
  target_label: "bar"
  regex: ".+"
"#,
        r#"{xxx="yyy"}"#,
        false,
        r#"{xxx="yyy"}"#,
    );
    f(
        r#"
- action: replace_all
  if: 'foo'
  source_labels: ["xxx"]
  target_label: "xxx"
  regex: "-"
  replacement: "."
"#,
        r#"{xxx="a-b-c"}"#,
        false,
        r#"{xxx="a-b-c"}"#,
    );
    f(
        r#"
- action: replace_all
  source_labels: ["xxx"]
  target_label: "xxx"
  regex: "-"
  replacement: "."
"#,
        r#"{xxx="a-b-c"}"#,
        false,
        r#"{xxx="a.b.c"}"#,
    );
    f(
        r#"
- action: replace_all
  if: '{non_existing_label=~".*"}'
  source_labels: ["xxx"]
  target_label: "xxx"
  regex: "-"
  replacement: "."
"#,
        r#"{xxx="a-b-c"}"#,
        false,
        r#"{xxx="a.b.c"}"#,
    );
    f(
        r#"
- action: replace_all
  source_labels: ["xxx", "foo"]
  target_label: "xxx"
  regex: "(;)"
  replacement: "-$1-"
"#,
        r#"{xxx="y;y"}"#,
        false,
        r#"{xxx="y-;-y-;-"}"#,
    );
    f(
        r#"
- action: replace
  source_labels: ["xxx"]
  target_label: "bar"
  replacement: "a-$1"
- action: replace
  source_labels: ["bar"]
  target_label: "zar"
  replacement: "b-$1"
"#,
        r#"{xxx="yyy",instance="a.bc"}"#,
        true,
        r#"{bar="a-yyy",instance="a.bc",xxx="yyy",zar="b-a-yyy"}"#,
    );
    f(
        r#"
- action: replace
  source_labels: ["foo"]
  target_label: "foo"
  replacement: "a-$1"
"#,
        r#"{foo="aaxx"}"#,
        true,
        r#"{foo="a-aaxx"}"#,
    );
    f(
        r#"
- action: replace
  target_label: foo
  replacement: "foobar"
"#,
        "{}",
        true,
        r#"{foo="foobar"}"#,
    );
    f(
        r#"
- action: keep_if_contains
  target_label: foo
  source_labels: [bar]
"#,
        r#"{x="y"}"#,
        true,
        r#"{x="y"}"#,
    );
    f(
        r#"
- action: keep_if_contains
  target_label: foo
  source_labels: [bar]
"#,
        r#"{bar="aaa"}"#,
        true,
        "{}",
    );
    f(
        r#"
- action: keep_if_contains
  target_label: foo
  source_labels: [bar]
"#,
        r#"{foo="aaa"}"#,
        true,
        r#"{foo="aaa"}"#,
    );
    f(
        r#"
- action: keep_if_contains
  target_label: foo
  source_labels: [bar]
"#,
        r#"{bar="aaa",foo="aaa"}"#,
        true,
        r#"{bar="aaa",foo="aaa"}"#,
    );
    f(
        r#"
- action: keep_if_contains
  target_label: foo
  source_labels: [bar, baz]
"#,
        r#"{bar="aaa",foo="aaa",baz="aaa"}"#,
        true,
        r#"{bar="aaa",baz="aaa",foo="aaa"}"#,
    );
    f(
        r#"
- action: keep_if_contains
  target_label: foo
  source_labels: [bar]
"#,
        r#"{bar="aaa",foo="bbb"}"#,
        true,
        "{}",
    );
    f(
        r#"
- action: keep_if_contains
  target_label: foo
  source_labels: [bar, baz]
"#,
        r#"{bar="aaa",foo="aaa",baz="bbb"}"#,
        true,
        "{}",
    );
    f(
        r#"
- action: drop_if_contains
  target_label: foo
  source_labels: [bar]
"#,
        r#"{x="y"}"#,
        true,
        "{}",
    );
    f(
        r#"
- action: drop_if_contains
  target_label: foo
  source_labels: [bar]
"#,
        r#"{bar="aaa"}"#,
        true,
        r#"{bar="aaa"}"#,
    );
    f(
        r#"
- action: drop_if_contains
  target_label: foo
  source_labels: [bar]
"#,
        r#"{foo="aaa"}"#,
        true,
        "{}",
    );
    f(
        r#"
- action: drop_if_contains
  target_label: foo
  source_labels: [bar]
"#,
        r#"{bar="aaa",foo="aaa"}"#,
        true,
        "{}",
    );
    f(
        r#"
- action: drop_if_contains
  target_label: foo
  source_labels: [bar, baz]
"#,
        r#"{bar="aaa",foo="aaa",baz="aaa"}"#,
        true,
        "{}",
    );
    f(
        r#"
- action: drop_if_contains
  target_label: foo
  source_labels: [bar]
"#,
        r#"{bar="aaa",foo="bbb"}"#,
        true,
        r#"{bar="aaa",foo="bbb"}"#,
    );
    f(
        r#"
- action: drop_if_contains
  target_label: foo
  source_labels: [bar, baz]
"#,
        r#"{bar="aaa",foo="aaa",baz="bbb"}"#,
        true,
        r#"{bar="aaa",baz="bbb",foo="aaa"}"#,
    );
    f(
        r#"
- action: keep_if_equal
  source_labels: ["foo", "bar"]
"#,
        "{}",
        true,
        "{}",
    );
    f(
        r#"
- action: keep_if_equal
  source_labels: ["xxx", "bar"]
"#,
        r#"{xxx="yyy"}"#,
        true,
        "{}",
    );
    f(
        r#"
- action: keep_if_equal
  source_labels: ["xxx", "bar"]
"#,
        r#"{xxx="yyy",bar="yyy"}"#,
        true,
        r#"{bar="yyy",xxx="yyy"}"#,
    );
    f(
        r#"
- action: drop_if_equal
  source_labels: ["foo", "bar"]
"#,
        "{}",
        true,
        "{}",
    );
    f(
        r#"
- action: drop_if_equal
  source_labels: ["xxx", "bar"]
"#,
        r#"{xxx="yyy"}"#,
        true,
        r#"{xxx="yyy"}"#,
    );
    f(
        r#"
- action: drop_if_equal
  source_labels: [xxx, bar]
"#,
        r#"{xxx="yyy",bar="yyy"}"#,
        true,
        "{}",
    );
    f(
        r#"
- action: keepequal
  source_labels: [foo]
  target_label: bar
"#,
        r#"{foo="a",bar="a"}"#,
        true,
        r#"{bar="a",foo="a"}"#,
    );
    f(
        r#"
- action: keepequal
  source_labels: [foo]
  target_label: bar
"#,
        r#"{foo="a",bar="x"}"#,
        true,
        "{}",
    );
    f(
        r#"
- action: dropequal
  source_labels: [foo]
  target_label: bar
"#,
        r#"{foo="a",bar="a"}"#,
        true,
        "{}",
    );
    f(
        r#"
- action: dropequal
  source_labels: [foo]
  target_label: bar
"#,
        r#"{foo="a",bar="x"}"#,
        true,
        r#"{bar="x",foo="a"}"#,
    );
    f(
        r#"
- action: keep
  source_labels: [foo]
  regex: ".+"
"#,
        "{}",
        true,
        "{}",
    );
    f(
        r#"
- action: keep
  source_labels: [foo]
  regex: ".+"
"#,
        r#"{xxx="yyy"}"#,
        true,
        "{}",
    );
    f(
        r#"
- action: keep
  if: '{foo="bar"}'
"#,
        r#"{foo="yyy"}"#,
        false,
        "{}",
    );
    f(
        r#"
- action: keep
  if: ['foobar', '{foo="yyy"}', '{a="b"}']
"#,
        r#"{foo="yyy"}"#,
        false,
        r#"{foo="yyy"}"#,
    );
    f(
        r#"
- action: keep
  source_labels: [foo]
  regex: "yyy"
"#,
        r#"{foo="yyy"}"#,
        false,
        r#"{foo="yyy"}"#,
    );
    f(
        r#"
- action: keep
  source_labels: ["foo"]
  regex: ".+"
"#,
        r#"{foo="yyy"}"#,
        false,
        r#"{foo="yyy"}"#,
    );
    f(
        r#"
- action: keep_metrics
  regex:
  - foo
  - bar
"#,
        "xxx",
        true,
        "{}",
    );
    f(
        r#"
- action: keep_metrics
  if: 'bar'
"#,
        "foo",
        true,
        "{}",
    );
    f(
        r#"
- action: keep_metrics
  if: 'foo'
"#,
        "foo",
        true,
        "foo",
    );
    f(
        r#"
- action: keep_metrics
  regex:
  - foo
  - bar
"#,
        "foo",
        true,
        "foo",
    );
    f(
        r#"
- action: drop
  source_labels: [foo]
  regex: ".+"
"#,
        "{}",
        false,
        "{}",
    );
    f(
        r#"
- action: drop
  source_labels: [foo]
  regex: ".+"
"#,
        r#"{xxx="yyy"}"#,
        true,
        r#"{xxx="yyy"}"#,
    );
    f(
        r#"
- action: drop
  if: '{foo="bar"}'
"#,
        r#"{foo="yyy"}"#,
        true,
        r#"{foo="yyy"}"#,
    );
    f(
        r#"
- action: drop
  if: '{foo="yyy"}'
"#,
        r#"{foo="yyy"}"#,
        true,
        "{}",
    );
    f(
        r#"
- action: drop
  source_labels: [foo]
  regex: yyy
"#,
        r#"{foo="yyy"}"#,
        true,
        "{}",
    );
    f(
        r#"
- action: drop
  source_labels: [foo]
  regex: ".+"
"#,
        r#"{foo="yyy"}"#,
        true,
        "{}",
    );
    f(
        r#"
- action: drop_metrics
  regex:
  - foo
  - bar
"#,
        "xxx",
        true,
        "xxx",
    );
    f(
        r#"
- action: drop_metrics
  if: bar
"#,
        "foo",
        true,
        "foo",
    );
    f(
        r#"
- action: drop_metrics
  if: foo
"#,
        "foo",
        true,
        "{}",
    );
    f(
        r#"
- action: drop_metrics
  regex:
  - foo
  - bar
"#,
        "foo",
        true,
        "{}",
    );
    f(
        r#"
- action: hashmod
  source_labels: [foo]
  target_label: aaa
  modulus: 123
"#,
        r#"{xxx="yyy"}"#,
        false,
        r#"{aaa="81",xxx="yyy"}"#,
    );
    f(
        r#"
- action: hashmod
  if: '{foo="bar"}'
  source_labels: [foo]
  target_label: aaa
  modulus: 123
"#,
        r#"{foo="yyy"}"#,
        true,
        r#"{foo="yyy"}"#,
    );
    f(
        r#"
- action: hashmod
  if: '{foo="yyy"}'
  source_labels: [foo]
  target_label: aaa
  modulus: 123
"#,
        r#"{foo="yyy"}"#,
        true,
        r#"{aaa="73",foo="yyy"}"#,
    );
    f(
        r#"
- action: hashmod
  source_labels: [foo]
  target_label: aaa
  modulus: 123
"#,
        r#"{foo="yyy"}"#,
        true,
        r#"{aaa="73",foo="yyy"}"#,
    );
    f(
        r#"
- action: labelmap
  if: '{foo="yyy",foobar="aab"}'
  regex: "foo"
  replacement: "bar"
"#,
        r#"{foo="yyy",foobar="aaa"}"#,
        true,
        r#"{foo="yyy",foobar="aaa"}"#,
    );
    f(
        r#"
- action: labelmap
  if: '{foo="yyy",foobar="aaa"}'
  regex: "foo"
  replacement: "bar"
"#,
        r#"{foo="yyy",foobar="aaa"}"#,
        true,
        r#"{bar="yyy",foo="yyy",foobar="aaa"}"#,
    );
    f(
        r#"
- action: labelmap
  regex: "foo"
  replacement: "bar"
"#,
        r#"{foo="yyy",foobar="aaa"}"#,
        true,
        r#"{bar="yyy",foo="yyy",foobar="aaa"}"#,
    );
    f(
        r#"
- action: labelmap
  regex: "foo(.*)"
"#,
        r#"{xoo="yyy",foobar="aaa"}"#,
        true,
        r#"{bar="aaa",foobar="aaa",xoo="yyy"}"#,
    );
    f(
        r#"
- action: labelmap
  regex: "foo(.+)"
"#,
        r#"{foo="yyy",foobar="aaa"}"#,
        true,
        r#"{bar="aaa",foo="yyy",foobar="aaa"}"#,
    );
    f(
        r#"
- action: labelmap
  regex: "foo(.+)"
  replacement: "$1-x"
"#,
        r#"{foo="yyy",foobar="aaa"}"#,
        true,
        r#"{bar-x="aaa",foo="yyy",foobar="aaa"}"#,
    );
    f(
        r#"
- action: labelmap_all
  if: foobar
  regex: "\\."
  replacement: "-"
"#,
        r#"{foo.bar.baz="yyy",foobar="aaa"}"#,
        true,
        r#"{foo.bar.baz="yyy",foobar="aaa"}"#,
    );
    f(
        r#"
- action: labelmap_all
  if: '{foo.bar.baz="yyy"}'
  regex: "\\."
  replacement: "-"
"#,
        r#"{foo.bar.baz="yyy",foobar="aaa"}"#,
        true,
        r#"{foo-bar-baz="yyy",foobar="aaa"}"#,
    );
    f(
        r#"
- action: labelmap_all
  regex: "\\."
  replacement: "-"
"#,
        r#"{foo.bar.baz="yyy",foobar="aaa"}"#,
        true,
        r#"{foo-bar-baz="yyy",foobar="aaa"}"#,
    );
    f(
        r#"
- action: labelmap_all
  regex: "ba(.)"
  replacement: "${1}ss"
"#,
        r#"{foo.bar.baz="yyy",foozar="aaa"}"#,
        true,
        r#"{foo.rss.zss="yyy",foozar="aaa"}"#,
    );
    f(
        r#"
- action: labeldrop
  regex: dropme
"#,
        r#"{aaa="bbb"}"#,
        true,
        r#"{aaa="bbb"}"#,
    );
    f(
        r#"
- action: labeldrop
  if: foo
  regex: dropme
"#,
        r#"{xxx="yyy",dropme="aaa",foo="bar"}"#,
        false,
        r#"{dropme="aaa",foo="bar",xxx="yyy"}"#,
    );
    f(
        r#"
- action: labeldrop
  if: '{xxx="yyy"}'
  regex: dropme
"#,
        r#"{xxx="yyy",dropme="aaa",foo="bar"}"#,
        false,
        r#"{foo="bar",xxx="yyy"}"#,
    );
    f(
        r#"
- action: labeldrop
  regex: dropme
"#,
        r#"{xxx="yyy",dropme="aaa",foo="bar"}"#,
        false,
        r#"{foo="bar",xxx="yyy"}"#,
    );
    f(
        r#"
- action: labeldrop
  regex: 'dropme'
"#,
        r#"{xxx="yyy",dropme="aaa"}"#,
        false,
        r#"{xxx="yyy"}"#,
    );
    f(
        r#"
- action: labeldrop
  regex: "dropme"
"#,
        r#"{xxx="yyy",dropme="aaa"}"#,
        false,
        r#"{xxx="yyy"}"#,
    );
    f(
        r#"
- action: labeldrop
  regex: "dropme.*"
"#,
        r#"{aaa="bbb"}"#,
        true,
        r#"{aaa="bbb"}"#,
    );
    f(
        r#"
- action: labeldrop
  regex: "dropme(.+)"
"#,
        r#"{xxx="yyy",dropme-please="aaa",foo="bar"}"#,
        false,
        r#"{foo="bar",xxx="yyy"}"#,
    );
    f(
        r#"
- action: labeldrop
  regex: ".*dropme.*"
"#,
        r#"{aaa="bbb"}"#,
        true,
        r#"{aaa="bbb"}"#,
    );
    f(
        r#"
- action: labeldrop
  regex: ".*dropme.*"
"#,
        r#"{xxx="yyy",dropme-please="aaa",foo="bar"}"#,
        false,
        r#"{foo="bar",xxx="yyy"}"#,
    );
    f(
        r#"
- action: labelkeep
  regex: "keepme"
"#,
        r#"{keepme="aaa"}"#,
        true,
        r#"{keepme="aaa"}"#,
    );
    f(
        r#"
- action: labelkeep
  if: '{aaaa="awefx"}'
  regex: keepme
"#,
        r#"{keepme="aaa",aaaa="awef",keepme-aaa="234"}"#,
        false,
        r#"{aaaa="awef",keepme="aaa",keepme-aaa="234"}"#,
    );
    f(
        r#"
- action: labelkeep
  if: '{aaaa="awef"}'
  regex: keepme
"#,
        r#"{keepme="aaa",aaaa="awef",keepme-aaa="234"}"#,
        false,
        r#"{keepme="aaa"}"#,
    );
    f(
        r#"
- action: labelkeep
  regex: keepme
"#,
        r#"{keepme="aaa",aaaa="awef",keepme-aaa="234"}"#,
        false,
        r#"{keepme="aaa"}"#,
    );
    f(
        r#"
- action: labelkeep
  regex: "keepme.*"
"#,
        r#"{keepme="aaa"}"#,
        true,
        r#"{keepme="aaa"}"#,
    );
    f(
        r#"
- action: labelkeep
  regex: "keepme.*"
"#,
        r#"{keepme="aaa",aaaa="awef",keepme-aaa="234"}"#,
        false,
        r#"{keepme="aaa",keepme-aaa="234"}"#,
    );
    f(
        r#"
- action: uppercase
  source_labels: ["foo"]
  target_label: foo
"#,
        r#"{foo="bar"}"#,
        true,
        r#"{foo="BAR"}"#,
    );
    f(
        r#"
- action: lowercase
  source_labels: ["foo", "bar"]
  target_label: baz
- action: labeldrop
  regex: foo|bar
"#,
        r#"{foo="BaR",bar="fOO"}"#,
        true,
        r#"{baz="bar;foo"}"#,
    );
    f(
        r#"
- action: lowercase
  source_labels: ["foo"]
  target_label: baz
- action: uppercase
  source_labels: ["bar"]
  target_label: baz
"#,
        r#"{qux="quux"}"#,
        true,
        r#"{qux="quux"}"#,
    );
    f(
        r#"
- action: graphite
  match: foo.*.baz
  labels:
    __name__: aaa
    job: ${1}-zz
"#,
        "foo.bar.baz",
        true,
        r#"aaa{job="bar-zz"}"#,
    );
    f(
        r#"
- action: graphite
  match: foo.*.baz
  labels:
    __name__: aaa
    job: ${1}-zz
"#,
        "foo.bar.bazz",
        true,
        "foo.bar.bazz",
    );
    f(
        r#"
- target_label: abc
  replacement: "{{__name__}}.{{foo}}"
"#,
        r#"qwe{foo="bar",baz="aaa"}"#,
        true,
        r#"qwe{abc="qwe.bar",baz="aaa",foo="bar"}"#,
    );
    f(
        r#"
- target_label: abc
  replacement: "{{__name__}}.{{foo}}.$1"
  source_labels: [baz]
  regex: "a(.+)"
"#,
        r#"qwe{foo="bar",baz="aaa"}"#,
        true,
        r#"qwe{abc="qwe.bar.aa",baz="aaa",foo="bar"}"#,
    );
    f(
        r#"
- target_label: xyz
  regex: "foo\\$$"
  replacement: bar
  source_labels: [xyz]
"#,
        r#"metric{xyz="foo$",a="b"}"#,
        true,
        r#"metric{a="b",xyz="bar"}"#,
    );
    f(
        r#"
- source_labels: [instance, container_label_com_docker_swarm_task_name]
  separator: ';'
  #  regex: '(.*?)\..*;(.*?)\..*'
  regex: '([^.]+).[^;]+;([^.]+).+'
  replacement: '$2:$1'
  target_label: container_label_com_docker_swarm_task_name
  action: replace
"#,
        r#"{instance="subdomain.domain.com",container_label_com_docker_swarm_task_name="myservice.h408nlaxmv8oqkn1pjjtd71to.nv987lz99rb27lkjjnfiay0g4"}"#,
        true,
        r#"{container_label_com_docker_swarm_task_name="myservice:subdomain",instance="subdomain.domain.com"}"#,
    );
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
