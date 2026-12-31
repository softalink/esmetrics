// Generated from lib/protoparser/graphite/parser_test.go.
use super::*;
use crate::protoparser::rows::{OwnedRow, owned_row, owned_rows};

#[test]
fn unmarshal_metric_and_tags_failure() {
    let f = |s: &str| {
        assert!(unmarshal_metric_and_tags(s.as_bytes(), &mut Vec::new()).is_err(), "{s:?}");
    };
    f("");
    f(";foo=bar");
}

#[test]
fn unmarshal_metric_and_tags_success() {
    let f = |s: &str, want: OwnedRow| {
        let mut tags = Vec::new();
        let metric = unmarshal_metric_and_tags(s.as_bytes(), &mut tags).unwrap();
        let mut rows = Rows { rows: Vec::new(), tags };
        rows.push(metric, 0, 0.0, 0);
        assert_eq!(owned_rows(&rows), [want], "{s:?}");
    };
    f(" ", owned_row(" ", &[], 0.0, 0));
    f("foo ;bar=baz", owned_row("foo ", &[("bar", "baz")], 0.0, 0));
    f("f oo;bar=baz", owned_row("f oo", &[("bar", "baz")], 0.0, 0));
    f("foo;bar=baz   ", owned_row("foo", &[("bar", "baz   ")], 0.0, 0));
    f("foo;bar= baz", owned_row("foo", &[("bar", " baz")], 0.0, 0));
    f("foo;bar=b az", owned_row("foo", &[("bar", "b az")], 0.0, 0));
    f("foo;b ar=baz", owned_row("foo", &[("b ar", "baz")], 0.0, 0));
    f("foo", owned_row("foo", &[], 0.0, 0));
    f("foo;bar=123;baz=aa=bb", owned_row("foo", &[("bar", "123"), ("baz", "aa=bb")], 0.0, 0));
}

#[test]
fn rows_unmarshal_failure() {
    let f = |s: &str| {
        let mut rows = Rows::default();
        rows.unmarshal_graphite(s.as_bytes());
        assert!(rows.is_empty(), "unexpected rows for {s:?}");
        // Try again
        rows.unmarshal_graphite(s.as_bytes());
        assert!(rows.is_empty(), "unexpected rows for {s:?}");
    };
    f("aaa");
    f("aa bb");
    f("aa 123 bar");
}

#[test]
fn rows_unmarshal_success() {
    let f = |s: &str, want: &[OwnedRow]| {
        let mut rows = Rows::default();
        rows.unmarshal_graphite(s.as_bytes());
        assert_eq!(owned_rows(&rows), want, "{s:?}");
        // Try unmarshaling again
        rows.unmarshal_graphite(s.as_bytes());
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
    f(" 123 455", &[owned_row("123", &[], 455.0, 0)]);
    f("foobar -123.456 789", &[owned_row("foobar", &[], -123.456, 789)]);
    f(
        r#"foo.bar 123.456 789
"#,
        &[owned_row("foo.bar", &[], 123.456, 789)],
    );
    f("s a;ta g1=aaa1;tag2=bb b2;tag3 1 23", &[owned_row("s a", &[("ta g1", "aaa1"), ("tag2", "bb b2")], 1.0, 23)]);
    f("aaa 1123", &[owned_row("aaa", &[], 1123.0, 0)]);
    f("aaa 1123 -1", &[owned_row("aaa", &[], 1123.0, -1)]);
    f("aaa 1123 429496729600", &[owned_row("aaa", &[], 1123.0, 429496729600)]);
    f("aaa 1123 4294.943", &[owned_row("aaa", &[], 1123.0, 4294)]);
    f("foo;bar=baz 1 2", &[owned_row("foo", &[("bar", "baz")], 1.0, 2)]);
    f("foo; 1", &[owned_row("foo", &[], 1.0, 0)]);
    f("foo; 1 2", &[owned_row("foo", &[], 1.0, 2)]);
    f("foo;bar 1 2", &[owned_row("foo", &[], 1.0, 2)]);
    f("foo;bar=baz;aa=;x=y;=z 1 2", &[owned_row("foo", &[("bar", "baz"), ("x", "y")], 1.0, 2)]);
    f(
        r#"foo 0.3 2
aaa 3
bar.baz 0.34 43
"#,
        &[owned_row("foo", &[], 0.3, 2), owned_row("aaa", &[], 3.0, 0), owned_row("bar.baz", &[], 0.34, 43)],
    );
    f(
        r#"foo 0.3 2
aaa
bar.baz 0.34 43
"#,
        &[owned_row("foo", &[], 0.3, 2), owned_row("bar.baz", &[], 0.34, 43)],
    );
    f(
        r#"foo.baz	125.456	1789
"#,
        &[owned_row("foo.baz", &[], 125.456, 1789)],
    );
    f("foo;baz=bar;bb=;y=x;=z	1	2", &[owned_row("foo", &[("baz", "bar"), ("y", "x")], 1.0, 2)]);
    f(
        r#"foo.baz 125 1789 
a 1.34 567	  "#,
        &[owned_row("foo.baz", &[], 125.0, 1789), owned_row("a", &[], 1.34, 567)],
    );
    f(
        r#"foo.baz 	125  1789 	
"#,
        &[owned_row("foo.baz", &[], 125.0, 1789)],
    );
}

#[test]
fn rows_unmarshal_sanitize_metric_names_success() {
    let f = |s: &str, want: &[OwnedRow]| {
        let mut rows = Rows::default();
        rows.unmarshal_graphite_with(s.as_bytes(), true);
        assert_eq!(owned_rows(&rows), want, "{s:?}");
    };
    f(r#"foo...b..a.r\a--baz 123"#, &[owned_row("foo.b.a.r_a__baz", &[], 123.0, 0)]);
    f("s a;ta g..1=a-b..c;tag2 123 456", &[owned_row("s_a", &[("ta_g.1", "a-b..c")], 123.0, 456)]);
}
