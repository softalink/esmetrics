// Generated from lib/protoparser/zabbixconnector/parser_test.go.
// The options change between cases, as the flags do in Go.
#![allow(clippy::field_reassign_with_default)]
use super::{Options, Rows, Tag};

/// A parsed row, copied out of [`Rows`].
#[derive(Clone, Debug, PartialEq)]
struct Row {
    tags: Vec<Tag<'static>>,
    value: f64,
    timestamp: i64,
}

/// Parses `s` twice into the same [`Rows`] and returns the rows of both passes, then checks that a reset empties them.
fn unmarshal_rows(s: &[u8], options: &Options) -> [Vec<Row>; 2] {
    let (mut scratch, mut scratch_again) = (Vec::new(), Vec::new());
    let mut rows = Rows::default();
    rows.unmarshal(s, &mut scratch, options);
    let first = copy_rows(&rows);
    // Try unmarshaling again
    rows.unmarshal(s, &mut scratch_again, options);
    let second = copy_rows(&rows);
    assert!(rows.recycle().is_empty(), "non-empty rows after reset");
    [first, second]
}

fn copy_rows(rows: &Rows) -> Vec<Row> {
    let own = |b: &[u8]| b.to_vec().into();
    rows.iter()
        .map(|r| {
            let tags = r.tags.iter().map(|t| Tag { key: own(&t.key), value: own(&t.value) }).collect();
            Row { tags, value: r.value, timestamp: r.timestamp }
        })
        .collect()
}

#[test]
fn rows_unmarshal_failure() {
    let f = |o: &Options, s: &str| {
        assert!(unmarshal_rows(s.as_bytes(), o).iter().all(Vec::is_empty), "{s:?}");
    };
    let mut o = Options::default();
    o.add_groups_value = "1".into();
    o.add_empty_tags_value = "1".into();
    o.add_duplicate_tags_separator = "".into();
    f(&o, "");
    f(
        &o, r#"
"#,
    );
    f(
        &o, r#"foo
"#,
    );
    f(&o, "123");
    f(&o, "[1,3]");
    f(&o, "{}");
    f(&o, "[]");
    f(&o, r#"{"foo":"bar"}"#);
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":1}"#,
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":1,"type":"0"}"#,
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":1,"type":[]}"#,
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":1,"type":2}"#,
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":1,"type":10}"#,
    );
    f(
        &o,
        r#"{"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":1,"type":0}"#,
    );
    f(
        &o,
        r#"{"host":{"name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":1,"type":0}"#,
    );
    f(
        &o,
        r#"{"host":{"host":"h1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":1,"type":0}"#,
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":1},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":1,"type":0}"#,
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":[]},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":1,"type":0}"#,
    );
    f(
        &o,
        r#"{"host":{"host":1,"name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":1,"type":0}"#,
    );
    f(
        &o,
        r#"{"host":{"host":{},"name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":1,"type":0}"#,
    );
    f(
        &o,
        r#"{"host":"1","groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":1,"type":0}"#,
    );
    f(
        &o,
        r#"{"host":[],"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":1,"type":0}"#,
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"clock":1712417868,"ns":425677241,"value":1,"type":0}"#,
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"name":"","clock":1712417868,"ns":425677241,"value":1,"type":0}"#,
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"name":1,"clock":1712417868,"ns":425677241,"value":1,"type":0}"#,
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"name":{},"clock":1712417868,"ns":425677241,"value":1,"type":0}"#,
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"type":0}"#,
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":"1","type":0}"#,
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":[],"type":0}"#,
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"name":"in1","ns":425677241,"value":1,"type":0}"#,
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"name":"in1","clock":"1712417868","ns":425677241,"value":1,"type":0}"#,
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"name":"in1","clock":[],"ns":425677241,"value":1,"type":0}"#,
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"name":"in1","clock":1.1,"ns":425677241,"value":1,"type":0}"#,
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"name":"in1","clock":1712417868,"value":1,"type":0}"#,
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"name":"in1","clock":1712417868,"ns":"425677241","value":1,"type":0}"#,
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"name":"in1","clock":1712417868,"ns":{},"value":1,"type":0}"#,
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"name":"in1","clock":1712417868,"ns":1.2,"value":1,"type":0}"#,
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":1,"type":0}"#,
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":1,"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":1,"type":0}"#,
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":{},"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":1,"type":0}"#,
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":1,"type":0}"#,
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":1,"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":1,"type":0}"#,
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":{},"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":1,"type":0}"#,
    );
}

