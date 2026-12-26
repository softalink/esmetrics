// Generated from lib/promrelabel/if_expression_test.go.
use super::*;
use crate::promutil::Labels;

#[test]
fn if_expression_parse_failure() {
    let f = |s: &str| {
        assert!(IfExpression::parse(s).is_err(), "{s}");
    };
    f("{");
    f("{foo");
    f("foo{");
    f(r#"foo{bar="a" or}"#);
}

#[test]
fn if_expression_parse_success() {
    let f = |s: &str| {
        IfExpression::parse(s).unwrap();
    };
    f("foo");
    f(r#"{foo="bar"}"#);
    f(r#"foo{bar=~"baz", x!="y"}"#);
    f(r#"{a="b" or c="d",e="x"}"#);
    f(r#"foo{
  bar="a",x="y" or
  x="a",a="b" or
  a="x"
}"#);
}

#[test]
fn if_expression_marshal_unmarshal_json() {
    let f = |s: &str, want: &str| {
        let data = IfExpression::parse(s).unwrap().to_json();
        assert_eq!(data, want);
        assert_eq!(IfExpression::from_json(data.as_bytes()).unwrap().to_json(), want);
    };
    f("foo", r#""foo""#);
    f(r#"{foo="bar",baz=~"x.*"}"#, r#""{foo=\"bar\",baz=~\"x.*\"}""#);
    f(r#"{a="b" or c="d",x="z"}"#, r#""{a=\"b\" or c=\"d\",x=\"z\"}""#);
}

#[test]
fn if_expression_unmarshal_failure() {
    let f = |s: &str| {
        assert!(IfExpression::from_yaml(s.as_bytes()).is_err(), "{s}");
    };
    f("{");
    f("{x:y}");
    f("[1]");
    f(r#""{""#);
    f("'{'");
    f("foo{bar");
    f("foo{bar}");
    f("foo{bar=");
    f(r#"foo{bar=""#);
    f("foo{bar='");
    f(r#"foo{bar=~"("}"#);
    f(r#"foo{bar!~"("}"#);
    f("foo{bar==aaa}");
    f(r#"foo{bar=="b"}"#);
    f("'foo+bar'");
    f(r#"'foo{bar=~"a[b"}'"#);
}

#[test]
fn if_expression_unmarshal_success() {
    let f = |s: &str| {
        let ie = IfExpression::from_yaml(s.as_bytes()).unwrap();
        assert_eq!(ie.to_yaml().trim(), s);
    };
    f("'{}'");
    f("foo");
    f(r#"foo{bar="baz"}"#);
    f(r#"'{a="b", c!="d", e=~"g", h!~"d"}'"#);
    f(r#"foo{bar="zs",a=~"b|c"}"#);
    f(r#"foo{z="y" or bar="zs",a=~"b|c"}"#);
    f(r#"- foo
- bar{baz="abc"}"#);
}

#[test]
fn if_expression_string() {
    let f = |s: &str, want: &str| {
        assert_eq!(IfExpression::from_yaml(s.as_bytes()).unwrap().to_string(), want);
    };
    f("'{}'", "{}");
    f(r#"foo{bar="baz",a=~"bc.+",d!="e",g!~".*qwe"}"#, r#"foo{bar="baz",a=~"bc.+",d!="e",g!~".*qwe"}"#);
    f(
        r#"- foo
- bar{baz="abc"}"#,
        r#"foo,bar{baz="abc"}"#,
    );
}

#[test]
fn if_expression_match() {
    let f = |if_expr: &str, metric: &str| {
        let ie = IfExpression::from_yaml(if_expr.as_bytes()).unwrap();
        assert!(ie.matches(&Labels::must_from_string(metric).labels), "{if_expr} {metric}");
    };
    f("foo", "foo");
    f("foo", r#"foo{bar="baz",a="b"}"#);
    f(r#"foo{bar="a"}"#, r#"foo{bar="a"}"#);
    f(r#"foo{bar="a" or baz="x"}"#, r#"foo{bar="a"}"#);
    f(r#"foo{baz="x" or bar="a"}"#, r#"foo{bar="a"}"#);
    f(r#"foo{bar="a"}"#, r#"foo{x="y",bar="a",baz="b"}"#);
    f(r#"'{a=~"x|abc",y!="z"}'"#, r#"m{x="aa",a="abc"}"#);
    f(r#"'{a=~"x|abc",y!="z"}'"#, r#"m{x="aa",a="abc",y="qwe"}"#);
    f(r#"'{__name__="foo"}'"#, r#"foo{bar="baz"}"#);
    f(r#"'{__name__=~"foo|bar"}'"#, "bar");
    f(r#"'{__name__!=""}'"#, "foo");
    f(r#"'{__name__!=""}'"#, r#"bar{baz="aa",b="c"}"#);
    f(r#"'{__name__!~"a.+"}'"#, r#"bar{baz="aa",b="c"}"#);
    f(r#"foo{a!~"a.+"}"#, r#"foo{a="baa"}"#);
    f(r#"'{foo=""}'"#, "bar");
    f(r#"'{foo!=""}'"#, r#"aa{foo="b"}"#);
    f(r#"'{foo=~".*"}'"#, "abc");
    f(r#"'{foo=~".*"}'"#, r#"abc{foo="bar"}"#);
    f(r#"'{foo!~".+"}'"#, "abc");
    f(r#"'{foo=~"bar|"}'"#, "abc");
    f(r#"'{foo=~"bar|"}'"#, r#"abc{foo="bar"}"#);
    f(r#"'{foo!~"bar|"}'"#, r#"abc{foo="baz"}"#);
}

#[test]
fn if_expression_mismatch() {
    let f = |if_expr: &str, metric: &str| {
        let ie = IfExpression::from_yaml(if_expr.as_bytes()).unwrap();
        assert!(!ie.matches(&Labels::must_from_string(metric).labels), "{if_expr} {metric}");
    };
    f("foo", "bar");
    f("foo", r#"a{foo="bar"}"#);
    f(r#"foo{bar="a"}"#, "foo");
    f(r#"foo{bar="a" or baz="a"}"#, "foo");
    f(r#"foo{bar="a"}"#, r#"foo{bar="b"}"#);
    f(r#"foo{bar="a"}"#, r#"foo{baz="b",a="b"}"#);
    f(r#"'{a=~"x|abc",y!="z"}'"#, r#"m{x="aa",a="xabc"}"#);
    f(r#"'{a=~"x|abc",y!="z"}'"#, r#"m{x="aa",a="abc",y="z"}"#);
    f(r#"'{__name__!~".+"}'"#, "foo");
    f(r#"'{a!~"a.+"}'"#, r#"foo{a="abc"}"#);
    f(r#"'{foo=""}'"#, r#"bar{foo="aa"}"#);
    f(r#"'{foo!=""}'"#, "aa");
    f(r#"'{foo=~".+"}'"#, "abc");
    f(r#"'{foo!~".+"}'"#, r#"abc{foo="x"}"#);
    f(r#"'{foo=~"bar|"}'"#, r#"abc{foo="baz"}"#);
    f(r#"'{foo!~"bar|"}'"#, "abc");
    f(r#"'{foo!~"bar|"}'"#, r#"abc{foo="bar"}"#);
}

#[test]
fn if_expression_parse_metric_name() {
    let f = |s: &str, want: &str| {
        assert_eq!(IfExpression::parse(s).unwrap().metric_name(), want.as_bytes(), "{s}");
    };
    f("foo", "foo");
    f(r#"foo{bar="baz"}"#, "foo");
    f(r#"{__name__="foo"}"#, "foo");
    f(r#"{__name__="foo",bar="baz"}"#, "foo");
    f(r#"{bar="baz",__name__="foo"}"#, "foo");
    f("{}", "");
    f(r#"{bar="baz"}"#, "");
    f(r#"{__name__="foo" or bar="baz"}"#, "");
    f(r#"{bar="baz" or __name__="foo"}"#, "");
    f(r#"{__name__=~"foo"}"#, "");
    f(r#"{__name__!="foo"}"#, "");
    f(r#"{__name__!~"foo"}"#, "");
    f(r#"{__name__=""}"#, "");
    f(r#"{__name__="foo" or __name__="bar"}"#, "");
    f(r#"{__name__="foo" or __name__=~"bar.+"}"#, "");
    f(r#"{__name__=~"foo" or bar="baz"}"#, "");
}
