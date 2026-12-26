// Generated from lib/protoparser/opentsdb/parser_test.go.
use super::*;
use crate::protoparser::rows::{OwnedRow, owned_row, owned_rows};

#[test]
fn rows_unmarshal_failure() {
    let f = |s: &str| {
        let mut rows = Rows::default();
        rows.unmarshal_opentsdb(s.as_bytes());
        assert!(rows.is_empty(), "unexpected rows for {s:?}");
        // Try again
        rows.unmarshal_opentsdb(s.as_bytes());
        assert!(rows.is_empty(), "unexpected rows for {s:?}");
    };
    f("xx");
    f("put  111 34");
    f("put aaa");
    f("put aaa 1123");
    f("put aaa timestamp");
    f("put foobar 3df4 -123456 a=b");
    f("put aaa 123 invalid-value");
    f("put foobar 789 -123foo456 a=b");
    f(r#"put aaa
bbb 123 34"#);
    f("put aaa 123 4.5 foo");
}

#[test]
fn rows_unmarshal_success() {
    let f = |s: &str, want: &[OwnedRow]| {
        let mut rows = Rows::default();
        rows.unmarshal_opentsdb(s.as_bytes());
        assert_eq!(owned_rows(&rows), want, "{s:?}");
        // Try unmarshaling again
        rows.unmarshal_opentsdb(s.as_bytes());
        assert_eq!(owned_rows(&rows), want, "{s:?}");
    };
    f("", &[]);
    f("\r", &[]);
    f(
        r#"

"#,
        &[],
    );
    f("\n\r\n", &[]);
    f("put foobar 789 -123.456 a=b", &[owned_row("foobar", &[("a", "b")], -123.456, 789)]);
    f("put foobar 789 -123.456 a= b=c =d", &[owned_row("foobar", &[("b", "c")], -123.456, 789)]);
    f("put aaa 123 43", &[owned_row("aaa", &[], 43.0, 123)]);
    f("put aaa 123 43 ", &[owned_row("aaa", &[], 43.0, 123)]);
    f("put foobar 789.4 -123.456 a=b", &[owned_row("foobar", &[("a", "b")], -123.456, 789)]);
    f(
        r#"put foo.bar 789 123.456 a=b
"#,
        &[owned_row("foo.bar", &[("a", "b")], 123.456, 789)],
    );
    f("put foo 2 1 bar=baz", &[owned_row("foo", &[("bar", "baz")], 1.0, 2)]);
    f("put foo 2 1 bar=baz x=y", &[owned_row("foo", &[("bar", "baz"), ("x", "y")], 1.0, 2)]);
    f("put foo 2 1 bar=baz=aaa x=y", &[owned_row("foo", &[("bar", "baz=aaa"), ("x", "y")], 1.0, 2)]);
    f(
        r#"put foo 2 0.3 a=b
put bar.baz 43 0.34 a=b
"#,
        &[owned_row("foo", &[("a", "b")], 0.3, 2), owned_row("bar.baz", &[("a", "b")], 0.34, 43)],
    );
    f(
        r#"put foo 2 0.3 a=b
aaa bbb
put bar.baz 43 0.34 a=b
"#,
        &[owned_row("foo", &[("a", "b")], 0.3, 2), owned_row("bar.baz", &[("a", "b")], 0.34, 43)],
    );
    f("put  foobar 789 -123.456 a=b", &[owned_row("foobar", &[("a", "b")], -123.456, 789)]);
    f("put foobar  789 -123.456 a=b", &[owned_row("foobar", &[("a", "b")], -123.456, 789)]);
    f("put foobar 789  -123.456 a=b", &[owned_row("foobar", &[("a", "b")], -123.456, 789)]);
    f("put foobar 789 -123.456  a=b", &[owned_row("foobar", &[("a", "b")], -123.456, 789)]);
    f("put foobar 789 -123.456 a=b  c=d", &[owned_row("foobar", &[("a", "b"), ("c", "d")], -123.456, 789)]);
    f("put foobar 789 -123.456 a=b ", &[owned_row("foobar", &[("a", "b")], -123.456, 789)]);
}