#[test]
fn rows_unmarshal_success() {
    let f = |o: &Options, s: &str, want: &[Row]| {
        for got in unmarshal_rows(s.as_bytes(), o) {
            assert_eq!(sorted(got), sorted(want.to_vec()), "{s}");
        }
    };
    let mut o = Options::default();
    o.add_groups_value = "1".into();
    o.add_empty_tags_value = "1".into();
    o.add_duplicate_tags_separator = "".into();
    f(&o, "", &[]);
    f(
        &o,
        r#"

"#,
        &[],
    );
    f(&o, "\n\r\n", &[]);
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"},{"tag":"tn2","value":""}],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":1,"type":0}"#,
        &[row(
            &[
                ("host", "h1"),
                ("hostname", "n1"),
                ("__name__", "in1"),
                ("group_g1", "1"),
                ("tag_tn1", "tv1"),
                ("tag_tn2", "1"),
            ],
            1.0,
            1712417868425,
        )],
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":{}},{"tag":"tn2","value":""}],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":1,"type":0}"#,
        &[row(
            &[
                ("host", "h1"),
                ("hostname", "n1"),
                ("__name__", "in1"),
                ("group_g1", "1"),
                ("tag_tn1", "1"),
                ("tag_tn2", "1"),
            ],
            1.0,
            1712417868425,
        )],
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":[],"item_tags":[],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":1,"type":0}"#,
        &[row(&[("host", "h1"), ("hostname", "n1"), ("__name__", "in1")], 1.0, 1712417868425)],
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"},{"tag":"tn2","value":""}],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":1,"type":0}
	{"host":{"host":"h2","name":"n2"},"groups":["g2"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":2,"name":"in2","clock":1712417868,"ns":425677241,"value":1.5,"type":3}
	"#,
        &[
            row(
                &[
                    ("host", "h1"),
                    ("hostname", "n1"),
                    ("__name__", "in1"),
                    ("group_g1", "1"),
                    ("tag_tn1", "tv1"),
                    ("tag_tn2", "1"),
                ],
                1.0,
                1712417868425,
            ),
            row(
                &[("host", "h2"), ("hostname", "n2"), ("__name__", "in2"), ("group_g2", "1"), ("tag_tn1", "tv1")],
                1.5,
                1712417868425,
            ),
        ],
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"},{"tag":"tn2","value":""}],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":1,"type":0}
	failed line

	{"host":{"host":"h2","name":"n2"},"groups":["g2"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":2,"name":"in2","clock":1712417868,"ns":425677241,"value":1.5,"type":3}"#,
        &[
            row(
                &[
                    ("host", "h1"),
                    ("hostname", "n1"),
                    ("__name__", "in1"),
                    ("group_g1", "1"),
                    ("tag_tn1", "tv1"),
                    ("tag_tn2", "1"),
                ],
                1.0,
                1712417868425,
            ),
            row(
                &[("host", "h2"), ("hostname", "n2"), ("__name__", "in2"), ("group_g2", "1"), ("tag_tn1", "tv1")],
                1.5,
                1712417868425,
            ),
        ],
    );
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"},{"tag":"tn2","value":""}],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":1,"type":0}
	{"host":{"host":"h2","name":"n2"},"groups":["g2"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":2,"name":"in2","clock":1712417868,"ns":425677241,"value":1.5,"type":3}"#,
        &[
            row(
                &[
                    ("host", "h1"),
                    ("hostname", "n1"),
                    ("__name__", "in1"),
                    ("group_g1", "1"),
                    ("tag_tn1", "tv1"),
                    ("tag_tn2", "1"),
                ],
                1.0,
                1712417868425,
            ),
            row(
                &[("host", "h2"), ("hostname", "n2"), ("__name__", "in2"), ("group_g2", "1"), ("tag_tn1", "tv1")],
                1.5,
                1712417868425,
            ),
        ],
    );
    o.add_groups_value = "".into();
    o.add_empty_tags_value = "1".into();
    o.add_duplicate_tags_separator = "".into();
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"},{"tag":"tn2","value":""}],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":1,"type":0}
	failed line

	{"host":{"host":"h2","name":"n2"},"groups":["g2"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":2,"name":"in2","clock":1712417868,"ns":425677241,"value":1.5,"type":3}"#,
        &[
            row(
                &[("host", "h1"), ("hostname", "n1"), ("__name__", "in1"), ("tag_tn1", "tv1"), ("tag_tn2", "1")],
                1.0,
                1712417868425,
            ),
            row(&[("host", "h2"), ("hostname", "n2"), ("__name__", "in2"), ("tag_tn1", "tv1")], 1.5, 1712417868425),
        ],
    );
    o.add_groups_value = "1".into();
    o.add_empty_tags_value = "".into();
    o.add_duplicate_tags_separator = "".into();
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"},{"tag":"tn2","value":""}],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":1,"type":0}
	failed line

	{"host":{"host":"h2","name":"n2"},"groups":["g2"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":2,"name":"in2","clock":1712417868,"ns":425677241,"value":1.5,"type":3}"#,
        &[
            row(
                &[("host", "h1"), ("hostname", "n1"), ("__name__", "in1"), ("group_g1", "1"), ("tag_tn1", "tv1")],
                1.0,
                1712417868425,
            ),
            row(
                &[("host", "h2"), ("hostname", "n2"), ("__name__", "in2"), ("group_g2", "1"), ("tag_tn1", "tv1")],
                1.5,
                1712417868425,
            ),
        ],
    );
    o.add_groups_value = "".into();
    o.add_empty_tags_value = "".into();
    o.add_duplicate_tags_separator = "".into();
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"},{"tag":"tn2","value":""}],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":1,"type":0}
failed line

{"host":{"host":"h2","name":"n2"},"groups":["g2"],"item_tags":[{"tag":"tn1","value":"tv1"}],"itemid":2,"name":"in2","clock":1712417868,"ns":425677241,"value":1.5,"type":3}"#,
        &[
            row(&[("host", "h1"), ("hostname", "n1"), ("__name__", "in1"), ("tag_tn1", "tv1")], 1.0, 1712417868425),
            row(&[("host", "h2"), ("hostname", "n2"), ("__name__", "in2"), ("tag_tn1", "tv1")], 1.5, 1712417868425),
        ],
    );
    o.add_groups_value = "1".into();
    o.add_empty_tags_value = "1".into();
    o.add_duplicate_tags_separator = "__".into();
    f(
        &o,
        r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":[{"tag":"tn1","value":"tv1"},{"tag":"tn2","value":""},{"tag":"tn2","value":"tv2"}],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":1,"type":0}"#,
        &[row(
            &[
                ("host", "h1"),
                ("hostname", "n1"),
                ("__name__", "in1"),
                ("group_g1", "1"),
                ("tag_tn1", "tv1"),
                ("tag_tn2", "1__tv2"),
            ],
            1.0,
            1712417868425,
        )],
    );
}

