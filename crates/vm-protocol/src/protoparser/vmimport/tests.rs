// Generated from lib/protoparser/vmimport/parser_test.go.
use super::{Rows, Tag};

/// A parsed row, copied out of [`Rows`].
struct Row {
    tags: Vec<Tag<'static>>,
    values: Vec<f64>,
    timestamps: Vec<i64>,
}

/// Parses `s` twice into the same [`Rows`] and returns the rows of both passes, then checks that a reset empties them.
fn unmarshal_rows(s: &[u8]) -> [Vec<Row>; 2] {
    let mut rows = Rows::default();
    rows.unmarshal(s);
    let first = copy_rows(&rows);
    // Try unmarshaling again
    rows.unmarshal(s);
    let second = copy_rows(&rows);
    assert!(rows.recycle().is_empty(), "non-empty rows after reset");
    [first, second]
}

fn copy_rows(rows: &Rows) -> Vec<Row> {
    let own = |b: &[u8]| b.to_vec().into();
    rows.iter()
        .map(|r| Row {
            tags: r.tags.iter().map(|t| Tag { key: own(&t.key), value: own(&t.value) }).collect(),
            values: r.values.to_vec(),
            timestamps: r.timestamps.to_vec(),
        })
        .collect()
}

#[test]
fn rows_unmarshal_failure() {
    let f = |s: &str| {
        assert!(unmarshal_rows(s.as_bytes()).iter().all(Vec::is_empty), "{s:?}");
    };
    f("");
    f(r#"
"#);
    f(r#"foo
"#);
    f("123");
    f("[1,3]");
    f("{}");
    f("[]");
    f(r#"{"foo":"bar"}"#);
    f(r#"{"metric":123,"values":[1,2],"timestamps":[3,4]}"#);
    f(r#"{"metric":[123],"values":[1,2],"timestamps":[3,4]}"#);
    f(r#"{"metric":[],"values":[1,2],"timestamps":[3,4]}"#);
    f(r#"{"metric":{},"values":[1,2],"timestamps":[3,4]}"#);
    f(r#"{"metric":null,"values":[1,2],"timestamps":[3,4]}"#);
    f(r#"{"values":[1,2],"timestamps":[3,4]}"#);
    f(r#"{"metric":{"foo":"bar"},"values":1,"timestamps":[3,4]}"#);
    f(r#"{"metric":{"foo":"bar"},"values":{"x":1},"timestamps":[3,4]}"#);
    f(r#"{"metric":{"foo":"bar"},"values":{"x":1},"timestamps":[3,4]}"#);
    f(r#"{"metric":{"foo":"bar"},"values":null,"timestamps":[3,4]}"#);
    f(r#"{"metric":{"foo":"bar"},"timestamps":[3,4]}"#);
    f(r#"{"metric":{"foo":"bar"},"values":["foo"],"timestamps":[3]}"#);
    f(r#"{"metric":{"foo":"bar"},"values":null,"timestamps":[3,4]}"#);
    f(r#"{"metric":{"foo":"bar"},"values":"null","timestamps":[3,4]}"#);
    f(r#"{"metric":{"foo":"bar"},"values":"NaN","timestamps":[3,4]}"#);
    f(r#"{"metric":{"foo":"bar"},"values":[["NaN"]],"timestamps":[3,4]}"#);
    f(r#"{"metric":{"foo":"bar"},"values":[1,2],"timestamps":3}"#);
    f(r#"{"metric":{"foo":"bar"},"values":[1,2],"timestamps":false}"#);
    f(r#"{"metric":{"foo":"bar"},"values":[1,2],"timestamps":{}}"#);
    f(r#"{"metric":{"foo":"bar"},"values":[1,2]}"#);
    f(r#"{"metric":{"foo":"bar"},"values":[1,2],"timestamps":[1,"foo"]}"#);
    f(r#"{"metric":{"foo":"bar"},"values":[],"timestamps":[]}"#);
    f(r#"{"metric":{"foo":"bar"},"values":[],"timestamps":[1]}"#);
    f(r#"{"metric":{"foo":"bar"},"values":[2],"timestamps":[]}"#);
    f(r#"{"metric":{"foo":"bar"},"values":[2],"timestamps":[3,4]}"#);
    f(r#"{"metric":{"foo":"bar"},"values":[2,3],"timestamps":[4]}"#);
    f(r#"{"metric":{"foo":"bar"},"values":[2],"timestamps":[4]}{}"#);
}

#[test]
fn rows_unmarshal_success() {
    let f = |s: &str, want: &[OwnedRow]| {
        for got in unmarshal_rows(s.as_bytes()) {
            assert_eq!(owned(&got), want, "{s:?}");
        }
    };
    f("", &[]);
    f(
        r#"

"#,
        &[],
    );
    f("\n\r\n", &[]);
    f(r#"{"metric":{"foo":"bar"},"values":[1.23],"timestamps":[456]}"#, &[row(&[("foo", "bar")], &[1.23], &[456])]);
    f(
        r#"{"metric":{"foo":"bar"},"values":[Inf, -Inf, "Infinity", "-Infinity", NaN, "NaN", null, "null", 1.2],"timestamps":[456, 789, 123, 0, 1, 42, 2, 3, 7]}"#,
        &[row(
            &[("foo", "bar")],
            &[
                f64::INFINITY,
                -f64::INFINITY,
                f64::INFINITY,
                -f64::INFINITY,
                f64::NAN,
                f64::NAN,
                f64::NAN,
                f64::NAN,
                1.2,
            ],
            &[456, 789, 123, 0, 1, 42, 2, 3, 7],
        )],
    );
    f(
        r#"{"metric":{"foo":"bar","baz":"xx"},"values":[1.23, -3.21],"timestamps" : [456,789]}"#,
        &[row(&[("foo", "bar"), ("baz", "xx")], &[1.23, -3.21], &[456, 789])],
    );
    f(
        r#"{"metric":{"__name__":"foo","":"bar","baz":"xx"},"values":[1.23],"timestamps":[456]}"#,
        &[row(&[("__name__", "foo"), ("baz", "xx")], &[1.23], &[456])],
    );
    f(
        r#"{"metric":{"foo":"bar","baz":"xx"},"values":[1.23, -3.21],"timestamps" : [456,789]}
{"metric":{"__name__":"xx"},"values":[34],"timestamps" : [11]}
"#,
        &[
            row(&[("foo", "bar"), ("baz", "xx")], &[1.23, -3.21], &[456, 789]),
            row(&[("__name__", "xx")], &[34.0], &[11]),
        ],
    );
    f(
        r#"{"metric":{"xfoo":"bar","baz":"xx"},"values":[1.232, -3.21],"timestamps" : [456,7890]}
garbage here
{"metric":{"__name__":"xxy"},"values":[34],"timestamps" : [111]}"#,
        &[
            row(&[("xfoo", "bar"), ("baz", "xx")], &[1.232, -3.21], &[456, 7890]),
            row(&[("__name__", "xxy")], &[34.0], &[111]),
        ],
    );
    f(
        r#"{"metric":{"foo":"bar","baz":"xx"},"values":[1.23, -3.21],"timestamps" : [456,789]}
{"metric":{"__name__":"xx"},"values":[34],"timestamps" : [11]}"#,
        &[
            row(&[("foo", "bar"), ("baz", "xx")], &[1.23, -3.21], &[456, 789]),
            row(&[("__name__", "xx")], &[34.0], &[11]),
        ],
    );
}

/// Tags, values with all NaNs made equal, and timestamps.
type OwnedRow = (Vec<(String, String)>, Vec<String>, Vec<i64>);

fn row(tags: &[(&str, &str)], values: &[f64], timestamps: &[i64]) -> OwnedRow {
    let tags = tags.iter().map(|&(k, v)| (k.into(), v.into())).collect();
    (tags, values.iter().map(f64::to_string).collect(), timestamps.to_vec())
}

fn owned(rows: &[Row]) -> Vec<OwnedRow> {
    let s = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    rows.iter()
        .map(|r| {
            let tags = r.tags.iter().map(|t| (s(&t.key), s(&t.value))).collect();
            (tags, r.values.iter().map(f64::to_string).collect(), r.timestamps.clone())
        })
        .collect()
}
