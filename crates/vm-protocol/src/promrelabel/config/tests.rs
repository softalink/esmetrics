// Generated from lib/promrelabel/config_test.go.
use super::*;

fn testdata(path: &str) -> String {
    format!("{}/{path}", env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn multi_line_regex_unmarshal_marshal() {
    let f = |data: &str, want: &str| {
        let mlr = MultiLineRegex::from_yaml(data.as_bytes()).unwrap();
        assert_eq!(mlr.to_yaml(), want, "{data:?}");
    };
    f(
        "", r#"""
"#,
    );
    f(
        "foo", r#"foo
"#,
    );
    f(
        "a|b||c",
        r#"- a
- b
- ""
- c
"#,
    );
    f(
        "(a|b)",
        r#"(a|b)
"#,
    );
    f(
        "a|b[c|d]",
        r#"a|b[c|d]
"#,
    );
    f(
        r#"- a
- b"#,
        r#"- a
- b
"#,
    );
    f(
        r#"- a
- (b)"#,
        r#"a|(b)
"#,
    );
}

#[test]
fn relabel_config_marshal_unmarshal() {
    let f = |data: &str, want: &str| {
        let rcs = relabel_configs_from_yaml(data.as_bytes()).unwrap();
        assert_eq!(relabel_configs_to_yaml(&rcs), want, "{data:?}");
    };
    f(
        "", r#"[]
"#,
    );
    f(
        r#"
- action: keep
  regex: foobar
  "#,
        r#"- action: keep
  regex: foobar
"#,
    );
    f(
        r#"
- regex:
  - 'fo.+'
  - '.*ba[r-z]a'
"#,
        r#"- regex: fo.+|.*ba[r-z]a
"#,
    );
    f(
        "- regex: foo|bar",
        r#"- regex:
  - foo
  - bar
"#,
    );
    f(
        "- regex: True",
        r#"- regex: "true"
"#,
    );
    f(
        "- regex: true",
        r#"- regex: "true"
"#,
    );
    f(
        "- regex: 123",
        r#"- regex: "123"
"#,
    );
    f(
        "- regex: 1.23",
        r#"- regex: "1.23"
"#,
    );
    f(
        "- regex: [null]",
        r#"- regex: "null"
"#,
    );
    f(
        r#"
- regex:
  - -1.23
  - False
  - null
  - nan
"#,
        r#"- regex:
  - "-1.23"
  - "false"
  - "null"
  - nan
"#,
    );
    f(
        r#"
- action: graphite
  match: 'foo.*.*.aaa'
  labels:
    instance: '$1-abc'
    job: '${2}'
"#,
        r#"- action: graphite
  match: foo.*.*.aaa
  labels:
    instance: $1-abc
    job: ${2}
"#,
    );
}

#[test]
fn load_relabel_configs_success() {
    let (pcs, _) = load_relabel_configs(&testdata("testdata/relabel_configs_valid.yml")).unwrap();
    assert_eq!(pcs.len(), 18);
}

#[test]
fn load_relabel_configs_failure() {
    let f = |path: &str| assert!(load_relabel_configs(&testdata(path)).is_err(), "{path}");
    // non-existing-file
    f("testdata/non-exsiting-file");
    // invalid-file
    f("testdata/invalid_config.yml");
}

#[test]
fn parsed_configs_string() {
    let f = |rcs: &[RelabelConfig], want: &str| {
        assert_eq!(parse_relabel_configs(rcs).unwrap().to_string(), want);
    };
    let ie = IfExpression::parse("{foo=~'bar'}").unwrap();
    f(
        &[RelabelConfig { target_label: "foo".into(), source_labels: vec!["aaa".into()], ..Default::default() }],
        r#"- source_labels: [aaa]
  target_label: foo
"#,
    );
    f(
        &[RelabelConfig {
            action: "graphite".into(),
            match_: "foo.*.bar".into(),
            labels: [("job".into(), "$1-zz".into())].into(),
            if_expr: Some(ie.clone()),
            ..Default::default()
        }],
        r#"- if: '{foo=~''bar''}'
  action: graphite
  match: foo.*.bar
  labels:
    job: $1-zz
"#,
    );
    f(
        &[
            RelabelConfig {
                action: "replace".into(),
                source_labels: vec!["foo".into(), "bar".into()],
                target_label: "x".into(),
                if_expr: Some(ie.clone()),
                ..Default::default()
            },
            RelabelConfig { target_label: "x".into(), replacement: Some("foo".into()), ..Default::default() },
        ],
        r#"- if: '{foo=~''bar''}'
  action: replace
  source_labels: [foo, bar]
  target_label: x
- target_label: x
  replacement: foo
"#,
    );
}

#[test]
fn parse_relabel_configs_success() {
    assert!(parse_relabel_configs(&[]).unwrap().is_empty());
    let rc = RelabelConfig {
        source_labels: vec!["foo".into(), "bar".into()],
        target_label: "xxx".into(),
        ..Default::default()
    };
    let pcs = parse_relabel_configs(&[rc]).unwrap();
    let [rule] = pcs.rules.as_slice() else { panic!("unexpected number of rules") };
    assert_eq!(rule.source_labels, ["foo", "bar"]);
    assert_eq!(rule.separator, ";");
    assert_eq!(rule.target_label, "xxx");
    assert!(rule.custom.is_none(), "expecting the default regex");
    assert_eq!((rule.modulus, rule.replacement.as_str(), rule.action), (0, "$1", Action::Replace));
    assert!(rule.if_expr.is_none() && rule.graphite_match.is_none() && rule.graphite_rules.is_empty());
    assert!(!rule.has_capture_group_in_target_label && !rule.has_label_reference_in_replacement);
    assert!(rule.has_capture_group_in_replacement);
}

#[test]
fn parse_relabel_configs_failure() {
    let f = |rcs: &[RelabelConfig]| assert!(parse_relabel_configs(rcs).is_err(), "{rcs:?}");
    f(&[RelabelConfig {
        source_labels: vec!["aaa".into()],
        target_label: "xxx".into(),
        regex: Some(MultiLineRegex::new("foo[bar")),
        ..Default::default()
    }]);
    f(&[RelabelConfig { action: "replace".into(), source_labels: vec!["foo".into()], ..Default::default() }]);
    f(&[RelabelConfig { action: "replace_all".into(), target_label: "xxx".into(), ..Default::default() }]);
    f(&[RelabelConfig { action: "replace_all".into(), source_labels: vec!["foo".into()], ..Default::default() }]);
    f(&[RelabelConfig { action: "keep".into(), ..Default::default() }]);
    f(&[RelabelConfig { action: "keep_if_contains".into(), source_labels: vec!["foo".into()], ..Default::default() }]);
    f(&[RelabelConfig { action: "keep_if_contains".into(), target_label: "foo".into(), ..Default::default() }]);
    f(&[RelabelConfig {
        action: "keep_if_contains".into(),
        target_label: "foo".into(),
        source_labels: vec!["bar".into()],
        regex: Some(MultiLineRegex::new("bar")),
        ..Default::default()
    }]);
    f(&[RelabelConfig { action: "drop_if_contains".into(), source_labels: vec!["foo".into()], ..Default::default() }]);
    f(&[RelabelConfig { action: "drop_if_contains".into(), target_label: "foo".into(), ..Default::default() }]);
    f(&[RelabelConfig {
        action: "drop_if_contains".into(),
        target_label: "foo".into(),
        source_labels: vec!["bar".into()],
        regex: Some(MultiLineRegex::new("bar")),
        ..Default::default()
    }]);
    f(&[RelabelConfig { action: "keep_if_equal".into(), ..Default::default() }]);
    f(&[RelabelConfig { action: "keep_if_equal".into(), source_labels: vec!["foo".into()], ..Default::default() }]);
    f(&[RelabelConfig {
        action: "keep_if_equal".into(),
        source_labels: vec!["foo".into(), "bar".into()],
        target_label: "foo".into(),
        ..Default::default()
    }]);
    f(&[RelabelConfig {
        action: "keep_if_equal".into(),
        source_labels: vec!["foo".into(), "bar".into()],
        regex: Some(MultiLineRegex::new("bar")),
        ..Default::default()
    }]);
    f(&[RelabelConfig { action: "drop_if_equal".into(), ..Default::default() }]);
    f(&[RelabelConfig { action: "drop_if_equal".into(), source_labels: vec!["foo".into()], ..Default::default() }]);
    f(&[RelabelConfig {
        action: "drop_if_equal".into(),
        source_labels: vec!["foo".into(), "bar".into()],
        target_label: "foo".into(),
        ..Default::default()
    }]);
    f(&[RelabelConfig {
        action: "drop_if_equal".into(),
        source_labels: vec!["foo".into(), "bar".into()],
        regex: Some(MultiLineRegex::new("bar")),
        ..Default::default()
    }]);
    f(&[RelabelConfig { action: "keepequal".into(), ..Default::default() }]);
    f(&[RelabelConfig { action: "keepequal".into(), source_labels: vec!["foo".into()], ..Default::default() }]);
    f(&[RelabelConfig {
        action: "keepequal".into(),
        source_labels: vec!["foo".into()],
        target_label: "foo".into(),
        regex: Some(MultiLineRegex::new("bar")),
        ..Default::default()
    }]);
    f(&[RelabelConfig { action: "dropequal".into(), ..Default::default() }]);
    f(&[RelabelConfig { action: "dropequal".into(), source_labels: vec!["foo".into()], ..Default::default() }]);
    f(&[RelabelConfig {
        action: "dropequal".into(),
        source_labels: vec!["foo".into()],
        target_label: "foo".into(),
        regex: Some(MultiLineRegex::new("bar")),
        ..Default::default()
    }]);
    f(&[RelabelConfig { action: "drop".into(), ..Default::default() }]);
    f(&[RelabelConfig { action: "hashmod".into(), target_label: "aaa".into(), modulus: 123, ..Default::default() }]);
    f(&[RelabelConfig {
        action: "hashmod".into(),
        source_labels: vec!["aaa".into()],
        modulus: 123,
        ..Default::default()
    }]);
    f(&[RelabelConfig {
        action: "hashmod".into(),
        source_labels: vec!["aaa".into()],
        target_label: "xxx".into(),
        ..Default::default()
    }]);
    f(&[RelabelConfig { action: "invalid-action".into(), ..Default::default() }]);
    f(&[RelabelConfig { action: "drop_metrics".into(), ..Default::default() }]);
    f(&[RelabelConfig {
        action: "drop_metrics".into(),
        source_labels: vec!["foo".into()],
        regex: Some(MultiLineRegex::new("bar")),
        ..Default::default()
    }]);
    f(&[RelabelConfig { action: "keep_metrics".into(), ..Default::default() }]);
    f(&[RelabelConfig {
        action: "keep_metrics".into(),
        source_labels: vec!["foo".into()],
        regex: Some(MultiLineRegex::new("bar")),
        ..Default::default()
    }]);
    f(&[RelabelConfig { action: "uppercase".into(), target_label: "foobar".into(), ..Default::default() }]);
    f(&[RelabelConfig { action: "lowercase".into(), source_labels: vec!["foobar".into()], ..Default::default() }]);
    f(&[RelabelConfig {
        action: "graphite".into(),
        labels: [("foo".into(), "bar".into())].into(),
        ..Default::default()
    }]);
    f(&[RelabelConfig { action: "graphite".into(), match_: "foo.*.bar".into(), ..Default::default() }]);
    f(&[RelabelConfig {
        action: "graphite".into(),
        match_: "foo.*.bar".into(),
        labels: [("foo".into(), "bar".into())].into(),
        source_labels: vec!["foo".into()],
        ..Default::default()
    }]);
    f(&[RelabelConfig {
        action: "graphite".into(),
        match_: "foo.*.bar".into(),
        labels: [("foo".into(), "bar".into())].into(),
        target_label: "foo".into(),
        ..Default::default()
    }]);
    f(&[RelabelConfig {
        action: "graphite".into(),
        match_: "foo.*.bar".into(),
        labels: [("foo".into(), "bar".into())].into(),
        replacement: Some("foo".into()),
        ..Default::default()
    }]);
    f(&[RelabelConfig {
        action: "graphite".into(),
        match_: "foo.*.bar".into(),
        labels: [("foo".into(), "bar".into())].into(),
        regex: Some(MultiLineRegex::new("")),
        ..Default::default()
    }]);
    f(&[RelabelConfig {
        action: "uppercase".into(),
        source_labels: vec!["foo".into()],
        target_label: "foo".into(),
        match_: "aaa".into(),
        ..Default::default()
    }]);
    f(&[RelabelConfig {
        action: "uppercase".into(),
        source_labels: vec!["foo".into()],
        target_label: "foo".into(),
        labels: [("foo".into(), "Bar".into())].into(),
        ..Default::default()
    }]);
}

#[test]
fn is_default_regex() {
    let f = |s: &str, want: bool| {
        assert_eq!(super::is_default_regex(s), want, "{s:?}");
    };
    f("", false);
    f("foo", false);
    f(".+", false);
    f("a.*", false);
    f(".*", true);
    f("(.*)", true);
    f("^.*$", true);
    f("(?:.*)", true);
}
