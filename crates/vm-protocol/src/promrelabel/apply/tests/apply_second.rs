// The second half of the table of `TestParsedRelabelConfigsApply`, in `lib/promrelabel/relabel_test.go`.
pub(super) fn rows(f: fn(&str, &str, bool, &str)) {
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
