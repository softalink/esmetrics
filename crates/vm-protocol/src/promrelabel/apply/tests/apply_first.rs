// The first half of the table of `TestParsedRelabelConfigsApply`, in `lib/promrelabel/relabel_test.go`.
pub(super) fn rows(f: fn(&str, &str, bool, &str)) {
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
}
