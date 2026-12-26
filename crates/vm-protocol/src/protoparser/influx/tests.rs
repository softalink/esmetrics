// Generated from lib/protoparser/influx/parser_test.go.
use super::slow::{Arena, next_unescaped, next_unquoted, parse_field_value};
use super::*;

#[test]
fn next_unquoted_char() {
    let f = |s: &str, ch: u8, has_escape_chars: bool, n_expected: i64| {
        let mut scratch = Vec::new();
        let uc = Arena::for_test(&mut scratch, has_escape_chars, true);
        let n = next_unquoted(s.as_bytes(), ch, &uc).map_or(-1, |n| n as i64);
        assert_eq!(n, n_expected, "next_unquoted({s:?}, {:?}, {has_escape_chars})", ch as char);
    };
    f("", b' ', true, -1);
    f("", b' ', false, -1);
    f(r#""""#, b' ', true, -1);
    f(r#""""#, b' ', false, -1);
    f(r#""foo bar\" " baz"#, b' ', true, 12);
    f(r#""foo bar\" " baz"#, b' ', false, 10);
}

#[test]
fn next_unescaped_char() {
    let f = |s: &str, ch: u8, has_escape_chars: bool, n_expected: i64| {
        let n = next_unescaped(s.as_bytes(), ch, has_escape_chars).map_or(-1, |n| n as i64);
        assert_eq!(n, n_expected, "next_unescaped({s:?}, {:?}, {has_escape_chars})", ch as char);
    };
    f("", b' ', false, -1);
    f("", b' ', true, -1);
    f(" ", b' ', false, 0);
    f(" ", b' ', true, 0);
    f("x y", b' ', false, 1);
    f("x y", b' ', true, 1);
    f(r#"x\  y"#, b' ', false, 2);
    f(r#"x\  y"#, b' ', true, 3);
    f(r#"\\,"#, b',', false, 2);
    f(r#"\\,"#, b',', true, 2);
    f(r#"\\\="#, b'=', false, 3);
    f(r#"\\\="#, b'=', true, -1);
    f(r#"\\\=aa"#, b'=', false, 3);
    f(r#"\\\=aa"#, b'=', true, -1);
    f(r#"\\\=a=a"#, b'=', false, 3);
    f(r#"\\\=a=a"#, b'=', true, 5);
    f(r#"a\"#, b' ', false, -1);
    f(r#"a\"#, b' ', true, -1);
}

#[test]
fn unescape_tag_value() {
    let f = |s: &str, s_expected: &str| {
        let mut scratch = Vec::new();
        let mut uc = Arena::for_test(&mut scratch, true, false);
        uc.reserve(s.len());
        assert_eq!(uc.unescape(s.as_bytes()), s_expected.as_bytes(), "{s:?}");
    };
    f("", "");
    f("x", "x");
    f("foobar", "foobar");
    f("привет", "привет");
    f(r#"\a\b\cd"#, r#"\a\b\cd"#);
    f(r#"\"#, r#"\"#);
    f(r#"foo\"#, r#"foo\"#);
    f(r#"\,foo\\\=\ bar"#, r#",foo\= bar"#);
}

#[test]
fn rows_unmarshal_failure() {
    let f = |s: &str| {
        let mut scratch = Vec::new();
        let mut rows = Rows::default();
        assert!(rows.unmarshal(s.as_bytes(), &mut scratch, false).is_err(), "{s:?}");
        // Try again
        let mut scratch = Vec::new();
        let mut rows = rows.recycle();
        assert!(rows.unmarshal(s.as_bytes(), &mut scratch, false).is_err(), "{s:?}");
    };
    f("foo");
    f("foo,bar=baz 1234");
    f("foo,bar");
    f("foo,bar baz");
    f("foo,bar=123, 123");
    f("foo bar");
    f("foo bar=");
    f("foo bar=,baz=23 123");
    f("foo bar=1, 123");
    f(r#"foo bar=" 123"#);
    f(r#"foo bar="123"#);
    f(r#"foo bar=",123"#);
    f(r#"foo bar=a"", 123"#);
    f("foo =123");
    f(r#"foo =123
bar"#);
    f("foo bar=123 baz");
    f("foo bar=1abci");
    f("foo bar=-2abci");
    f("foo bar=3abcu");
    f("GET /foo HTTP/1.1");
    f("GET /foo?bar=baz HTTP/1.0");
}

#[test]
fn rows_unmarshal_success() {
    let f = |s: &str, rows_expected: &[OwnedRow]| {
        let mut scratch = Vec::new();
        let mut rows = Rows::default();
        rows.unmarshal(s.as_bytes(), &mut scratch, true).unwrap();
        assert_eq!(owned(&rows), rows_expected, "{s:?}");
        // Try unmarshaling again
        let mut scratch = Vec::new();
        let mut rows = rows.recycle();
        rows.unmarshal(s.as_bytes(), &mut scratch, true).unwrap();
        assert_eq!(owned(&rows), rows_expected, "{s:?}");
        let rows = rows.recycle();
        assert!(rows.is_empty(), "non-empty rows after reset");
    };
    f("", &[]);
    f(
        r#"

"#,
        &[],
    );
    f("\n\r\n", &[]);
    f(
        r#"
# foobar
"#,
        &[],
    );
    f("#foobar baz", &[]);
    f(
        r#"#foobar baz
#sss"#,
        &[],
    );
    f(" baz=123", &[row("", &[], &[("baz", 123.0)], 0)]);
    f(",foo=bar baz=123", &[row("", &[("foo", "bar")], &[("baz", 123.0)], 0)]);
    f("foo bar=123", &[row("foo", &[], &[("bar", 123.0)], 0)]);
    f("foo bar=123   ", &[row("foo", &[], &[("bar", 123.0)], 0)]);
    f("# comment\nfoo bar=123\r\n#comment2 sdsf dsf", &[row("foo", &[], &[("bar", 123.0)], 0)]);
    f(
        r#"foo bar=123
"#,
        &[row("foo", &[], &[("bar", 123.0)], 0)],
    );
    f("foo bar=123.45 -345", &[row("foo", &[], &[("bar", 123.45)], -345)]);
    f("foo,tag1=xyz bar=123", &[row("foo", &[("tag1", "xyz")], &[("bar", 123.0)], 0)]);
    f("foo,tag1=xyz,tag2=43as bar=123", &[row("foo", &[("tag1", "xyz"), ("tag2", "43as")], &[("bar", 123.0)], 0)]);
    f(
        "foo,tag1=xyz,tagN=,tag2=43as,=xxx bar=123",
        &[row("foo", &[("tag1", "xyz"), ("tag2", "43as")], &[("bar", 123.0)], 0)],
    );
    f(
        r#"system,host=ip-172-16-10-144 uptime_format="3 days, 21:01",quoted_float="-1.23",quoted_int="123" 1557761040000000000"#,
        &[row(
            "system",
            &[("host", "ip-172-16-10-144")],
            &[("uptime_format", 0.0), ("quoted_float", -1.23), ("quoted_int", 123.0)],
            1557761040000000000,
        )],
    );
    f(
        r#"foo,tag1=xyz,tag2=43as bar=-123e4,x=True,y=-45i,z=f,aa="f,= \"a",bb=23u 48934"#,
        &[row(
            "foo",
            &[("tag1", "xyz"), ("tag2", "43as")],
            &[("bar", -123e4), ("x", 1.0), ("y", -45.0), ("z", 0.0), ("aa", 0.0), ("bb", 23.0)],
            48934,
        )],
    );
    f(
        r#"fo\,bar\=b\ az,x\=\ b=\\a\,\=\q\  \\\a\ b\=\,=4.34"#,
        &[row("fo,bar=b az", &[("x= b", r#"\a,=\q "#)], &[(r#"\\a b=,"#, 4.34)], 0)],
    );
    f(
        r#"ports,foo=a,bar=et\ +\ V,baz=ype INDISCARDS=245333676,OUTDISCARDS=1798680"#,
        &[row(
            "ports",
            &[("foo", "a"), ("bar", "et + V"), ("baz", "ype")],
            &[("INDISCARDS", 245333676.0), ("OUTDISCARDS", 1798680.0)],
            0,
        )],
    );
    f(
        r#"foo,tag=xyz field=1.23 48934
bar x=-1i

"#,
        &[row("foo", &[("tag", "xyz")], &[("field", 1.23)], 48934), row("bar", &[], &[("x", -1.0)], 0)],
    );
    f(
        r#"foo,tag=xyz field=1.23 48934
invalid line
bar x=-1i

"#,
        &[row("foo", &[("tag", "xyz")], &[("field", 1.23)], 48934), row("bar", &[], &[("x", -1.0)], 0)],
    );
    f(
        r#"foo,tag=xyz field=1.23 48934
bar x=-1i"#,
        &[row("foo", &[("tag", "xyz")], &[("field", 1.23)], 48934), row("bar", &[], &[("x", -1.0)], 0)],
    );
    f(
        "cpu_utilization,host=mnsbook-pro.local value=119.8 1607222595591",
        &[row("cpu_utilization", &[("host", "mnsbook-pro.local")], &[("value", 119.8)], 1607222595591)],
    );
    f(
        "cpu_utilization,host=mnsbook-pro.local   value=119.8   1607222595591",
        &[row("cpu_utilization", &[("host", "mnsbook-pro.local")], &[("value", 119.8)], 1607222595591)],
    );
    f(
        r#"x,y=z,g=p:\ \ 5432\,\ gp\ mon\ [lol]\ con10\ cmd5\ SELECT f=1"#,
        &[row("x", &[("y", "z"), ("g", "p:  5432, gp mon [lol] con10 cmd5 SELECT")], &[("f", 1.0)], 0)],
    );
}

#[test]
fn parse_field_value_missing_closing_quote_with_raw_newline_hint() {
    let Err(err) = parse_field_value(b"\"hello", true) else { panic!("expected error for missing closing quote") };
    let msg = err.to_string();
    assert!(msg.contains("this may be caused by a raw newline"), "unexpected error message: {msg}");
}

type OwnedRow = (Vec<u8>, Vec<(Vec<u8>, Vec<u8>)>, Vec<(Vec<u8>, f64)>, i64);

fn row(measurement: &str, tags: &[(&str, &str)], fields: &[(&str, f64)], timestamp: i64) -> OwnedRow {
    let b = |s: &str| s.as_bytes().to_vec();
    (
        b(measurement),
        tags.iter().map(|&(k, v)| (b(k), b(v))).collect(),
        fields.iter().map(|&(k, v)| (b(k), v)).collect(),
        timestamp,
    )
}

fn owned(rows: &Rows) -> Vec<OwnedRow> {
    rows.iter()
        .map(|r| {
            (
                r.measurement.to_vec(),
                r.tags.iter().map(|t| (t.key.to_vec(), t.value.to_vec())).collect(),
                r.fields.iter().map(|f| (f.key.to_vec(), f.value)).collect(),
                r.timestamp,
            )
        })
        .collect()
}
