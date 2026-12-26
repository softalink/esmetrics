// Generated from lib/protoparser/csvimport/scanner_test.go.
use super::*;

#[test]
fn read_quoted_field_success() {
    let f = |s: &str, want: &str, tail: &str| {
        let (field, rest) = read_quoted_field(s.as_bytes()).unwrap();
        assert_eq!((&*field, rest), (want.as_bytes(), tail.as_bytes()), "{s:?}");
    };
    f(r#""""#, "", "");
    f(r#""","#, "", ",");
    f(r#""",foobar"#, "", ",foobar");
    f(r#""","bc""#, "", r#","bc""#);
    f(r#""a""#, "a", "");
    f(r#""a"bc"#, "a", "bc");
    f("\"foo`',\n\t\rbar\"baz", "foo`',\n\t\rbar", "baz");
    f("''", "", "");
    f("'',", "", ",");
    f("'',foobar", "", ",foobar");
    f("'','bc'", "", ",'bc'");
    f("'a'", "a", "");
    f("'a'bc", "a", "bc");
    f("'foo\"`,\n\t\rbar'baz", "foo\"`,\n\t\rbar", "baz");
    f(r#"" foo""bar"baz"#, r#" foo"bar"#, "baz");
    f(r#"""""bar"baz"#, r#"""#, r#"bar"baz"#);
    f(r#""a,""b""'c",d,"e""#, r#"a,"b"'c"#, r#",d,"e""#);
    f("' foo''bar'baz", " foo'bar", "baz");
    f("''''bar'baz", "'", "bar'baz");
    f("'''bar'''baz", "'bar'", "baz");
    f(r#"'a,''b''"c',d,'e'"#, r#"a,'b'"c"#, ",d,'e'");
}

#[test]
fn read_quoted_field_failure() {
    let f = |s: &str| {
        assert!(read_quoted_field(s.as_bytes()).is_err(), "{s:?}");
    };
    f(r#"""#);
    f("'");
    f(r#""foo"""#);
    f("'foo''");
    f("'foo''");
}

#[test]
fn scanner_success() {
    let f = |s: &str, want: &[&[&str]]| {
        let mut sc = Scanner::new(s.as_bytes());
        let mut rows = Vec::new();
        while sc.next_line() {
            let mut row = Vec::new();
            while let Some(column) = sc.next_column().unwrap() {
                row.push(String::from_utf8_lossy(&column).into_owned());
            }
            rows.push(row);
        }
        assert_eq!(rows, want, "{s:?}");
    };
    f("", &[]);
    f(
        r#"
"#,
        &[],
    );
    f("\r\n\n\r", &[]);
    f(
        r#"foo,bar
"aa,""bb","""#,
        &[&["foo", "bar"], &[r#"aa,"bb"#, ""]],
    );
    f(r#"fo"bar,baz'a,"bc""de",'g''e'"#, &[&[r#"fo"bar"#, "baz'a", r#"bc"de"#, "g'e"]]);
    f(",", &[&["", ""]]);
    f("foo", &[&["foo"]]);
    f("foo,,\r\n,bar,\n", &[&["foo", "", ""], &["", "bar", ""]]);
}

#[test]
fn scanner_failure() {
    let f = |s: &str| {
        let mut sc = Scanner::new(s.as_bytes());
        while sc.next_line() {
            loop {
                match sc.next_column() {
                    Ok(Some(_)) => {}
                    Ok(None) => break,
                    Err(_) => {
                        assert!(matches!(sc.next_column(), Ok(None)), "success after the error");
                        return;
                    }
                }
            }
        }
        panic!("expecting at least a single error for {s:?}");
    };
    f("foo\r\n\"bar,");
    f(r#""foo,"bar"#);
    f(r#"foo,"bar",""a"#);
    f(r#"foo,"bar","a"""#);
}
