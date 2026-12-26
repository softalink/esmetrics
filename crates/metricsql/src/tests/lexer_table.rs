//! Table rows generated from `lexer_test.go` of the Go module.
use super::checks::{
    check_append_escaped_ident, check_append_quoted_ident, check_duration_error, check_duration_success,
    check_is_special_integer_prefix, check_lexer_error, check_lexer_success, check_parse_positive_number_failure,
    check_parse_positive_number_success, check_positive_duration_error, check_positive_duration_success,
    check_scan_ident, check_scan_num_multiplier, check_scan_positive_number_failure,
    check_scan_positive_number_success, check_unescape_ident,
};

#[test]
fn scan_num_multiplier() {
    let f = check_scan_num_multiplier;
    f("", 0);
    f("foo", 0);
    f("k", 1);
    f("KB", 2);
    f("Ki", 2);
    f("kiB", 3);
    f("M", 1);
    f("Mb", 2);
    f("mi", 2);
    f("MiB", 3);
    f("g", 1);
    f("GB", 2);
    f("GI", 2);
    f("GIB", 3);
    f("t", 1);
    f("tB", 2);
    f("tI", 2);
    f("tIb", 3);
    f("Gb   ", 2);
    f("tIb + 5", 3);
}

#[test]
fn scan_positive_number_success() {
    let f = check_scan_positive_number_success;
    f("123", "123");
    f("123+5", "123");
    f("1.23 ", "1.23");
    f("12e5", "12e5");
    f("1.3E-3/5", "1.3E-3");
    f("234.", "234.");
    f("234. + foo", "234.");
    f("0xfe", "0xfe");
    f("0b0110", "0b0110");
    f("0O765", "0O765");
    f("0765", "0765");
    f("09", "09");
    f("08+1", "08");
    f("2k*34", "2k");
    f("2.3Kb / 43", "2.3Kb");
    f("3ki", "3ki");
    f("4.5Kib", "4.5Kib");
    f("2m", "2m");
    f("2.3Mb", "2.3Mb");
    f("3Mi", "3Mi");
    f("4.5mib", "4.5mib");
    f("2G", "2G");
    f("2.3gB", "2.3gB");
    f("3gI", "3gI");
    f("4.5GiB / foo", "4.5GiB");
    f("2T", "2T");
    f("2.3tb", "2.3tb");
    f("3tI", "3tI");
    f("4.5TIB   ", "4.5TIB");
    f("1_2_334", "1_2_334");
    f("1_2.3_34_5", "1_2.3_34_5");
    f("1_2.3_34_5e8", "1_2.3_34_5e8");
}

#[test]
fn scan_positive_number_failure() {
    let f = check_scan_positive_number_failure;
    f("");
    f("foobar");
    f("123e");
    f("1233Ebc");
    f("12.34E+abc");
    f("12.34e-");
}

#[test]
fn parse_positive_number_success() {
    let f = check_parse_positive_number_success;
    f("123", 123.0);
    f("1.23", 1.23);
    f("12e5", 1.2e+06);
    f("1.3E-3", 0.0013);
    f("234.", 234.0);
    f("Inf", f64::INFINITY);
    f("NaN", f64::NAN);
    f("0xfe", 254.0);
    f("0b0110", 6.0);
    f("0O765", 501.0);
    f("0765", 501.0);
    f("0xc", 12.0);
    f("09", 9.0);
    f("08", 8.0);
    f("09.5", 9.5);
    f("2k", 2000.0);
    f("2.3Kb", 2300.0);
    f("3ki", 3072.0);
    f("4.5Kib", 4608.0);
    f("2m", 2e+06);
    f("2.3Mb", 2.3e+06);
    f("3Mi", 3.145728e+06);
    f("4.5mib", 4.718592e+06);
    f("2G", 2e+09);
    f("2.3gB", 2.3e+09);
    f("3gI", 3.221225472e+09);
    f("4.5GiB", 4.831838208e+09);
    f("2T", 2e+12);
    f("2.3tb", 2.3e+12);
    f("3tI", 3.298534883328e+12);
    f("4.5TIB", 4.947802324992e+12);
}

#[test]
fn parse_positive_number_failure() {
    let f = check_parse_positive_number_failure;
    f("");
    f("0xqwert");
    f("0o78");
    f("0b12");
    f("foobar");
    f("234.foobar");
    f("123e");
    f("1233Ebc");
    f("12.34E+abc");
    f("12.34e-");
    f("12.weKB");
}

#[test]
fn is_special_integer_prefix() {
    let f = check_is_special_integer_prefix;
    f("", false);
    f("1", false);
    f("0", false);
    f("03", true);
    f("0o1", true);
    f("0O12", true);
    f("0b1110", true);
    f("0B0", true);
    f("0x1ffa", true);
    f("0X4", true);
}

