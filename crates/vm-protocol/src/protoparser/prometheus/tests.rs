// Generated from lib/protoparser/prometheus/parser_test.go.
use std::borrow::Cow;
use std::cell::Cell;

use super::*;
use crate::arena::Arena;

#[test]
fn get_rows_diff() {
    let f = |s1: &str, s2: &str, want: &str| {
        assert_eq!(super::get_rows_diff(s1, s2), want, "{s1:?} {s2:?}");
    };
    f("", "", "");
    f("", "foo 1", "");
    f("  ", "foo 1", "");
    f(
        "foo 123",
        "",
        r#"foo 0
"#,
    );
    f(
        "foo 123",
        "bar 3",
        r#"foo 0
"#,
    );
    f(
        "foo 123",
        r#"bar 3
foo 344"#,
        "",
    );
    f(
        r#"foo{x="y", z="a a a"} 123"#,
        r#"bar 3
foo{x="y", z="b b b"} 344"#,
        r#"foo{x="y",z="a a a"} 0
"#,
    );
    f(
        r#"foo{bar="baz"} 123
x 3.4 5
y 5 6"#,
        "x 34 342",
        r#"foo{bar="baz"} 0
y 0
"#,
    );
}

#[test]
fn are_identical_series_fast() {
    let f = |s1: &str, s2: &str, want: bool| {
        assert_eq!(super::are_identical_series_fast(s1, s2), want, "{s1:?} {s2:?}");
    };
    f("", "", true);
    f("", "a 1", false);
    f(" ", " a 1", false);
    f("a 1", "", false);
    f(" a 1", " ", false);
    f("foo", "foo", true);
    f("foo 1", "foo 1", true);
    f("foo 1", "foo 2", true);
    f("foo 1 ", "foo 2 ", true);
    f("foo 1  ", "foo 2 ", false);
    f("foo 1 ", "foo 2  ", false);
    f("foo nan", "foo -inf", true);
    f("foo 1 # comment x", "foo 2 #comment y", true);
    f(" foo 1", " foo 1", true);
    f(" foo 1", "  foo 1", false);
    f("  foo 1", " foo 1", false);
    f("foo 1", "bar 1", false);
    f("foo 1", "fooo 1", false);
    f("foo  123", "foo  32.32", true);
    f(r#"foo{bar="x"} -3.3e-6"#, r#"foo{bar="x"} 23343"#, true);
    f(r#"foo{bar="x"} 1"#, r#"foo{bar="y"} 1"#, false);
    f("foo{} 1", "foo{} 234", true);
    f(r#"foo {x="y   x" }  234"#, r#"foo {x="y   x" }  43.342"#, true);
    f(r#"foo {x="y x"} 234"#, r#"foo{x="y x"} 43.342"#, false);
    f(
        r#"foo 2
bar 3"#,
        r#"foo 34.43
bar -34.3"#,
        true,
    );
    f(
        r#"foo 2
bar 3"#,
        r#"foo 34.43
barz -34.3"#,
        false,
    );
    f(
        r#"
foo 13
"#,
        r#"
foo 3.4
"#,
        true,
    );
    f(
        r#"
foo 13"#,
        r#"
foo 3.4
"#,
        false,
    );
    f(
        r#"
foo 13
"#,
        r#"
foo 3.4"#,
        false,
    );
    f(
        r#"

foo 1"#,
        r#"

foo 34.43"#,
        true,
    );
    f(
        r#"

foo 3434
"#,
        r#"

foo 43
"#,
        true,
    );
    f(
        r#"
foo 1"#,
        r#"

foo 34.43"#,
        false,
    );
    f("#foo{bar}", "#baz", true);
    f("", "#baz", false);
    f("#foo{bar}", "", false);
    f("#foo{bar}", "bar 3", false);
    f("foo{bar} 2", "#bar 3", false);
    f(
        r#"#foo
"#, "#bar", false,
    );
    f(
        r#"#foo{bar}
#baz"#,
        r#"#baz
#xdsfds dsf"#,
        true,
    );
    f(
        r#"# foo
bar 234
baz{x="y", z=""} 3"#,
        r#"# foo
bar 3.3
baz{x="y", z=""} 4323"#,
        true,
    );
    f(
        r#"# foo
bar 234
baz{x="z", z=""} 3"#,
        r#"# foo
bar 3.3
baz{x="y", z=""} 4323"#,
        false,
    );
    f(r#"foo {bar="xfdsdsffdsa"} 1"#, r#"foo {x="y"} 2"#, false);
    f(r#"foo {x="z"} 1"#, r#"foo {x="y"} 2"#, false);
    f("foo 1 2", "foo 234 4334", true);
    f("foo 2", "foo 3 4", false);
    f("foo 2 1", "foo 3", false);
    f(r#"foo{bar="b az"} 2 5"#, r#"foo{bar="b az"} +6.3 7.43"#, true);
    f(r#"foo{bar="b az"} 2 5 # comment ss "#, r#"foo{bar="b az"} +6.3 7.43 # comment as "#, true);
    f(r#"foo{bar="b az"} 2 5 #comment"#, r#"foo{bar="b az"} +6.3 7.43 #comment {foo="bar"} 21.44"#, true);
    f(r#"foo{bar="b az"} +Inf 5"#, r#"foo{bar="b az"} NaN 7.43"#, true);
    f(r#"foo{bar="b az"} +Inf 5"#, r#"foo{bar="b az"} nan 7.43"#, true);
    f(r#"foo{bar="b az"} +Inf 5"#, r#"foo{bar="b az"} nansf 7.43"#, false);
    f(r#"foo{bar=" 12.3 "} 1"#, r#"foo{bar=" 13 "} 23"#, true);
    f(r#"foo{bar=" 12.3 "} 1 3443"#, r#"foo{bar=" 13 "} 23 4345"#, true);
    f(r#"foo{bar=" 12.3 "} 1 3443 # {} 34"#, r#"foo{bar=" 13 "} 23 4345 # {foo=" bar "} 34"#, true);
    f(r##"foo{bar="#1"} 1"##, r##"foo{bar="#1"} 1"##, true);
    f(r#"foo{bar="a#1"} 1"#, r#"foo{bar="b#1"} 1.4"#, false);
    f(r#"foo{bar=" #1"} 1"#, r#"foo{bar=" #1"} 3"#, true);
    f(r#"foo{bar=" #1 "} 1"#, r##"foo{bar=" #1 "} -2.34 343.34 # {foo="#bar"} "##, true);
    f(r#"foo{bar=" #1"} 1"#, r##"foo{bar="#1"} 1"##, false);
    f(r#"foo{b#ar=" #1"} 1"#, r#"foo{b#ar=" #1"} 1.23"#, true);
    f(r#"foo{z#ar=" #1"} 1"#, r#"foo{b#ar=" #1"} 1.23"#, false);
    f(r##"fo#o{b#ar="#1"} 1"##, r##"fo#o{b#ar="#1"} 1.23"##, true);
    f(r##"fo#o{b#ar="#1"} 1"##, r##"fa#o{b#ar="#1"} 1.23"##, false);
    f(r##"fo#o{b#ar="#1"} 1"##, "fo#osdf 1.23", true);
}

#[test]
fn prev_backslashes_count() {
    let f = |s: &str, want: usize| {
        assert_eq!(super::prev_backslashes_count(s.as_bytes()), want, "{s:?}");
    };
    f("", 0);
    f("foo", 0);
    f(r#"\"#, 1);
    f(r#"\\"#, 2);
    f(r#"\\\"#, 3);
    f(r#"\\\a"#, 0);
    f(r#"foo\bar"#, 0);
    f(r#"foo\\"#, 2);
    f(r#"\\foo\"#, 1);
    f(r#"\\foo\\\\"#, 4);
}

#[test]
fn find_closing_quote() {
    let f = |s: &str, want: i64| {
        let got = super::find_closing_quote(s.as_bytes()).map_or(-1, |n| n as i64);
        assert_eq!(got, want, "{s:?}");
    };
    f("", -1);
    f("x", -1);
    f(r#"""#, -1);
    f(r#""""#, 1);
    f(r#"foobar""#, -1);
    f(r#""foo""#, 4);
    f(r#""\"""#, 3);
    f(r#""\\""#, 3);
    f(r#""\""#, -1);
    f(r#""foo\"bar\"baz""#, 14);
}

#[test]
fn unescape_value() {
    let f = |s: &str, want: &str| {
        let mut scratch = Vec::new();
        let mut arena = Arena::new(&mut scratch, s.len());
        assert_eq!(super::unescape_value(s.as_bytes(), &mut arena), want.as_bytes(), "{s:?}");
    };
    f("", "");
    f("f", "f");
    f("foobar", "foobar");
    f(
        r#"\"\n\t"#,
        r#""
\t"#,
    );
    f(r#"foo\bar"#, r#"foo\bar"#);
    f(r#"foo\"#, r#"foo\"#);
}

#[test]
fn append_escaped_value() {
    let f = |s: &str, want: &str| {
        let mut got = Vec::new();
        super::append_escaped_value(&mut got, s.as_bytes());
        assert_eq!(got, want.as_bytes(), "{s:?}");
    };
    f("", "");
    f("f", "f");
    f("foobar", "foobar");
    f(
        r#""
	\xyz"#,
        r#"\"\n	\\xyz"#,
    );
}

#[test]
fn rows_unmarshal_failure() {
    let f = |s: &str| {
        let mut scratch = Vec::new();
        let mut rows = Rows::default();
        rows.unmarshal_with_err_logger(s.as_bytes(), &mut scratch, None);
        assert!(rows.is_empty(), "unexpected rows for {s:?}");
        // Try again
        let mut scratch = Vec::new();
        let mut rows = rows.recycle();
        rows.unmarshal_with_err_logger(s.as_bytes(), &mut scratch, None);
        assert!(rows.is_empty(), "unexpected rows for {s:?}");
    };
    f("");
    f(" ");
    f("	");
    f("\t  \r");
    f(r#"		  

  # foobar"#);
    f("#foobar");
    f(r#"#foobar
"#);
    f("a{");
    f("a { ");
    f("a {foo");
    f("a {foo} 3");
    f("a {foo  =");
    f(r#"a {foo  ="bar"#);
    f(r#"a {foo  ="b\ar"#);
    f(r#"a {foo  = "bar""#);
    f(r#"a {foo  ="bar","#);
    f(r#"a {foo  ="bar" , "#);
    f(r#"a {foo  ="bar" , baz } 2"#);
    f(r#"a{"__name__":"upsd_time_left_ns","host":"myhost", status_OB="true"} 12"#);
    f(r#"a{host:"myhost"} 12"#);
    f(r#"a{host:"myhost",foo="bar"} 12"#);
    f(r#"metric_"name"{"foo"="bar"}"#);
    f(r#""metric_name"{"name":"name}"#);
    f(r#"metric_"name{"name":"name"}"#);
    f(r#"metric{"foo":"bar"}"#);
    f(r#"{"foo":"bar", "metric"}"#);
    f(r#"{foo="bar"}"#);
    f("{foo='bar'} 23");
    f("{foo=`bar`} 23");
    f("aaa");
    f(" aaa");
    f(" aaa ");
    f(r#" aaa   
"#);
    f(r#" aa{foo="bar"}   
"#);
    f("foo bar");
    f("foo bar 124");
    f("foo 123 bar");
    f(r#"{"foo", "foo2", bar="baz"} 1 2"#);
    f(r#"foobar{"foo", bar="baz"} 1 2"#);
    f(r#"{"a", "b = "c"}"#);
    f(r#"{"a"="ok"} 1"#);
    f(r#"foo # {bar="baz"} 1"#);
}

#[test]
fn rows_unmarshal_success() {
    let f = |s: &str, want: &[OwnedRow]| {
        let mut scratch = Vec::new();
        let mut rows = Rows::default();
        rows.unmarshal_with_err_logger(s.as_bytes(), &mut scratch, None);
        assert_eq!(owned(&rows), want, "{s:?}");
        // Try unmarshaling again
        let mut scratch = Vec::new();
        let mut rows = rows.recycle();
        rows.unmarshal_with_err_logger(s.as_bytes(), &mut scratch, None);
        assert_eq!(owned(&rows), want, "{s:?}");
    };
    f("", &[]);
    f("\r", &[]);
    f(
        r#"

"#,
        &[],
    );
    f("\n\r\n", &[]);
    f("\t  \t\n\r\n#foobar\n  # baz", &[]);
    f("foobar 78.9", &[row("foobar", &[], 78.9, 0)]);
    f(
        r#"foobar 123.456 789
"#,
        &[row("foobar", &[], 123.456, 789000)],
    );
    f(
        r#"foobar{} 123.456 789.4354
"#,
        &[row("foobar", &[], 123.456, 789435)],
    );
    f(
        r#"#                                    _                                            _
#   ___ __ _ ___ ___  __ _ _ __   __| |_ __ __ _        _____  ___ __   ___  _ __| |_ ___ _ __
#  / __/ _` / __/ __|/ _` | '_ \ / _` | '__/ _` |_____ / _ \ \/ / '_ \ / _ \| '__| __/ _ \ '__|

# | (_| (_| \__ \__ \ (_| | | | | (_| | | | (_| |_____|  __/>  <| |_) | (_) | |  | ||  __/ |
#  \___\__,_|___/___/\__,_|_| |_|\__,_|_|  \__,_|      \___/_/\_\ .__/ \___/|_|   \__\___|_|
#                                                               |_|
#
# TYPE cassandra_token_ownership_ratio gauge
cassandra_token_ownership_ratio 78.9"#,
        &[row("cassandra_token_ownership_ratio", &[], 78.9, 0)],
    );
    f(r##"foo{bar="#1 az"} 24"##, &[row("foo", &[("bar", "#1 az")], 24.0, 0)]);
    f(r##"foo{bar#2="#1 az"} 24 456"##, &[row("foo", &[("bar#2", "#1 az")], 24.0, 456000)]);
    f(r##"foo#qw{bar#2="#1 az"} 24 456 # foobar {baz="x"}"##, &[row("foo#qw", &[("bar#2", "#1 az")], 24.0, 456000)]);
    f(
        r#"mssql_sql_server_active_transactions_sec{loginname="domain\somelogin",env="develop"} 56"#,
        &[row(
            "mssql_sql_server_active_transactions_sec",
            &[("loginname", r#"domain\somelogin"#), ("env", "develop")],
            56.0,
            0,
        )],
    );
    f(
        r##"foo_bucket{le="10",a="#b"} 17 # {trace_id="oHg5SJ#YRHA0"} 9.8 1520879607.789
	   abc 123 456 # foobar
	   foo   344#bar"##,
        &[
            row("foo_bucket", &[("le", "10"), ("a", "#b")], 17.0, 0),
            row("abc", &[], 123.0, 456000),
            row("foo", &[], 344.0, 0),
        ],
    );
    f(
        r#"
		foo Infinity
		bar +Infinity
		baz -infinity
		aaa +inf
		bbb -INF
		ccc INF
	"#,
        &[
            row("foo", &[], f64::INFINITY, 0),
            row("bar", &[], f64::INFINITY, 0),
            row("baz", &[], -f64::INFINITY, 0),
            row("aaa", &[], f64::INFINITY, 0),
            row("bbb", &[], -f64::INFINITY, 0),
            row("ccc", &[], f64::INFINITY, 0),
        ],
    );
    f("aaa 1123 429496729600", &[row("aaa", &[], 1123.0, 429496729600)]);
    f("aaa 1123 42949.567", &[row("aaa", &[], 1123.0, 42949567)]);
    f(r#"foo{bar="baz"} 1 2"#, &[row("foo", &[("bar", "baz")], 1.0, 2000)]);
    f(r#"foo{"bar"="baz"} 1 2"#, &[row("foo", &[("bar", "baz")], 1.0, 2000)]);
    f(r#"{"foo", "bar"="baz"} 1 2"#, &[row("foo", &[("bar", "baz")], 1.0, 2000)]);
    f(r#"{"foo", "bar"="baf\"y"} 1 2"#, &[row("foo", &[("bar", r#"baf"y"#)], 1.0, 2000)]);
    f(r#"{bar="baz", "foo"} 1 2"#, &[row("foo", &[("bar", "baz")], 1.0, 2000)]);
    f(r#"{"foo"} 1 2"#, &[row("foo", &[], 1.0, 2000)]);
    f(r#"{"温度{房间"} 1 2"#, &[row("温度{房间", &[], 1.0, 2000)]);
    f(r#"{"foo", "温度{房间=\"水电费"="baz"} 1 2"#, &[row("foo", &[(r#"温度{房间="水电费"#, "baz")], 1.0, 2000)]);
    f(r#"foo{bar="b\"a\\z"} -1.2"#, &[row("foo", &[("bar", r#"b"a\z"#)], -1.2, 0)]);
    f(r#"foo {bar="baz",aa="",x="y",="z"} 1 2"#, &[row("foo", &[("bar", "baz"), ("aa", ""), ("x", "y")], 1.0, 2000)]);
    f(r#"foo{bar="baz",} 1 2"#, &[row("foo", &[("bar", "baz")], 1.0, 2000)]);
    f(
        r#"# foo
 # bar ba zzz
foo 0.3 2
aaa 3
bar.baz 0.34 43
"#,
        &[row("foo", &[], 0.3, 2000), row("aaa", &[], 3.0, 0), row("bar.baz", &[], 0.34, 43000)],
    );
    f(
        r#"	 foo	 {  } 0.3	 2
aaa
  bar.baz 0.34 43
"#,
        &[row("foo", &[], 0.3, 2000), row("bar.baz", &[], 0.34, 43000)],
    );
    f(
        r#"vm_accounting	{   name="vminsertRows", accountID = "1" , projectID=	"1"   } 277779100"#,
        &[row("vm_accounting", &[("name", "vminsertRows"), ("accountID", "1"), ("projectID", "1")], 277779100.0, 0)],
    );
    f(r#"foo 17 # {trace_id="abc"} 9.8"#, &[row("foo", &[], 17.0, 0)]);
    f("foo 17 456#{} 9.8", &[row("foo", &[], 17.0, 456000)]);
    f("foo	17	# comment with {", &[row("foo", &[], 17.0, 0)]);
    f(r#"foo#bar 17 # {trace_id="abc"} 9.8"#, &[row("foo#bar", &[], 17.0, 0)]);
    f(r##"foo#bar {baz="#{}"} 17 # {trace_id="abc"} 9.8"##, &[row("foo#bar", &[("baz", "#{}")], 17.0, 0)]);
}

#[test]
fn parse_metadata_line_failure() {
    let f = |s: &str, dst: &[Metadata<'static>], want: Option<&[Metadata<'static>]>, err_log_expected: usize| {
        let count = Cell::new(0);
        let logger = |_: &str| count.set(count.get() + 1);
        let mut scratch = Vec::new();
        let mut arena = Arena::new(&mut scratch, s.len());
        let mut mms = dst.to_vec();
        unmarshal_metadata(&mut mms, s.as_bytes(), &mut arena, Some(&logger));
        if let Some(want) = want {
            assert_eq!(mms, want, "{s:?}");
        }
        assert_eq!(count.get(), err_log_expected, "unexpected error log count for {s:?}");
    };
    f("", &[], None, 0);
    f(" ", &[], None, 0);
    f("	", &[], None, 0);
    f("\t  \r", &[], None, 0);
    f(
        r#"		  

  # foobar"#,
        &[],
        None,
        0,
    );
    f("#foobar", &[], None, 0);
    f("#TYPE foobar gauge", &[], None, 0);
    f("#HELP foobar It's a test metric.", &[], None, 0);
    f("## HELP foobar It's a test metric.", &[], None, 0);
    f("## TYPE foobar gauge", &[], None, 0);
    f("# TEST foobar counter", &[], None, 0);
    f("#  TYPE foobar gauge", &[], None, 0);
    f("# TYPE ", &[], None, 1);
    f("# HELP ", &[], None, 1);
    f("# TYPE cassandra_token_ownership_ratio", &[], None, 1);
    f(
        "# TYPE cassandra_token_ownership_ratio badType",
        &[md("cassandra_token_ownership_ratio", MetricType::UNKNOWN, "This is a test metric.")],
        Some(&[]),
        1,
    );
}

#[test]
fn parse_metadata_line_success() {
    let f = |s: &str, dst: &[Metadata<'static>], want: &[Metadata<'static>]| {
        let mut scratch = Vec::new();
        let mut arena = Arena::new(&mut scratch, s.len());
        let mut mms = dst.to_vec();
        unmarshal_metadata(&mut mms, s.as_bytes(), &mut arena, None);
        assert_eq!(mms, want, "{s:?}");
    };
    f("", &[], &[]);
    f("\r", &[], &[]);
    f(
        r#"

"#,
        &[],
        &[],
    );
    f("\n\r\n", &[], &[]);
    f("\t  \t\n\r\n#foobar\n  # baz", &[], &[]);
    f("# HELP cassandra_token_ownership_ratio", &[], &[]);
    f(
        "# TYPE cassandra_token_ownership_ratio counter",
        &[md("cassandra_token_ownership_ratio", MetricType::UNKNOWN, "The ratio of Cassandra token ownership.")],
        &[md("cassandra_token_ownership_ratio", MetricType::COUNTER, "The ratio of Cassandra token ownership.")],
    );
    f("# TYPE dovecot_build info", &[], &[md("dovecot_build", MetricType::INFO, "")]);
    f(
        "# TYPE request_duration_seconds gaugehistogram",
        &[],
        &[md("request_duration_seconds", MetricType::GAUGE_HISTOGRAM, "")],
    );
    f("# TYPE http_request_stateset stateset", &[], &[md("http_request_stateset", MetricType::STATESET, "")]);
    f("# TYPE some_metric unknown", &[], &[md("some_metric", MetricType::UNKNOWN, "")]);
    f(
        "# TYPE cassandra_token_ownership_ratio counter",
        &[md("cassandra_token_ownership_ratio", MetricType::GAUGE, "")],
        &[md("cassandra_token_ownership_ratio", MetricType::COUNTER, "")],
    );
    f(
        r#"  # HELP cassandra_token_ownership_ratio The ratio\\ of Cassandra token ownership."#,
        &[md("foo", MetricType::UNKNOWN, "This is a test metric.")],
        &[
            md("foo", MetricType::UNKNOWN, "This is a test metric."),
            md("cassandra_token_ownership_ratio", MetricType::UNKNOWN, r#"The ratio\ of Cassandra token ownership."#),
        ],
    );
}

#[test]
fn unmarshal_with_metadata() {
    let f = |s: &str, want: &[OwnedRow], metadata_expected: &[Metadata<'static>]| {
        let mut scratch = Vec::new();
        let mut mds = Vec::new();
        let mut rows = Rows::default();
        rows.unmarshal_with_metadata(&mut mds, s.as_bytes(), &mut scratch, None);
        assert_eq!(owned(&rows), want, "{s:?}");
        assert_eq!(mds, metadata_expected, "{s:?}");
    };
    f("", &[], &[]);
    f("\r", &[], &[]);
    f(
        r#"

"#,
        &[],
        &[],
    );
    f("\n\r\n", &[], &[]);
    f("\t  \t\n\r\n#foobar\n  # baz", &[], &[]);
    f("foobar 78.9", &[row("foobar", &[], 78.9, 0)], &[]);
    f(
        r#"foobar 123.456 789
"#,
        &[row("foobar", &[], 123.456, 789000)],
        &[],
    );
    f(
        r#"foobar{} 123.456 789.4354
"#,
        &[row("foobar", &[], 123.456, 789435)],
        &[],
    );
    f(
        r#"#                                    _                                            _
#   ___ __ _ ___ ___  __ _ _ __   __| |_ __ __ _        _____  ___ __   ___  _ __| |_ ___ _ __
#  / __/ _` / __/ __|/ _` | '_ \ / _` | '__/ _` |_____ / _ \ \/ / '_ \ / _ \| '__| __/ _ \ '__|

# | (_| (_| \__ \__ \ (_| | | | | (_| | | | (_| |_____|  __/>  <| |_) | (_) | |  | ||  __/ |
#  \___\__,_|___/___/\__,_|_| |_|\__,_|_|  \__,_|      \___/_/\_\ .__/ \___/|_|   \__\___|_|
#                                                               |_|
#
# TYPE cassandra_token_ownership_ratio gauge
# HELP cassandra_token_ownership_ratio The ratio of Cassandra token ownership.
cassandra_token_ownership_ratio 78.9
"#,
        &[row("cassandra_token_ownership_ratio", &[], 78.9, 0)],
        &[md("cassandra_token_ownership_ratio", MetricType::GAUGE, "The ratio of Cassandra token ownership.")],
    );
    f(r##"foo{bar="#1 az"} 24"##, &[row("foo", &[("bar", "#1 az")], 24.0, 0)], &[]);
    f(r##"foo{bar#2="#1 az"} 24 456"##, &[row("foo", &[("bar#2", "#1 az")], 24.0, 456000)], &[]);
    f(
        r##"foo#qw{bar#2="#1 az"} 24 456 # foobar {baz="x"}"##,
        &[row("foo#qw", &[("bar#2", "#1 az")], 24.0, 456000)],
        &[],
    );
    f(
        r#"mssql_sql_server_active_transactions_sec{loginname="domain\somelogin",env="develop"} 56"#,
        &[row(
            "mssql_sql_server_active_transactions_sec",
            &[("loginname", r#"domain\somelogin"#), ("env", "develop")],
            56.0,
            0,
        )],
        &[],
    );
    f(
        r##"foo_bucket{le="10",a="#b"} 17 # {trace_id="oHg5SJ#YRHA0"} 9.8 1520879607.789
	   abc 123 456 # foobar
	   foo   344#bar"##,
        &[
            row("foo_bucket", &[("le", "10"), ("a", "#b")], 17.0, 0),
            row("abc", &[], 123.0, 456000),
            row("foo", &[], 344.0, 0),
        ],
        &[],
    );
    f(
        r#"
		foo Infinity
		bar +Infinity
		baz -infinity
		aaa +inf
		bbb -INF
		ccc INF
	"#,
        &[
            row("foo", &[], f64::INFINITY, 0),
            row("bar", &[], f64::INFINITY, 0),
            row("baz", &[], -f64::INFINITY, 0),
            row("aaa", &[], f64::INFINITY, 0),
            row("bbb", &[], -f64::INFINITY, 0),
            row("ccc", &[], f64::INFINITY, 0),
        ],
        &[],
    );
    f("aaa 1123 429496729600", &[row("aaa", &[], 1123.0, 429496729600)], &[]);
    f("aaa 1123 42949.567", &[row("aaa", &[], 1123.0, 42949567)], &[]);
    f(r#"foo{bar="baz"} 1 2"#, &[row("foo", &[("bar", "baz")], 1.0, 2000)], &[]);
    f(r#"foo{"bar"="baz"} 1 2"#, &[row("foo", &[("bar", "baz")], 1.0, 2000)], &[]);
    f(r#"{"foo", "bar"="baz"} 1 2"#, &[row("foo", &[("bar", "baz")], 1.0, 2000)], &[]);
    f(r#"{"foo", "bar"="baf\"y"} 1 2"#, &[row("foo", &[("bar", r#"baf"y"#)], 1.0, 2000)], &[]);
    f(r#"{bar="baz", "foo"} 1 2"#, &[row("foo", &[("bar", "baz")], 1.0, 2000)], &[]);
    f(r#"{"foo"} 1 2"#, &[row("foo", &[], 1.0, 2000)], &[]);
    f(r#"{"温度{房间"} 1 2"#, &[row("温度{房间", &[], 1.0, 2000)], &[]);
    f(r#"{"foo", "温度{房间=\"水电费"="baz"} 1 2"#, &[row("foo", &[(r#"温度{房间="水电费"#, "baz")], 1.0, 2000)], &[]);
    f(r#"foo{bar="b\"a\\z"} -1.2"#, &[row("foo", &[("bar", r#"b"a\z"#)], -1.2, 0)], &[]);
    f(
        r#"foo {bar="baz",aa="",x="y",="z"} 1 2"#,
        &[row("foo", &[("bar", "baz"), ("aa", ""), ("x", "y")], 1.0, 2000)],
        &[],
    );
    f(r#"foo{bar="baz",} 1 2"#, &[row("foo", &[("bar", "baz")], 1.0, 2000)], &[]);
    f(
        r#"# foo
 # bar ba zzz
foo 0.3 2
aaa 3
bar.baz 0.34 43
"#,
        &[row("foo", &[], 0.3, 2000), row("aaa", &[], 3.0, 0), row("bar.baz", &[], 0.34, 43000)],
        &[],
    );
    f(
        r#"	 foo	 {  } 0.3	 2
aaa
  bar.baz 0.34 43
"#,
        &[row("foo", &[], 0.3, 2000), row("bar.baz", &[], 0.34, 43000)],
        &[],
    );
    f(
        r#"vm_accounting	{   name="vminsertRows", accountID = "1" , projectID=	"1"   } 277779100"#,
        &[row("vm_accounting", &[("name", "vminsertRows"), ("accountID", "1"), ("projectID", "1")], 277779100.0, 0)],
        &[],
    );
}

type OwnedRow = (Vec<u8>, Vec<(Vec<u8>, Vec<u8>)>, u64, i64);

fn row(metric: &str, tags: &[(&str, &str)], value: f64, timestamp: i64) -> OwnedRow {
    let b = |s: &str| s.as_bytes().to_vec();
    (b(metric), tags.iter().map(|&(k, v)| (b(k), b(v))).collect(), value.to_bits(), timestamp)
}

fn owned(rows: &Rows) -> Vec<OwnedRow> {
    rows.iter()
        .map(|r| {
            let tags = r.tags.iter().map(|t| (t.key.to_vec(), t.value.to_vec())).collect();
            // All NaNs compare equal.
            let value = if r.value.is_nan() { f64::NAN } else { r.value };
            (r.metric.to_vec(), tags, value.to_bits(), r.timestamp)
        })
        .collect()
}

fn md(metric: &'static str, metric_type: MetricType, help: &'static str) -> Metadata<'static> {
    Metadata { metric: metric.as_bytes(), metric_type, help: Cow::Borrowed(help.as_bytes()) }
}
