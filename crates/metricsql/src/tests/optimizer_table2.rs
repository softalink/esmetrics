//! Table rows generated from `optimizer_test.go` of the Go module.
use super::checks::check_optimize;

pub(super) fn optimize_part2() {
    let f = check_optimize;
    f(
        r#"label_replace(foo{x="qwe"}, "a", "b", "c", "d") + bar{a="y"}"#,
        r#"label_replace(foo{x="qwe"}, "a", "b", "c", "d") + bar{a="y",x="qwe"}"#,
    );
    f(
        r#"label_replace(foo{x="qwe"}, "a", "b", "c", "d") + bar{x="y"}"#,
        r#"label_replace(foo{x="qwe",x="y"}, "a", "b", "c", "d") + bar{x="qwe",x="y"}"#,
    );
    f(
        r#"label_replace(foo{aa!="qwe"}, "a", "b", "c", "d") + bar{x="y"}"#,
        r#"label_replace(foo{aa!="qwe",x="y"}, "a", "b", "c", "d") + bar{aa!="qwe",x="y"}"#,
    );
    f(r#"label_join(foo, "a", "b", "c") + bar{x="y"}"#, r#"label_join(foo{x="y"}, "a", "b", "c") + bar{x="y"}"#);
    f(r#"label_join(foo, "a", "b", "c") + bar{a="y"}"#, r#"label_join(foo, "a", "b", "c") + bar{a="y"}"#);
    f(
        r#"label_join(foo{a="qwe"}, "a", "b", "c") + bar{x="y"}"#,
        r#"label_join(foo{a="qwe",x="y"}, "a", "b", "c") + bar{x="y"}"#,
    );
    f(
        r#"label_join(foo{q="z"}, "a", "b", "c") + bar{a="y"}"#,
        r#"label_join(foo{q="z"}, "a", "b", "c") + bar{a="y",q="z"}"#,
    );
    f(
        r#"label_join(foo{q="z"}, "a", "b", "c") + bar{w="y"}"#,
        r#"label_join(foo{q="z",w="y"}, "a", "b", "c") + bar{q="z",w="y"}"#,
    );
    f(r#"label_map(foo, "a", "x", "y") + bar{x="y"}"#, r#"label_map(foo{x="y"}, "a", "x", "y") + bar{x="y"}"#);
    f(
        r#"label_map(foo{a="qwe",b="c"}, "a", "x", "y") + bar{a="rt",x="y"}"#,
        r#"label_map(foo{a="qwe",b="c",x="y"}, "a", "x", "y") + bar{a="rt",b="c",x="y"}"#,
    );
    f(r#"label_match(foo, "a", "x", "y") + bar{x="y"}"#, r#"label_match(foo{x="y"}, "a", "x", "y") + bar{x="y"}"#);
    f(
        r#"label_match(foo{a="qwe",b="c"}, "a", "x", "y") + bar{a="rt",x="y"}"#,
        r#"label_match(foo{a="qwe",b="c",x="y"}, "a", "x", "y") + bar{a="rt",b="c",x="y"}"#,
    );
    f(
        r#"label_mismatch(foo, "a", "x", "y") + bar{x="y"}"#,
        r#"label_mismatch(foo{x="y"}, "a", "x", "y") + bar{x="y"}"#,
    );
    f(
        r#"label_mismatch(foo{a="qwe",b="c"}, "a", "x", "y") + bar{a="rt",x="y"}"#,
        r#"label_mismatch(foo{a="qwe",b="c",x="y"}, "a", "x", "y") + bar{a="rt",b="c",x="y"}"#,
    );
    f(
        r#"label_transform(foo, "a", "x", "y") + bar{x="y"}"#,
        r#"label_transform(foo{x="y"}, "a", "x", "y") + bar{x="y"}"#,
    );
    f(
        r#"label_transform(foo{a="qwe",b="c"}, "a", "x", "y") + bar{a="rt",x="y"}"#,
        r#"label_transform(foo{a="qwe",b="c",x="y"}, "a", "x", "y") + bar{a="rt",b="c",x="y"}"#,
    );
    f(r#"label_copy(foo, "a", "b") + bar{x="y"}"#, r#"label_copy(foo{x="y"}, "a", "b") + bar{x="y"}"#);
    f(
        r#"label_copy(foo, "a", "b", "c", "d") + bar{a="y",b="z"}"#,
        r#"label_copy(foo{a="y"}, "a", "b", "c", "d") + bar{a="y",b="z"}"#,
    );
    f(
        r#"label_copy(foo{q="w"}, "a", "b") + bar{a="y",b="z"}"#,
        r#"label_copy(foo{a="y",q="w"}, "a", "b") + bar{a="y",b="z",q="w"}"#,
    );
    f(
        r#"label_copy(foo{b="w"}, "a", "b") + bar{a="y",b="z"}"#,
        r#"label_copy(foo{a="y",b="w"}, "a", "b") + bar{a="y",b="z"}"#,
    );
    f(r#"label_del(foo, "a", "b") + bar{x="y"}"#, r#"label_del(foo{x="y"}, "a", "b") + bar{x="y"}"#);
    f(
        r#"label_del(foo{a="q",b="w",z="d"}, "a", "b") + bar{a="y",b="z",x="y"}"#,
        r#"label_del(foo{a="q",b="w",x="y",z="d"}, "a", "b") + bar{a="y",b="z",x="y",z="d"}"#,
    );
    f(r#"label_keep(foo, "a", "b") + bar{x="y"}"#, r#"label_keep(foo, "a", "b") + bar{x="y"}"#);
    f(
        r#"label_keep(foo{a="q",c="d"}, "a", "b") + bar{x="y",b="z"}"#,
        r#"label_keep(foo{a="q",b="z",c="d"}, "a", "b") + bar{a="q",b="z",x="y"}"#,
    );
    f(r#"label_uppercase(foo, "a", "b") + bar{x="y"}"#, r#"label_uppercase(foo{x="y"}, "a", "b") + bar{x="y"}"#);
    f(
        r#"label_uppercase(foo{a="q",b="w",z="d"}, "a", "b") + bar{a="y",b="z",x="y"}"#,
        r#"label_uppercase(foo{a="q",b="w",x="y",z="d"}, "a", "b") + bar{a="y",b="z",x="y",z="d"}"#,
    );
    f(r#"label_lowercase(foo, "a", "b") + bar{x="y"}"#, r#"label_lowercase(foo{x="y"}, "a", "b") + bar{x="y"}"#);
    f(
        r#"label_lowercase(foo{a="q",b="w",z="d"}, "a", "b") + bar{a="y",b="z",x="y"}"#,
        r#"label_lowercase(foo{a="q",b="w",x="y",z="d"}, "a", "b") + bar{a="y",b="z",x="y",z="d"}"#,
    );
    f(r#"labels_equal(foo, "a", "b") + bar{x="y"}"#, r#"labels_equal(foo{x="y"}, "a", "b") + bar{x="y"}"#);
    f(
        r#"labels_equal(foo{a="q",b="w",z="d"}, "a", "b") + bar{a="y",b="z",x="y"}"#,
        r#"labels_equal(foo{a="q",b="w",x="y",z="d"}, "a", "b") + bar{a="y",b="z",x="y",z="d"}"#,
    );
    f(r#"label_graphite_group(foo, 1, 2) + bar{x="y"}"#, r#"label_graphite_group(foo{x="y"}, 1, 2) + bar{x="y"}"#);
    f(
        r#"label_graphite_group({a="b",__name__="qwe"}, 1, 2) + {__name__="abc",x="y"}"#,
        r#"label_graphite_group(qwe{a="b",x="y"}, 1, 2) + abc{a="b",x="y"}"#,
    );
    f("round(sqrt(foo)) + bar", "round(sqrt(foo)) + bar");
    f(r#"round(sqrt(foo)) + bar{b="a"}"#, r#"round(sqrt(foo{b="a"})) + bar{b="a"}"#);
    f(r#"round(sqrt(foo{a="b"})) + bar{x="y"}"#, r#"round(sqrt(foo{a="b",x="y"})) + bar{a="b",x="y"}"#);
    f(
        r#"RATE(foo[5m]) / rate(baz{a="b"}) + increase(x{y="z"} offset 5i)"#,
        r#"(RATE(foo{a="b",y="z"}[5m]) / rate(baz{a="b",y="z"})) + increase(x{a="b",y="z"} offset 5i)"#,
    );
    f(r#"sum(rate(foo[5m])) / rate(baz{a="b"})"#, r#"sum(rate(foo[5m])) / rate(baz{a="b"})"#);
    f(r#"sum(rate(foo[5m])) by (a) / rate(baz{a="b"})"#, r#"sum(rate(foo{a="b"}[5m])) by(a) / rate(baz{a="b"})"#);
    f(
        r#"rate({__name__="foo"}) + rate({__name__="bar",x="y"}) - rate({__name__=~"baz"})"#,
        r#"(rate(foo{x="y"}) + rate(bar{x="y"})) - rate({__name__=~"baz",x="y"})"#,
    );
    f(r#"rate({__name__=~"foo|bar", x="y"}) + rate(baz)"#, r#"rate({__name__=~"foo|bar",x="y"}) + rate(baz{x="y"})"#);
    f(r#"absent_over_time(foo{x="y"}[5m]) + bar{a="b"}"#, r#"absent_over_time(foo{x="y"}[5m]) + bar{a="b"}"#);
    f(r#"{x="y"} + quantile_over_time(0.5, {a="b"})"#, r#"{a="b",x="y"} + quantile_over_time(0.5, {a="b",x="y"})"#);
    f(
        r#"quantiles_over_time("quantile", 0.1, 0.9, foo{x="y"}[5m] offset 4h) + bar{a!="b"}"#,
        r#"quantiles_over_time("quantile", 0.1, 0.9, foo{a!="b",x="y"}[5m] offset 4h) + bar{a!="b",x="y"}"#,
    );
    f(
        r#"range_normalize(foo{a="b",c="d"},bar{a="b",x="y"}) + baz{z="w"}"#,
        r#"range_normalize(foo{a="b",c="d",z="w"}, bar{a="b",x="y",z="w"}) + baz{a="b",z="w"}"#,
    );
    f(
        r#"union(foo{a="b",c="d"},bar{a="b",x="y"}) + baz{z="w"}"#,
        r#"union(foo{a="b",c="d",z="w"}, bar{a="b",x="y",z="w"}) + baz{a="b",z="w"}"#,
    );
    f(
        r#"(foo{a="b",c="d"},bar{a="b",x="y"}) + baz{z="w"}"#,
        r#"(foo{a="b",c="d",z="w"}, bar{a="b",x="y",z="w"}) + baz{a="b",z="w"}"#,
    );
    f(
        r#"count_values_over_time("a", foo{a="x",b="c"}[5m]) + bar{a="y",d="e"}"#,
        r#"count_values_over_time("a", foo{a="x",b="c",d="e"}[5m]) + bar{a="y",b="c",d="e"}"#,
    );
    f(r#"foo @ end() + bar{baz="a"}"#, r#"(foo{baz="a"} @ end()) + bar{baz="a"}"#);
    f(r#"sum(foo @ end()) + bar{baz="a"}"#, r#"sum(foo @ end()) + bar{baz="a"}"#);
    f(r#"foo @ (bar{a="b"} + baz{x="y"})"#, r#"foo @ (bar{a="b",x="y"} + baz{a="b",x="y"})"#);
    f(r#"rate(avg_over_time(foo[5m:])) + bar{baz="a"}"#, r#"rate(avg_over_time(foo{baz="a"}[5m:])) + bar{baz="a"}"#);
    f(r#"rate(sum(foo[5m:])) + bar{baz="a"}"#, r#"rate(sum(foo[5m:])) + bar{baz="a"}"#);
    f(r#"rate(sum(foo[5m:]) by (baz)) + bar{baz="a"}"#, r#"rate(sum(foo{baz="a"}[5m:]) by(baz)) + bar{baz="a"}"#);
    f(r#"100 * foo / bar{baz="a"}"#, r#"(100 * foo{baz="a"}) / bar{baz="a"}"#);
    f(r#"foo * 100 / bar{baz="a"}"#, r#"(foo{baz="a"} * 100) / bar{baz="a"}"#);
    f(r#"foo / bar{baz="a"} * 100"#, r#"(foo{baz="a"} / bar{baz="a"}) * 100"#);
    f(r#"scalar(x) * foo / bar{baz="a"}"#, r#"(scalar(x) * foo{baz="a"}) / bar{baz="a"}"#);
    f(r#"SCALAR(x) * foo / bar{baz="a"}"#, r#"(SCALAR(x) * foo{baz="a"}) / bar{baz="a"}"#);
    f(r#"100 * on(foo) bar{baz="z"} + a"#, r#"(100 * on(foo) bar{baz="z"}) + a"#);
}

#[test]
fn optimize() {
    super::optimizer_table1::optimize_part1();
    optimize_part2();
}
