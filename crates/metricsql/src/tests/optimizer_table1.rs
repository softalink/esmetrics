//! Table rows generated from `optimizer_test.go` of the Go module.
use super::checks::{check_get_common_label_filters, check_optimize, check_pushdown_binary_op_filters};

#[test]
fn pushdown_binary_op_filters() {
    let f = check_pushdown_binary_op_filters;
    f("foo", "{}", "foo");
    f("foo", r#"{a="b"}"#, r#"foo{a="b"}"#);
    f(r#"foo + bar{x="y"}"#, r#"{c="d",a="b"}"#, r#"foo{a="b",c="d"} + bar{a="b",c="d",x="y"}"#);
    f("sum(x)", r#"{a="b"}"#, "sum(x)");
    f("foo or bar", r#"{a="b"}"#, r#"foo{a="b"} or bar{a="b"}"#);
    f("foo or on(x) bar", r#"{a="b"}"#, "foo or on(x) bar");
    f("foo == on(x) group_LEft bar", r#"{a="b"}"#, "foo == on(x) group_left() bar");
    f(
        r#"foo{x="y"} > ignoRIng(x) group_left(abc) bar"#,
        r#"{a="b"}"#,
        r#"foo{a="b",x="y"} > ignoring(x) group_left(abc) bar{a="b"}"#,
    );
    f(
        r#"foo{x="y"} >bool ignoring(x) group_right(abc,def) bar"#,
        r#"{a="b"}"#,
        r#"foo{a="b",x="y"} >bool ignoring(x) group_right(abc,def) bar{a="b"}"#,
    );
    f("foo * ignoring(x) bar", r#"{a="b"}"#, r#"foo{a="b"} * ignoring(x) bar{a="b"}"#);
    f(
        r#"foo{f1!~"x"} UNLEss bar{f2=~"y.+"}"#,
        r#"{a="b",x=~"y"}"#,
        r#"foo{a="b",f1!~"x",x=~"y"} unless bar{a="b",f2=~"y.+",x=~"y"}"#,
    );
    f("a / sum(x)", r#"{a="b",c=~"foo|bar"}"#, r#"a{a="b",c=~"foo|bar"} / sum(x)"#);
    f(
        r#"round(rate(x[5m] offset -1h)) + 123 / {a="b"}"#,
        r#"{x!="y"}"#,
        r#"round(rate(x{x!="y"}[5m] offset -1h)) + (123 / {a="b",x!="y"})"#,
    );
    f("scalar(foo)+bar", r#"{a="b"}"#, r#"scalar(foo) + bar{a="b"}"#);
    f("vector(foo)", r#"{a="b"}"#, r#"vector(foo{a="b"})"#);
    f(r#"{a="b"} + on() group_left() {c="d"}"#, r#"{a="b"}"#, r#"{a="b"} + on() group_left() {c="d"}"#);
    f(r#"foo{a="b" or c="d" or x="y",q="w"}"#, r#"{x="y"}"#, r#"foo{a="b",x="y" or c="d",x="y" or q="w",x="y"}"#);
    f(r#"{a="b" or x="y",q="w"} + bar"#, r#"{x="y"}"#, r#"{a="b",x="y" or q="w",x="y"} + bar{x="y"}"#);
    f(
        r#"label_set(foo, "a", "b") + bar{baz="a"}"#,
        r#"{x="y"}"#,
        r#"label_set(foo{x="y"}, "a", "b") + bar{baz="a",x="y"}"#,
    );
    f(
        r#"label_set(foo, "a", "b", "x", "aa") + bar{baz="a"}"#,
        r#"{x="y"}"#,
        r#"label_set(foo, "a", "b", "x", "aa") + bar{baz="a",x="y"}"#,
    );
    f(
        r#"label_set(label_set(foo, "a", "b"), "c", "d") + bar"#,
        r#"{x="y"}"#,
        r#"label_set(label_set(foo{x="y"}, "a", "b"), "c", "d") + bar{x="y"}"#,
    );
}

#[test]
fn get_common_label_filters() {
    let f = check_get_common_label_filters;
    f("{}", "{}");
    f("foo", "{}");
    f(r#"{__name__="foo"}"#, "{}");
    f(r#"{__name__=~"bar"}"#, "{}");
    f(r#"{__name__=~"a|b",x="y"}"#, r#"{x="y"}"#);
    f(r#"foo{c!="d",a="b"}"#, r#"{c!="d",a="b"}"#);
    f("1+foo", "{}");
    f(r#"foo + bar{a="b"}"#, r#"{a="b"}"#);
    f(r#"foo + bar / baz{a="b"}"#, r#"{a="b"}"#);
    f(r#"foo{x!="y"} + bar / baz{a="b"}"#, r#"{x!="y",a="b"}"#);
    f(r#"foo{x!="y"} + bar{x=~"a|b",q!~"we|rt"} / baz{a="b"}"#, r#"{x!="y",x=~"a|b",q!~"we|rt",a="b"}"#);
    f(r#"{a="b"} + on() {c="d"}"#, "{}");
    f(r#"{a="b"} + on() group_left() {c="d"}"#, r#"{a="b"}"#);
    f(r#"{a="b"} + on(a) group_left() {c="d"}"#, r#"{a="b"}"#);
    f(r#"{a="b"} + on(c) group_left() {c="d"}"#, r#"{a="b",c="d"}"#);
    f(r#"{a="b"} + on(a,c) group_left() {c="d"}"#, r#"{a="b",c="d"}"#);
    f(r#"{a="b"} + on(d) group_left() {c="d"}"#, r#"{a="b"}"#);
    f(r#"{a="b"} + on() group_right(s) {c="d"}"#, r#"{c="d"}"#);
    f(r#"{a="b"} + On(a) groUp_right() {c="d"}"#, r#"{a="b",c="d"}"#);
    f(r#"{a="b"} + on(c) group_right() {c="d"}"#, r#"{c="d"}"#);
    f(r#"{a="b"} + on(a,c) group_right() {c="d"}"#, r#"{a="b",c="d"}"#);
    f(r#"{a="b"} + on(d) group_right() {c="d"}"#, r#"{c="d"}"#);
    f(r#"foo{a="x",instance="i"} * on(instance) group_left(*) bar"#, r#"{instance="i"}"#);
    f(r#"foo * on(instance) group_right(*) bar{a="x",instance="i"}"#, r#"{instance="i"}"#);
    f(r#"foo{a="x",p_b="old"} * on(instance) group_left(*) prefix "p_" bar"#, r#"{a="x"}"#);
    f(r#"foo * on(instance) group_right(*) prefix "p_" bar{a="x",p_b="old"}"#, r#"{a="x"}"#);
    f(r#"foo{a="x",p_a="old"} * on(instance) group_left(a) prefix "p_" bar"#, "{}");
    f(r#"foo * on(instance) group_right(a) prefix "p_" bar{a="x",p_a="old"}"#, "{}");
    f(r#"{a="b"} or {c="d"}"#, "{}");
    f(r#"{a="b",x="y"} or {x="y",c="d"}"#, r#"{x="y"}"#);
    f(r#"{a="b",x="y"} Or on() {x="y",c="d"}"#, "{}");
    f(r#"{a="b",x="y"} Or on(a) {x="y",c="d"}"#, "{}");
    f(r#"{a="b",x="y"} Or on(x) {x="y",c="d"}"#, r#"{x="y"}"#);
    f(r#"{a="b",x="y"} Or oN(x,y) {x="y",c="d"}"#, r#"{x="y"}"#);
    f(r#"{a="b",x="y"} Or on(y) {x="y",c="d"}"#, "{}");
    f(r#"(foo{a="b"} + bar{c="d"}) or (baz{x="y"} <= x{a="b"})"#, r#"{a="b"}"#);
    f(r#"{a="b"} unless {c="d"}"#, r#"{a="b"}"#);
    f(r#"{a="b"} unless on() {c="d"}"#, "{}");
    f(r#"{a="b"} unLess on(a) {c="d"}"#, r#"{a="b"}"#);
    f(r#"{a="b"} unLEss on(c) {c="d"}"#, "{}");
    f(r#"{a="b"} unless on(a,c) {c="d"}"#, r#"{a="b"}"#);
    f(r#"{a="b"} Unless on(x) {c="d"}"#, "{}");
    f(r#"foo{a="x",b="y"} * on(instance) group_left(a) bar"#, r#"{b="y"}"#);
    f(r#"foo * on(instance) group_right(a) bar{a="x",b="y"}"#, r#"{b="y"}"#);
    f(r#"{a="b" or c="d",a="b"}"#, r#"{a="b"}"#);
    f(r#"{a="b",c="d" or c="d",a="b"}"#, r#"{c="d",a="b"}"#);
    f(r#"foo{x="y",a="b",c="d" or c="d",a="b"}"#, r#"{c="d",a="b"}"#);
}

pub(super) fn optimize_part1() {
    let f = check_optimize;
    f("foo", "foo");
    f("1 + (on)", "1 + (on)");
    f(r#"{a="b"} + (group_left)"#, r#"{a="b"} + (group_left{a="b"})"#);
    f(r#"bool{a="b"} + (ignoring{c="d"})"#, r#"bool{a="b",c="d"} + (ignoring{a="b",c="d"})"#);
    f("a + b", "a + b");
    f(r#"foo{label1="value1"} == bar"#, r#"foo{label1="value1"} == bar{label1="value1"}"#);
    f(
        r#"foo{label1="value1"} == bar{label2="value2"}"#,
        r#"foo{label1="value1",label2="value2"} == bar{label1="value1",label2="value2"}"#,
    );
    f(r#"foo + bar{b=~"a.*", a!="ss"}"#, r#"foo{a!="ss",b=~"a.*"} + bar{a!="ss",b=~"a.*"}"#);
    f(r#"foo{bar="1"} / 234"#, r#"foo{bar="1"} / 234"#);
    f(r#"foo{bar="1"} / foo{bar="1"}"#, r#"foo{bar="1"} / foo{bar="1"}"#);
    f(r#"123 + foo{bar!~"xx"}"#, r#"123 + foo{bar!~"xx"}"#);
    f(r#"foo or bar{x="y"}"#, r#"foo or bar{x="y"}"#);
    f(r#"foo{x="y"} * on() baz{a="b"}"#, r#"foo{x="y"} * on() baz{a="b"}"#);
    f(r#"foo{x="y"} * on(a) baz{a="b"}"#, r#"foo{a="b",x="y"} * on(a) baz{a="b"}"#);
    f(r#"foo{x="y"} * on(bar) baz{a="b"}"#, r#"foo{x="y"} * on(bar) baz{a="b"}"#);
    f(r#"foo{x="y"} * on(x,a,bar) baz{a="b"}"#, r#"foo{a="b",x="y"} * on(x,a,bar) baz{a="b",x="y"}"#);
    f(r#"foo{x="y"} * ignoring() baz{a="b"}"#, r#"foo{a="b",x="y"} * ignoring() baz{a="b",x="y"}"#);
    f(r#"foo{x="y"} * ignoring(a) baz{a="b"}"#, r#"foo{x="y"} * ignoring(a) baz{a="b",x="y"}"#);
    f(r#"foo{x="y"} * ignoring(bar) baz{a="b"}"#, r#"foo{a="b",x="y"} * ignoring(bar) baz{a="b",x="y"}"#);
    f(r#"foo{x="y"} * ignoring(x,a,bar) baz{a="b"}"#, r#"foo{x="y"} * ignoring(x,a,bar) baz{a="b"}"#);
    f(
        r#"foo{x="y"} * ignoring() group_left(foo,bar) baz{a="b"}"#,
        r#"foo{a="b",x="y"} * ignoring() group_left(foo,bar) baz{a="b",x="y"}"#,
    );
    f(r#"foo{x="y"} * on(a) group_left baz{a="b"}"#, r#"foo{a="b",x="y"} * on(a) group_left() baz{a="b"}"#);
    f(r#"foo{x="y"} * on(a) group_right(x, y) baz{a="b"}"#, r#"foo{a="b",x="y"} * on(a) group_right(x,y) baz{a="b"}"#);
    f(
        r#"histogram_quantile(foo, bar{baz=~"sdf"} + aa{baz=~"axx", aa="b"})"#,
        r#"histogram_quantile(foo, bar{aa="b",baz=~"axx",baz=~"sdf"} + aa{aa="b",baz=~"axx",baz=~"sdf"})"#,
    );
    f(
        r#"sum(foo, bar{baz=~"sdf"} + aa{baz=~"axx", aa="b"})"#,
        r#"sum(foo, bar{aa="b",baz=~"axx",baz=~"sdf"} + aa{aa="b",baz=~"axx",baz=~"sdf"})"#,
    );
    f(r#"foo AND bar{baz="aa"}"#, r#"foo{baz="aa"} and bar{baz="aa"}"#);
    f(r#"{x="y",__name__="a"} + {a="b"}"#, r#"a{a="b",x="y"} + {a="b",x="y"}"#);
    f(r#"{x="y",__name__=~"a|b"} + {a="b"}"#, r#"{__name__=~"a|b",a="b",x="y"} + {a="b",x="y"}"#);
    f(r#"a{x="y",__name__=~"a|b"} + {a="b"}"#, r#"a{__name__=~"a|b",a="b",x="y"} + {a="b",x="y"}"#);
    f(r#"{a="b"} + ({c="d"} * on() group_left() {e="f"})"#, r#"{a="b",c="d"} + ({c="d"} * on() group_left() {e="f"})"#);
    f(
        r#"{a="b"} + ({c="d"} * on(a) group_left() {e="f"})"#,
        r#"{a="b",c="d"} + ({a="b",c="d"} * on(a) group_left() {a="b",e="f"})"#,
    );
    f(
        r#"{a="b"} + ({c="d"} * on(c) group_left() {e="f"})"#,
        r#"{a="b",c="d"} + ({c="d"} * on(c) group_left() {c="d",e="f"})"#,
    );
    f(
        r#"{a="b"} + ({c="d"} * on(e) group_left() {e="f"})"#,
        r#"{a="b",c="d",e="f"} + ({c="d",e="f"} * on(e) group_left() {e="f"})"#,
    );
    f(
        r#"{a="b"} + ({c="d"} * on(x) group_left() {e="f"})"#,
        r#"{a="b",c="d"} + ({c="d"} * on(x) group_left() {e="f"})"#,
    );
    f(
        r#"(foo * on(instance) group_right(a) bar{a="x"}) and on(a) baz"#,
        r#"(foo * on(instance) group_right(a) bar{a="x"}) and on(a) baz"#,
    );
    f(
        r#"(foo{a="x"} * on(instance) group_left(a) bar) and on(a) baz"#,
        r#"(foo{a="x"} * on(instance) group_left(a) bar) and on(a) baz"#,
    );
    f(
        r#"(foo{a="x"} * on(instance) group_left(*) bar) and on(a) baz"#,
        r#"(foo{a="x"} * on(instance) group_left(*) bar) and on(a) baz"#,
    );
    f(
        r#"(foo * on(instance) group_right(*) bar{a="x"}) and on(a) baz"#,
        r#"(foo * on(instance) group_right(*) bar{a="x"}) and on(a) baz"#,
    );
    f(
        r#"{a="b"} + ({c="d"} * on() group_right() {e="f"})"#,
        r#"{a="b",e="f"} + ({c="d"} * on() group_right() {e="f"})"#,
    );
    f(
        r#"{a="b"} + ({c="d"} * on(a) group_right() {e="f"})"#,
        r#"{a="b",e="f"} + ({a="b",c="d"} * on(a) group_right() {a="b",e="f"})"#,
    );
    f(
        r#"{a="b"} + ({c="d"} * on(c) group_right() {e="f"})"#,
        r#"{a="b",c="d",e="f"} + ({c="d"} * on(c) group_right() {c="d",e="f"})"#,
    );
    f(
        r#"{a="b"} + ({c="d"} * on(e) group_right() {e="f"})"#,
        r#"{a="b",e="f"} + ({c="d",e="f"} * on(e) group_right() {e="f"})"#,
    );
    f(
        r#"{a="b"} + ({c="d"} * on(x) group_right() {e="f"})"#,
        r#"{a="b",e="f"} + ({c="d"} * on(x) group_right() {e="f"})"#,
    );
    f(
        r#"{a="b" or c="d"} + ({c="d"} * on(x) group_right() {e="f"})"#,
        r#"{a="b",e="f" or c="d",e="f"} + ({c="d"} * on(x) group_right() {e="f"})"#,
    );
    f(r#"a + on(x) group_left(*) (prefix{x="a"})"#, r#"a{x="a"} + on(x) group_left(*) (prefix{x="a"})"#);
    f(
        r#"a + on(x) group_right(*) prefix "foo_" b{x="a"}"#,
        r#"a{x="a"} + on(x) group_right(*) prefix "foo_" b{x="a"}"#,
    );
    f(
        r#"a{x="a"} + on(x) group_right(*) prefix "foo_" prefix"#,
        r#"a{x="a"} + on(x) group_right(*) prefix "foo_" (prefix{x="a"})"#,
    );
    f(r#"foo{a="a"} ifnot foo{b="b"}"#, r#"foo{a="a"} ifnot foo{a="a",b="b"}"#);
    f(r#"foo + bar{a="b"}"#, r#"foo{a="b"} + bar{a="b"}"#);
    f(r#"foo + fill(0) bar{a="b"}"#, r#"foo + fill(0) bar{a="b"}"#);
    f(r#"foo + fill_left(0) bar{a="b"}"#, r#"foo{a="b"} + fill_left(0) bar{a="b"}"#);
    f(r#"foo{a="b"} + fill_right(0) bar"#, r#"foo{a="b"} + fill_right(0) bar{a="b"}"#);
    f(r#"foo{x="y"} + fill_left(0) bar{a="b"}"#, r#"foo{a="b",x="y"} + fill_left(0) bar{a="b"}"#);
    f(r#"foo{x="y"} + fill_right(0) bar{a="b"}"#, r#"foo{x="y"} + fill_right(0) bar{a="b",x="y"}"#);
    f(r#"foo + fill_left(0) fill_right(1) bar{a="b"}"#, r#"foo + fill_left(0) fill_right(1) bar{a="b"}"#);
    f(
        r#"(foo + bar{a="b"}) + fill_left(0) fill_right(1) baz"#,
        r#"(foo{a="b"} + bar{a="b"}) + fill_left(0) fill_right(1) baz"#,
    );
    f(
        r#"foo + fill_left(0) fill_right(1) (bar + baz{a="b"})"#,
        r#"foo + fill_left(0) fill_right(1) (bar{a="b"} + baz{a="b"})"#,
    );
    f(r#"foo + fill_left(0) (bar + baz{a="b"})"#, r#"foo{a="b"} + fill_left(0) (bar{a="b"} + baz{a="b"})"#);
    f(r#"foo{a="b"} or bar{x="y"}"#, r#"foo{a="b"} or bar{x="y"}"#);
    f(
        r#"(foo{a="b"} + bar{c="d"}) or (baz{x="y"} <= x{a="b"})"#,
        r#"(foo{a="b",c="d"} + bar{a="b",c="d"}) or (baz{a="b",x="y"} <= x{a="b",x="y"})"#,
    );
    f(
        r#"(foo{a="b"} + bar{c="d"}) or on(x) (baz{x="y"} <= x{a="b"})"#,
        r#"(foo{a="b",c="d"} + bar{a="b",c="d"}) or on(x) (baz{a="b",x="y"} <= x{a="b",x="y"})"#,
    );
    f(r#"foo + (bar or baz{a="b"})"#, r#"foo + (bar or baz{a="b"})"#);
    f(r#"foo + (bar{a="b"} or baz{a="b"})"#, r#"foo{a="b"} + (bar{a="b"} or baz{a="b"})"#);
    f(r#"foo + (bar{a="b",c="d"} or baz{a="b"})"#, r#"foo{a="b"} + (bar{a="b",c="d"} or baz{a="b"})"#);
    f(r#"foo{a="b"} + (bar OR baz{x="y"})"#, r#"foo{a="b"} + (bar{a="b"} or baz{a="b",x="y"})"#);
    f(
        r#"foo{a="b"} + (bar{x="y",z="456"} OR baz{x="y",z="123"})"#,
        r#"foo{a="b",x="y"} + (bar{a="b",x="y",z="456"} or baz{a="b",x="y",z="123"})"#,
    );
    f(r#"foo{a="b"} unless bar{c="d"}"#, r#"foo{a="b"} unless bar{a="b",c="d"}"#);
    f(r#"foo{a="b"} unless on() bar{c="d"}"#, r#"foo{a="b"} unless on() bar{c="d"}"#);
    f(r#"foo + (bar{x="y"} unless baz{a="b"})"#, r#"foo{x="y"} + (bar{x="y"} unless baz{a="b",x="y"})"#);
    f(r#"foo + (bar{x="y"} unless on() baz{a="b"})"#, r#"foo + (bar{x="y"} unless on() baz{a="b"})"#);
    f(r#"foo{a="b"} + (bar UNLESS baz{x="y"})"#, r#"foo{a="b"} + (bar{a="b"} unless baz{a="b",x="y"})"#);
    f(r#"foo{a="b"} + (bar{x="y"} unLESS baz)"#, r#"foo{a="b",x="y"} + (bar{a="b",x="y"} unless baz{a="b",x="y"})"#);
    f(r#"sum(foo{bar="baz"}) / a{b="c"}"#, r#"sum(foo{bar="baz"}) / a{b="c"}"#);
    f(r#"sum(foo{bar="baz"}) by () / a{b="c"}"#, r#"sum(foo{bar="baz"}) by() / a{b="c"}"#);
    f(r#"sum(foo{bar="baz"}) by (bar) / a{b="c"}"#, r#"sum(foo{bar="baz"}) by(bar) / a{b="c",bar="baz"}"#);
    f(r#"sum(foo{bar="baz"}) by (b) / a{b="c"}"#, r#"sum(foo{b="c",bar="baz"}) by(b) / a{b="c"}"#);
    f(r#"sum(foo{bar="baz"}) by (x) / a{b="c"}"#, r#"sum(foo{bar="baz"}) by(x) / a{b="c"}"#);
    f(r#"sum(foo{bar="baz"}) by (bar,b) / a{b="c"}"#, r#"sum(foo{b="c",bar="baz"}) by(bar,b) / a{b="c",bar="baz"}"#);
    f(r#"sum(foo{bar="baz"}) without () / a{b="c"}"#, r#"sum(foo{b="c",bar="baz"}) without() / a{b="c",bar="baz"}"#);
    f(r#"sum(foo{bar="baz"}) without (bar) / a{b="c"}"#, r#"sum(foo{b="c",bar="baz"}) without(bar) / a{b="c"}"#);
    f(r#"sum(foo{bar="baz"}) without (b) / a{b="c"}"#, r#"sum(foo{bar="baz"}) without(b) / a{b="c",bar="baz"}"#);
    f(r#"sum(foo{bar="baz"}) without (x) / a{b="c"}"#, r#"sum(foo{b="c",bar="baz"}) without(x) / a{b="c",bar="baz"}"#);
    f(r#"sum(foo{bar="baz"}) without (bar,b) / a{b="c"}"#, r#"sum(foo{bar="baz"}) without(bar,b) / a{b="c"}"#);
    f(r#"sum(foo, bar) by (a) + baz{a="b"}"#, r#"sum(foo{a="b"}, bar{a="b"}) by(a) + baz{a="b"}"#);
    f(r#"topk(3, foo) by (baz,x) + bar{baz="a"}"#, r#"topk(3, foo{baz="a"}) by(baz,x) + bar{baz="a"}"#);
    f(r#"topk(a, foo) without (x,y) + bar{baz="a"}"#, r#"topk(a, foo{baz="a"}) without(x,y) + bar{baz="a"}"#);
    f(
        r#"a{b="c"} + quantiles("foo", 0.1, 0.2, bar{x="y"}) by (b, x, y)"#,
        r#"a{b="c",x="y"} + quantiles("foo", 0.1, 0.2, bar{b="c",x="y"}) by(b,x,y)"#,
    );
    f(
        r#"sum(
				avg(foo{bar="one"}) by (bar),
				avg(foo{bar="two"}[1i]) by (bar)
			) by(bar)
			+ avg(foo{bar="three"}) by(bar)"#,
        r#"sum(avg(foo{bar="one",bar="three"}) by(bar), avg(foo{bar="three",bar="two"}[1i]) by(bar)) by(bar) + avg(foo{bar="three"}) by(bar)"#,
    );
    f(
        r#"sum(
				foo{bar="one"},
				avg(foo{bar="two"}[1i]) by (bar)
			) by(bar)
			+ avg(foo{bar="three"}) by(bar)"#,
        r#"sum(foo{bar="one",bar="three"}, avg(foo{bar="three",bar="two"}[1i]) by(bar)) by(bar) + avg(foo{bar="three"}) by(bar)"#,
    );
    f(
        r#"any(a{bar="x"}, b{bar="x",z="a"}) by (bar) + q{w="a"}"#,
        r#"any(a{bar="x"}, b{bar="x",z="a"}) by(bar) + q{bar="x",w="a"}"#,
    );
    f(
        r#"count_values("foo", bar{a="b",c="d"}) by (a,x,y) + baz{foo="c",x="q",z="r"}"#,
        r#"count_values("foo", bar{a="b",c="d",x="q"}) by(a,x,y) + baz{a="b",foo="c",x="q",z="r"}"#,
    );
    f(
        r#"count_values("foo", bar{a="b",c="d"}) by (a) + baz{foo="c",x="q",z="r"}"#,
        r#"count_values("foo", bar{a="b",c="d"}) by(a) + baz{a="b",foo="c",x="q",z="r"}"#,
    );
    f(
        r#"count_values("foo", bar{a="b",c="d"}) + baz{foo="c",x="q",z="r"}"#,
        r#"count_values("foo", bar{a="b",c="d"}) + baz{foo="c",x="q",z="r"}"#,
    );
    f(r#"round(foo{bar="baz"}) + sqrt(a{z=~"c"})"#, r#"round(foo{bar="baz",z=~"c"}) + sqrt(a{bar="baz",z=~"c"})"#);
    f(r#"foo{bar="baz"} + SQRT(a{z=~"c"})"#, r#"foo{bar="baz",z=~"c"} + SQRT(a{bar="baz",z=~"c"})"#);
    f(r#"round({__name__="foo"}) + bar"#, "round(foo) + bar");
    f(r#"round({__name__=~"foo|bar"}) + baz"#, r#"round({__name__=~"foo|bar"}) + baz"#);
    f(r#"round({__name__=~"foo|bar",a="b"}) + baz"#, r#"round({__name__=~"foo|bar",a="b"}) + baz{a="b"}"#);
    f(r#"round({__name__=~"foo|bar",a="b"}) + sqrt(baz)"#, r#"round({__name__=~"foo|bar",a="b"}) + sqrt(baz{a="b"})"#);
    f(r#"round(foo) + {__name__="bar",x="y"}"#, r#"round(foo{x="y"}) + bar{x="y"}"#);
    f(r#"absent(foo{bar="baz"}) + sqrt(a{z=~"c"})"#, r#"absent(foo{bar="baz"}) + sqrt(a{z=~"c"})"#);
    f(r#"ABSENT(foo{bar="baz"}) + sqrt(a{z=~"c"})"#, r#"ABSENT(foo{bar="baz"}) + sqrt(a{z=~"c"})"#);
    f(r#"now() + foo{bar="baz"} + x{y="x"}"#, r#"(now() + foo{bar="baz",y="x"}) + x{bar="baz",y="x"}"#);
    f(r#"limit_offset(5, 10, {x="y"}) if {a="b"}"#, r#"limit_offset(5, 10, {a="b",x="y"}) if {a="b",x="y"}"#);
    f(r#"buckets_limit(aa, {x="y"}) if {a="b"}"#, r#"buckets_limit(aa, {a="b",x="y"}) if {a="b",x="y"}"#);
    f(
        r#"histogram_quantiles("q", 0.1, 0.9, {x="y"}) - {a="b"}"#,
        r#"histogram_quantiles("q", 0.1, 0.9, {a="b",x="y"}) - {a="b",x="y"}"#,
    );
    f(
        r#"histogram_quantiles("q", 0.1, 0.9, sum(rate({x="y"}[5m])) by (le)) - {a="b"}"#,
        r#"histogram_quantiles("q", 0.1, 0.9, sum(rate({x="y"}[5m])) by(le)) - {a="b"}"#,
    );
    f(
        r#"histogram_quantiles("q", 0.1, 0.9, sum(rate({x="y"}[5m])) by (le,x)) - {a="b"}"#,
        r#"histogram_quantiles("q", 0.1, 0.9, sum(rate({x="y"}[5m])) by(le,x)) - {a="b",x="y"}"#,
    );
    f(
        r#"histogram_quantiles("q", 0.1, 0.9, sum(rate({x="y"}[5m])) by (le,x,a)) - {a="b"}"#,
        r#"histogram_quantiles("q", 0.1, 0.9, sum(rate({a="b",x="y"}[5m])) by(le,x,a)) - {a="b",x="y"}"#,
    );
    f(r#"vector(foo) + bar{a="b"}"#, r#"vector(foo{a="b"}) + bar{a="b"}"#);
    f(r#"vector(foo{x="y"} + a) + bar{a="b"}"#, r#"vector(foo{a="b",x="y"} + a{a="b",x="y"}) + bar{a="b",x="y"}"#);
    f(
        r#"labels_equal(foo{x="y"}, "a", "b") + label_match(bar{q="w"}, "foo", "bar")"#,
        r#"labels_equal(foo{q="w",x="y"}, "a", "b") + label_match(bar{q="w",x="y"}, "foo", "bar")"#,
    );
    f(r#"label_set(foo, "__name__", "bar") + x"#, r#"label_set(foo, "__name__", "bar") + x"#);
    f(
        r#"label_set(foo{bar="baz"}, "xx", "y") + a{x="y"}"#,
        r#"label_set(foo{bar="baz",x="y"}, "xx", "y") + a{bar="baz",x="y",xx="y"}"#,
    );
    f(
        r#"label_set(foo{x="y"}, "q", "b", "x", "qwe") + label_set(bar{q="w"}, "x", "a", "q", "w")"#,
        r#"label_set(foo{x="y"}, "q", "b", "x", "qwe") + label_set(bar{q="w"}, "x", "a", "q", "w")"#,
    );
    f(r#"label_set(foo{a="b"}, "a", "qwe") + bar{a="x"}"#, r#"label_set(foo{a="b"}, "a", "qwe") + bar{a="qwe",a="x"}"#);
    f(r#"alias(foo, "bar") + abc"#, r#"label_set(foo, "__name__", "bar") + abc"#);
    f(r#"alias(foo, "bar") + abc{d="e"}"#, r#"label_set(foo{d="e"}, "__name__", "bar") + abc{d="e"}"#);
    f(
        r#"alias(foo{x="y"}, "bar") + abc{d="e"}"#,
        r#"label_set(foo{d="e",x="y"}, "__name__", "bar") + abc{d="e",x="y"}"#,
    );
    f(
        r#"label_replace(foo, "a", "b", "c", "d") + bar{x="y"}"#,
        r#"label_replace(foo{x="y"}, "a", "b", "c", "d") + bar{x="y"}"#,
    );
    f(
        r#"label_replace(foo, "a", "b", "c", "d") + bar{a="y"}"#,
        r#"label_replace(foo, "a", "b", "c", "d") + bar{a="y"}"#,
    );
}
