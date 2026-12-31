//! The tests of `eval_test.go`.

use metricsql::{BinaryOpExpr, Expr};

use super::binary::should_optimize_repeated_binary_op_subexprs;
use crate::product::{OPTIMIZE_ONLY_CACHEABLE_TIME_RANGES, QueryTenants};
use crate::promql::eval_config::EvalConfig;
use crate::storage::Tag;

/// Parses the labels of the Prometheus exposition lines of the table below.
fn parse_tags(line: &str) -> Vec<Tag> {
    let Some((_, labels)) = line.split_once('{') else { return Vec::new() };
    let (labels, _) = labels.split_once('}').unwrap();
    labels
        .split(',')
        .map(|label| {
            let (k, v) = label.split_once('=').unwrap();
            Tag { key: k.into(), value: v.trim_matches('"').into() }
        })
        .collect()
}

/// Separate, so the tests can have the names of the functions they check.
mod helpers {
    use esm_runtime::querytracer::Tracer;
    use metricsql::{Expr, MetricExpr};

    use super::super::{binary, instant};
    use super::parse_tags;
    use crate::promql::timeseries::Timeseries;

    #[test]
    fn get_common_label_filters() {
        let f = |metrics: &str, expected: &str| {
            let tss: Vec<Timeseries> = metrics
                .lines()
                .map(|line| {
                    let mut ts = Timeseries::default();
                    ts.metric_name.tags = parse_tags(line);
                    ts
                })
                .collect();
            let lfs = binary::get_common_label_filters(&tss);
            let label_filterss = if lfs.is_empty() { Vec::new() } else { vec![lfs] };
            let mut me = MetricExpr::default();
            me.label_filterss = label_filterss;
            let me = Expr::Metric(me);
            assert_eq!(me.to_string(), expected, "unexpected common label filters for {metrics:?}");
        };
        f("", "{}");
        f("m 1", "{}");
        f(r#"m{a="b"} 1"#, r#"{a="b"}"#);
        f(r#"m{c="d",a="b"} 1"#, r#"{a="b",c="d"}"#);
        f("m1{a=\"foo\"} 1\nm2{a=\"bar\"} 1", r#"{a=~"bar|foo"}"#);
        f("m1{a=\"foo\"} 1\nm2{b=\"bar\"} 1", "{}");
        f("m1{a=\"foo\",b=\"bar\"} 1\nm2{b=\"bar\",c=\"x\"} 1", r#"{b="bar"}"#);
    }

    #[test]
    fn get_sum_instant_values() {
        let f = |cached: Vec<Timeseries>,
                 start: Vec<Timeseries>,
                 end: Vec<Timeseries>,
                 timestamp: i64,
                 expected: Vec<Timeseries>| {
            let qt = Tracer::new(false, format_args!(""));
            let result = instant::get_sum_instant_values(&qt, cached, start, end, timestamp);
            let dump = |tss: &[Timeseries]| -> Vec<String> { tss.iter().map(ToString::to_string).collect() };
            assert_eq!(dump(&result), dump(&expected));
        };
        let ts = |name: &str, timestamp: i64, value: f64| {
            let mut ts = Timeseries { values: vec![value], timestamps: [timestamp].into(), ..Default::default() };
            ts.metric_name.metric_group = name.into();
            ts
        };

        // start - end + cached = 1
        f(vec![], vec![ts("foo", 42, 1.0)], vec![], 100, vec![ts("foo", 100, 1.0)]);

        // start - end + cached = 0
        f(vec![], vec![ts("foo", 100, 1.0)], vec![ts("foo", 10, 1.0)], 100, vec![ts("foo", 100, 0.0)]);

        // start - end + cached = 2
        f(vec![ts("foo", 10, 1.0)], vec![ts("foo", 100, 1.0)], vec![], 100, vec![ts("foo", 100, 2.0)]);

        // start - end + cached = 1
        f(
            vec![ts("foo", 50, 1.0)],
            vec![ts("foo", 100, 1.0)],
            vec![ts("foo", 10, 1.0)],
            100,
            vec![ts("foo", 100, 1.0)],
        );

        // start - end + cached = 0
        f(vec![ts("foo", 50, 1.0)], vec![], vec![ts("foo", 10, 1.0)], 100, vec![ts("foo", 100, 0.0)]);

        // start - end + cached = 1
        f(vec![ts("foo", 50, 1.0)], vec![], vec![], 100, vec![ts("foo", 100, 1.0)]);
    }
}

fn binary_op(q: &str) -> BinaryOpExpr {
    match metricsql::parse(q).unwrap_or_else(|err| panic!("cannot parse {q:?}: {err}")) {
        Expr::BinaryOp(be) => be,
        e => panic!("unexpected expr type for {q:?}: {e:?}"),
    }
}

#[test]
fn should_optimize_repeated_binary_op_subexprs_gate() {
    let be = binary_op(
        "count(count(vm_requests_total) by (action,addr,cluster,endpoint)) by (action,addr,cluster) / count(count(vm_requests_total) by (action,addr,cluster,endpoint))",
    );
    let f = |name: &str, ec: EvalConfig, expected: bool| {
        let result = should_optimize_repeated_binary_op_subexprs(&ec, &be.left, &be.right);
        assert_eq!(result, expected, "unexpected result for {name:?}");
    };
    let config = |start: i64, may_cache: bool, optimize: bool, end: i64| EvalConfig {
        start,
        end,
        step: 1000,
        may_cache,
        optimize_repeated_binary_op_subexprs: optimize,
        ..EvalConfig::new(QueryTenants::for_tests())
    };

    f("disabled optimization", config(1000, false, false, 2000), false);
    f("disabled cache", config(1000, false, true, 2000), false);
    f("instant query", config(1000, true, true, 1000), false);
    f("repeated cacheable aggregate subexpression", config(1000, true, true, 2000), true);
    f("unaligned range query", config(1001, true, true, 2000), !OPTIMIZE_ONLY_CACHEABLE_TIME_RANGES);
    // The rows of the cluster version.
    f("disabled optimization", config(1000, true, false, 2000), false);
    f("instant query", config(1000, false, true, 1000), false);
}

#[test]
fn should_optimize_repeated_binary_op_subexprs_expressions() {
    let f = |name: &str, q: &str, expected: bool| {
        let be = binary_op(q);
        let ec = EvalConfig {
            start: 1000,
            end: 2000,
            step: 1000,
            may_cache: true,
            optimize_repeated_binary_op_subexprs: true,
            ..EvalConfig::new(QueryTenants::for_tests())
        };
        let result = should_optimize_repeated_binary_op_subexprs(&ec, &be.left, &be.right);
        assert_eq!(result, expected, "unexpected result for {name:?}; query: {q:?}");
    };

    f(
        "original issue query",
        "count(count(vm_requests_total) by (action,addr,cluster,endpoint)) by (action,addr,cluster) / count(count(vm_requests_total) by (action,addr,cluster,endpoint))",
        true,
    );
    f("right side contains repeated count aggregate", "count(foo) by (job) / (count(foo) by (job) + 1)", true);
    f("same sum aggregate", "sum(rate(foo[5m])) by (job) / sum(rate(foo[5m])) by (job)", true);
    f(
        "same inner rollup but different aggregates",
        "sum(rate(foo[5m])) by (job) / count(rate(foo[5m])) by (job)",
        false,
    );
    f("different count aggregates", "count(foo) by (job) / count(bar) by (job)", false);
    f("bare metric selector", "foo / foo", false);
    f("bare rollup function", "rate(a[5m]) / rate(a[5m])", false);
    f("now at modifier", "sum(rate(foo[5m] @ now())) by (job) / sum(rate(foo[5m] @ now())) by (job)", false);
    f(
        "unseeded rand at modifier",
        "sum(rate(foo[5m] @ rand())) by (job) / sum(rate(foo[5m] @ rand())) by (job)",
        false,
    );
    f(
        "unseeded rand_normal at modifier",
        "sum(rate(foo[5m] @ rand_normal())) by (job) / sum(rate(foo[5m] @ rand_normal())) by (job)",
        false,
    );
    f(
        "unseeded rand_exponential at modifier",
        "sum(rate(foo[5m] @ rand_exponential())) by (job) / sum(rate(foo[5m] @ rand_exponential())) by (job)",
        false,
    );
    f("seeded rand at modifier", "sum(rate(foo[5m] @ rand(1))) by (job) / sum(rate(foo[5m] @ rand(1))) by (job)", true);
}
