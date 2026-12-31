// Generated from lib/protoparser/opentsdbhttp/parser_test.go.
use super::*;
use crate::protoparser::rows::{OwnedRow, owned_row, owned_rows};

#[test]
fn rows_unmarshal_failure() {
    let f = |s: &str| {
        // A JSON parser error is expected for some inputs.
        let Ok(v) = Value::parse(s.as_bytes()) else { return };
        let mut rows = Rows::default();
        rows.unmarshal_opentsdbhttp(&v);
        assert!(rows.is_empty(), "unexpected rows for {s:?}");
        // Try again
        rows.unmarshal_opentsdbhttp(&v);
        assert!(rows.is_empty(), "unexpected rows for {s:?}");
    };
    f("{g");
    f("1");
    f(r#""foo""#);
    f("[1,2]");
    f("null");
    f("{}");
    f(r#"{"metric": "aaa"}"#);
    f(r#"{"metric": "aaa", "timestamp": 1122}"#);
    f(r#"{"metric": "aaa", "timestamp": "tststs"}"#);
    f(r#"{"timestamp": 1122, "value": 33}"#);
    f(r#"{"value": 33}"#);
    f(r#"{"value": 33, "tags": {"fooo":"bar"}}"#);
    f(r#"{"metric": "aaa", "timestamp": 1122, "value": "0.0.0"}"#);
    f(r#"{"metric": "", "timestamp": 1122, "value": 0.45, "tags": {"foo": "bar"}}"#);
    f(r#"{"metric": ["aaa"], "timestamp": 1122, "value": 0.45, "tags": {"foo": "bar"}}"#);
    f(r#"{"metric": {"aaa":1}, "timestamp": 1122, "value": 0.45, "tags": {"foo": "bar"}}"#);
    f(r#"{"metric": 1, "timestamp": 1122, "value": 0.45, "tags": {"foo": "bar"}}"#);
    f(r#"{"metric": "aaa", "timestamp": "foobar", "value": 0.45, "tags": {"foo": "bar"}}"#);
    f(r#"{"metric": "aaa", "timestamp": [1,2], "value": 0.45, "tags": {"foo": "bar"}}"#);
    f(r#"{"metric": "aaa", "timestamp": {"a":1}, "value": 0.45, "tags": {"foo": "bar"}}"#);
    f(r#"{"metric": "aaa", "timestamp": 1122, "value": [0,1], "tags": {"foo":"bar"}}"#);
    f(r#"{"metric": "aaa", "timestamp": 1122, "value": {"a":1}, "tags": {"foo":"bar"}}"#);
    f(r#"{"metric": "aaa", "timestamp": 1122, "value": "foobar", "tags": {"foo":"bar"}}"#);
    f(r#"{"metric": "aaa", "timestamp": 1122, "value": 0.45, "tags": 1}"#);
    f(r#"{"metric": "aaa", "timestamp": 1122, "value": 0.45, "tags": [1,2]}"#);
    f(r#"{"metric": "aaa", "timestamp": 1122, "value": 0.45, "tags": "foo"}"#);
    f(r#"{"metric": "aaa", "timestamp": 1122, "value": 0.45, "tags": {"foo": ["bar"]}}"#);
    f(r#"{"metric": "aaa", "timestamp": 1122, "value": 0.45, "tags": {"foo": {"bar":"baz"}}}"#);
    f(r#"{"metric": "aaa", "timestamp": 1122, "value": 0.45, "tags": {"foo": 1}}"#);
    f(
        r#"[{"metric": "aaa", "timestamp": 1122, "value": "trt", "tags":{"foo":"bar"}}, {"metric": "aaa", "timestamp": [1122], "value": 111}]"#,
    );
}

#[test]
fn rows_unmarshal_success() {
    let f = |s: &str, want: &[OwnedRow]| {
        let v = Value::parse(s.as_bytes()).unwrap();
        let mut rows = Rows::default();
        rows.unmarshal_opentsdbhttp(&v);
        assert_eq!(owned_rows(&rows), want, "{s:?}");
        rows.unmarshal_opentsdbhttp(&v);
        assert_eq!(owned_rows(&rows), want, "{s:?}");
        rows.clear();
        assert!(rows.is_empty(), "non-empty rows after reset");
    };
    f(
        r#"{"metric": "foobar", "timestamp": 789, "value": -123.456, "tags": {"a":"b"}}"#,
        &[owned_row("foobar", &[("a", "b")], -123.456, 789)],
    );
    f(
        r#"{"metric": "foobar", "timestamp": "1789", "value": -123.456, "tags": {"a":"b"}}"#,
        &[owned_row("foobar", &[("a", "b")], -123.456, 1789)],
    );
    f(
        r#"{"metric": "foobar", "timestamp": 17.89, "value": -123.456, "tags": {"a":"b"}}"#,
        &[owned_row("foobar", &[("a", "b")], -123.456, 17)],
    );
    f(
        r#"{"metric": "foobar", "timestamp": 789, "value": -123.456, "tags": {}}"#,
        &[owned_row("foobar", &[], -123.456, 789)],
    );
    f(r#"{"metric": "foobar", "timestamp": 789, "value": -123.456}"#, &[owned_row("foobar", &[], -123.456, 789)]);
    f(
        r#"{"metric": "foobar", "timestamp": 123, "value": -123.456, "tags": {"a":"", "b":"c", "": "d"}}"#,
        &[owned_row("foobar", &[("b", "c")], -123.456, 123)],
    );
    f(
        r#"{"metric": "foobar", "timestamp": 789, "value": "-12.456", "tags": {"a":"b"}}"#,
        &[owned_row("foobar", &[("a", "b")], -12.456, 789)],
    );
    f(
        r#"{"metric": "foobar", "value": "-12.456", "tags": {"a":"b"}}"#,
        &[owned_row("foobar", &[("a", "b")], -12.456, 0)],
    );
    f(
        r#"{"metric": "foo", "value": 1, "timestamp": 2, "tags": {"bar":"baz", "x": "y"}}"#,
        &[owned_row("foo", &[("bar", "baz"), ("x", "y")], 1.0, 2)],
    );
    f(
        r#"[{"metric": "foo", "value": "0.3", "timestamp": 2, "tags": {"a":"b"}},
{"metric": "bar.baz", "value": 0.34, "timestamp": 43, "tags": {"a":"b"}}]"#,
        &[owned_row("foo", &[("a", "b")], 0.3, 2), owned_row("bar.baz", &[("a", "b")], 0.34, 43)],
    );
}