/// Go compares the tags of a row as a set.
fn sorted(mut rows: Vec<Row>) -> Vec<Row> {
    for r in &mut rows {
        r.tags.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    }
    rows
}

fn row(tags: &[(&str, &str)], value: f64, timestamp: i64) -> Row {
    let tags = tags
        .iter()
        .map(|&(k, v)| Tag { key: k.as_bytes().to_vec().into(), value: v.as_bytes().to_vec().into() })
        .collect();
    Row { tags, value, timestamp }
}

#[test]
fn rows_unmarshal_merge_duplicate_tags() {
    let options = Options { add_duplicate_tags_separator: "__".into(), ..Default::default() };
    let f = |item_tags: &str, tag_key: &str, want: &str| {
        let s = format!(
            r#"{{"host":{{"host":"h1","name":"n1"}},"item_tags":[{item_tags}],"itemid":1,"name":"in1","clock":1712417868,"ns":425677241,"value":1,"type":0}}"#
        );
        for rows in unmarshal_rows(s.as_bytes(), &options) {
            assert_eq!(rows.len(), 1);
            let tag = rows[0].tags.iter().find(|t| *t.key == *tag_key.as_bytes()).expect("missing tag");
            assert_eq!(*tag.value, *want.as_bytes(), "{tag_key}");
        }
    };
    // The repeated tag name immediately follows its first occurrence.
    f(r#"{"tag":"tn1","value":"tv1"},{"tag":"tn1","value":"tv2"}"#, "tag_tn1", "tv1__tv2");
    // Other tag names are registered between the first and the repeated occurrence of tn1.
    let filler: String = (0..32).map(|i| format!(r#",{{"tag":"filler{i}","value":"fv"}}"#)).collect();
    let s = format!(r#"{{"tag":"tn1","value":"tv1"}}{filler},{{"tag":"tn1","value":"tv2"}}"#);
    f(&s, "tag_tn1", "tv1__tv2");
}