#[test]
fn unescape_ident() {
    let f = check_unescape_ident;
    f("", "");
    f("a", "a");
    f(r#"\"#, r#"\"#);
    f(r#"\\"#, r#"\"#);
    f(r#"\foo\-bar"#, "foo-bar");
    f(r#"a\\\\b\"c\d"#, r#"a\\b"cd"#);
    f("foo.bar:baz_123", "foo.bar:baz_123");
    f(r#"foo\ bar"#, "foo bar");
    f(r#"\x21"#, "!");
    f(r#"\X21"#, "!");
    f(r#"\x7Dfoo\x2Fbar\-\xqw\x"#, r#"}foo/bar-\xqw\x"#);
    f(r#"\п\р\и\в\е\т123"#, "привет123");
    f("123", "123");
    f(r#"\123"#, "123");
    f(r#"привет\-\foo"#, "привет-foo");
    f(r#"\u0965"#, "॥");
    f(r#"\U0965"#, "॥");
    f(r#"\u202c"#, "\u{202c}");
    f(r#"\U202ca"#, "\u{202c}a");
}

#[test]
fn append_escaped_ident() {
    let f = check_append_escaped_ident;
    f("a", "a");
    f("a.b:c_23", "a.b:c_23");
    f(r#"a b-cd+dd\"#, r#"a\ b\-cd\+dd\\"#);
    f("a\u{1e} ~", r#"a\x1e\ \~"#);
    f("..", r#"\.."#);
    f("123", r#"\123"#);
    f("+43.6", r#"\+43.6"#);
    f("привет123(a-b)", r#"привет123\(a\-b\)"#);
    f("॥", r#"\॥"#);
    f("\u{202c}", r#"\u202c"#);
}

#[test]
fn append_quoted_ident() {
    let f = check_append_quoted_ident;
    f("", r#""""#);
    f("a", r#""a""#);
    f("foo bar", r#""foo bar""#);
    f(r#"foo"bar"#, r#""foo\"bar""#);
    f(r#"foo\bar"#, r#""foo\\bar""#);
    f(r#"a"b\c"d"#, r#""a\"b\\c\"d""#);
    f(r#"""#, r#""\"""#);
    f(r#"\"#, r#""\\""#);
    f(r#"\\"#, r#""\\\\""#);
    f(r#""quoted""#, r#""\"quoted\"""#);
}

#[test]
fn scan_ident() {
    let f = check_scan_ident;
    f("a", "a");
    f("foo.bar:baz_123", "foo.bar:baz_123");
    f("a+b", "a");
    f("foo()", "foo");
    f(r#"a\-b+c"#, r#"a\-b"#);
    f(r#"a\ b\\\ c\"#, r#"a\ b\\\ c"#);
    f(r#"\п\р\и\в\е\т123"#, r#"\п\р\и\в\е\т123"#);
    f("привет123!foo", "привет123");
    f(r#"\1fooЫ+bar"#, r#"\1fooЫ"#);
    f(r#"\u7834*аа"#, r#"\u7834"#);
    f(r#"\U7834*аа"#, r#"\U7834"#);
    f(r#"\x7834*аа"#, r#"\x7834"#);
    f(r#"\X7834*аа"#, r#"\X7834"#);
    f(r#"a\x+b"#, "a");
    f(r#"a\x1+b"#, "a");
    f(r#"a\x12+b"#, r#"a\x12"#);
    f(r#"a\u+b"#, "a");
    f(r#"a\u1+b"#, "a");
    f(r#"a\u12+b"#, "a");
    f(r#"a\u123+b"#, "a");
    f(r#"a\u1234+b"#, r#"a\u1234"#);
    f("a\\\u{202c}", "a");
}

#[test]
fn lexer_success() {
    let test_lexer_success = check_lexer_success;
    test_lexer_success("", &[]);
    test_lexer_success("  \n\t\r ", &[]);
    test_lexer_success("metric", &["metric"]);
    test_lexer_success(":foo.bar_", &[":foo.bar_"]);
    test_lexer_success("metric[5m]  ", &["metric", "[", "5m", "]"]);
    test_lexer_success(
        r#"  metric:12.34{a="foo", b != "bar", c=~ "x.+y", d !~ "zzz"}"#,
        &[
            "metric:12.34",
            "{",
            "a",
            "=",
            r#""foo""#,
            ",",
            "b",
            "!=",
            r#""bar""#,
            ",",
            "c",
            "=~",
            r#""x.+y""#,
            ",",
            "d",
            "!~",
            r#""zzz""#,
            "}",
        ],
    );
    test_lexer_success("   metric offset 10d   ", &["metric", "offset", "10d"]);
    test_lexer_success(
        r#"sum  (  metric{x="y"  }  [5m] offset 10h)"#,
        &["sum", "(", "metric", "{", "x", "=", r#""y""#, "}", "[", "5m", "]", "offset", "10h", ")"],
    );
    test_lexer_success("a+b or c % d and e unless f", &["a", "+", "b", "or", "c", "%", "d", "and", "e", "unless", "f"]);
    test_lexer_success(
        "3+1.2-.23+4.5e5-78e-6+1.24e+45-NaN+Inf",
        &["3", "+", "1.2", "-", ".23", "+", "4.5e5", "-", "78e-6", "+", "1.24e+45", "-", "NaN", "+", "Inf"],
    );
    test_lexer_success("12.34 * 0X34 + 0b11 + 0O77", &["12.34", "*", "0X34", "+", "0b11", "+", "0O77"]);
    test_lexer_success(
        r#"""''``"\\"  '\\'  "\"" '\''"\\\"\\""#,
        &[r#""""#, "''", "``", r#""\\""#, r#"'\\'"#, r#""\"""#, r#"'\''"#, r#""\\\"\\""#],
    );
    test_lexer_success("m offset 123h", &["m", "offset", "123h"]);
    test_lexer_success("m offset -1.23w-5h34.5m - 123", &["m", "offset", "-", "1.23w-5h34.5m", "-", "123"]);
    test_lexer_success(r#"   `foo\\\`бар`  "#, &[r#"`foo\\\`бар`"#]);
    test_lexer_success(
        r#"# comment # sdf
		foobar # comment
		baz
		# yet another comment"#,
        &["foobar", "baz"],
    );
}

#[test]
fn lexer_error() {
    let test_lexer_error = check_lexer_error;
    test_lexer_error(".foo");
    test_lexer_error(r#""foobar"#);
    test_lexer_error("'");
    test_lexer_error("`");
    test_lexer_error(".");
    test_lexer_error("12e");
    test_lexer_error("1.2e");
    test_lexer_error("1.2E+");
    test_lexer_error("1.2E-");
}

#[test]
fn positive_duration_success() {
    let f = check_positive_duration_success;
    f("123ms", 42, 123);
    f("123s", 42, 123000);
    f("123m", 42, 7380000);
    f("1h", 42, 3600000);
    f("2d", 42, 172800000);
    f("3w", 42, 1814400000);
    f("4y", 42, 126144000000);
    f("1i", 42000, 42000);
    f("3i", 42, 126);
    f("123.45ms", 42, 123);
    f("0.234s", 42, 234);
    f("1.5s", 42, 1500);
    f("1.5m", 42, 90000);
    f("1.2h", 42, 4320000);
    f("1.1d", 42, 95040000);
    f("1.1w", 42, 665280000);
    f("1.3y", 42, 40996800000);
    f("0.1i", 12340, 1234);
    f("123", 45, 123000);
    f("1.23", 45, 1230);
    f("0.56", 12, 560);
    f(".523e2", 21, 52300);
    f("1Ms", 45, 1);
    f("1mS", 45, 1);
    f("1H", 45, 3600000);
    f("1D", 45, 86400000);
    f("1Y", 45, 31536000000);
    f("10000000000y", 0, i64::MAX);
    f("922335359011637780i", 18000000, i64::MAX);
}

#[test]
fn positive_duration_error() {
    let f = check_positive_duration_error;
    f("");
    f("foo");
    f("m");
    f("1.23mm");
    f("123q");
    f("-123s");
    f("1.23.4434s");
    f("1mi");
    f("1mb");
    f("1M");
}

#[test]
fn duration_success() {
    let f = check_duration_success;
    f("123ms", 42, 123);
    f("-123ms", 42, -123);
    f("4236579305ms", 42, 4236579305);
    f("123s", 42, 123000);
    f("-123s", 42, -123000);
    f("123m", 42, 7380000);
    f("1h", 42, 3600000);
    f("2d", 42, 172800000);
    f("3w", 42, 1814400000);
    f("4y", 42, 126144000000);
    f("1i", 42000, 42000);
    f("3i", 42, 126);
    f("-3i", 42, -126);
    f("1m34s24ms", 42, 94024);
    f("1m-34s24ms", 42, 25976);
    f("-1m34s24ms", 42, -94024);
    f("-1m-34s24ms", 42, -94024);
    f("34.54ms", 42, 34);
    f("-34.34ms", 42, -34);
    f("0.234s", 42, 234);
    f("-0.234s", 42, -234);
    f("1.5s", 42, 1500);
    f("1.5m", 42, 90000);
    f("1.2h", 42, 4320000);
    f("1.1d", 42, 95040000);
    f("1.1w", 42, 665280000);
    f("1.3y", 42, 40996800000);
    f("-1.3y", 42, -40996800000);
    f("0.1i", 12340, 1234);
    f("1.5m3.4s2.4ms", 42, 93402);
    f("-1.5m3.4s2.4ms", 42, -93402);
    f("123", 45, 123000);
    f("1.23", 45, 1230);
    f("-0.56", 12, -560);
    f("-.523e2", 21, -52300);
    f("-1Ms", 10, -1);
    f("-2.5mS", 10, -2);
    f("-1mS", 10, -1);
    f("-1H", 10, -3600000);
    f("-3.H", 10, -10800000);
    f("1D", 10, 86400000);
    f("-.1Y", 10, -3153600000);
    f("10000000000y", 0, i64::MAX);
    f("922335359011637780i", 18000000, i64::MAX);
    f("-10000000000y", 0, i64::MIN);
    f("-922335359011637780i", 18000000, i64::MIN);
}

#[test]
fn duration_error() {
    let f = check_duration_error;
    f("");
    f("foo");
    f("m");
    f("1.23mm");
    f("123q");
    f("-123q");
    f("-5.3mb");
    f("-5.3mi");
    f("-5.3M");
}
