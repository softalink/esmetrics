use std::collections::BTreeMap;
use std::sync::Arc;

use esm_promql::searchutil::Deadline;
use serde_json::Value;

use super::{
    exec_expr, safe_path_expression as safe, safe_path_expression_from_string as safe_string, truncate_path_expression,
};
use crate::graphite::series::EvalConfig;
use crate::graphite::series::Series;
use crate::graphite::source::{fetch_all_series, for_each_series, with_no_search_threads};
use crate::graphite::test_storage::TestStorage;
use crate::graphite::time::Location;
use crate::graphiteql::{ArgExpr, Expr, FuncExpr, parse, quote_string};
use crate::testdata::{rows, str, strings};

pub(crate) fn config(storage: Arc<TestStorage>, start_time: i64, end_time: i64, storage_step: i64) -> EvalConfig {
    EvalConfig {
        storage,
        deadline: Deadline::default(),
        start_time,
        end_time,
        storage_step,
        current_time: 150_000_000,
        location: Location::Utc,
        x_files_factor: 0.0,
        etfs: Arc::default(),
        original_query: "".into(),
        depth: 0,
    }
}

fn values(v: &Value) -> Vec<f64> {
    strings(v).iter().map(|s| s.parse().expect("invalid float")).collect()
}

fn equal_floats(got: &[f64], want: &[f64]) -> bool {
    got.len() == want.len()
        && got.iter().zip(want).all(|(&a, &b)| {
            if a.is_nan() || b.is_nan() { a.is_nan() && b.is_nan() } else { a == b || (a - b).abs() <= a.abs() / 1e9 }
        })
}

fn compare_series(got: &[Series], want: &[Value], expr: &Expr) -> Result<(), String> {
    if got.len() != want.len() {
        return Err(format!("unexpected series count; got {}; want {}", got.len(), want.len()));
    }
    let want: BTreeMap<&str, &Value> = want.iter().map(|s| (str(&s["Name"]), s)).collect();
    let expr = expr.to_string();
    for s in got {
        let name = &s.name;
        let w = want.get(name.as_str()).ok_or_else(|| format!("missing series with name {name:?}"))?;
        let tags: BTreeMap<String, String> = w["Tags"]
            .as_object()
            .map(|m| m.iter().map(|(k, v)| (k.clone(), str(v).to_owned())).collect())
            .unwrap_or_default();
        if s.tags != tags {
            return Err(format!("unexpected tags for {name:?}: got {:?}; want {tags:?}", s.tags));
        }
        let timestamps: Vec<i64> = w["Timestamps"]
            .as_array()
            .map_or_else(Vec::new, |a| a.iter().map(|x| x.as_i64().expect("timestamp")).collect());
        if s.timestamps != timestamps {
            return Err(format!("unexpected timestamps for {name:?}: got {:?}; want {timestamps:?}", s.timestamps));
        }
        let want_values = values(&w["Values"]);
        if !equal_floats(&s.values, &want_values) {
            return Err(format!("unexpected values for {name:?}: got {:?}; want {want_values:?}", s.values));
        }
        let mut path_expression = str(&w["PathExpression"]);
        if path_expression.is_empty() {
            path_expression = str(&w["Name"]);
        }
        if s.path_expression != path_expression {
            return Err(format!(
                "unexpected pathExpression for {name:?}: got {}; want {path_expression}",
                s.path_expression
            ));
        }
        if s.expr.to_string() != expr {
            return Err(format!("unexpected expr for {name:?}: got {}; want {expr}", s.expr));
        }
    }
    Ok(())
}

#[test]
fn exec_expr_success() {
    let storage = Arc::new(TestStorage::default());
    let ec = config(Arc::clone(&storage), 120_000, 210_000, 30_000);
    let mut failures = Vec::new();
    for row in rows("TestExecExprSuccess", "f", 246) {
        let query = str(&row[0]);
        let want = row[1].as_array().cloned().unwrap_or_default();
        let result = exec_expr(&ec, query)
            .and_then(fetch_all_series)
            .map_err(|e| format!("{e:#}"))
            .and_then(|got| compare_series(&got, &want, &parse(query).expect("query")));
        if let Err(e) = result {
            failures.push(format!("{query}: {e}"));
        }
    }
    assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));
    assert!(storage.calls().is_empty(), "the Go test doesn't access the storage: {:?}", storage.calls());
}

#[test]
fn exec_expr_failure() {
    let storage = Arc::new(TestStorage::default());
    let mut ec = config(Arc::clone(&storage), 120_000, 420_000, 60_000);
    // `UnixNano() / 1e6` of Go's zero `time.Time`.
    ec.current_time = -6_795_364_578_871;
    for row in rows("TestExecExprFailure", "f", 466) {
        let query = str(&row[0]);
        let result = exec_expr(&ec, query).and_then(|next| for_each_series(next, |_| Ok(())));
        assert!(result.is_err(), "expecting non-nil error for query {query:?}");
        let message = format!("{:#}", result.unwrap_err());
        assert!(!message.contains("BUG:"), "{query}: {message}");
    }
    assert!(storage.calls().is_empty(), "the Go test doesn't access the storage: {:?}", storage.calls());
}

#[test]
fn metric_expressions_read_the_storage() {
    let storage = TestStorage::with_series(&[("a.b;x=y", &[(120_000, 1.0), (150_000, 2.0)])]);
    let ec = config(Arc::clone(&storage), 120_000, 180_000, 30_000);
    for query in ["a.*", "group(a.*, a.*)|sumSeries", "seriesByTag('x=y', 'name=~a')"] {
        let got = exec_expr(&ec, query).and_then(fetch_all_series).unwrap_or_else(|e| panic!("{query}: {e:#}"));
        assert_eq!(got.len(), 1, "{query}");
    }
    let got = exec_expr(&ec, "a.*").and_then(fetch_all_series).expect("query");
    assert_eq!((got[0].name.as_str(), got[0].path_expression.as_str()), ("a.b", "a.*"));
    assert_eq!(got[0].values, [1.0, 2.0]);
    assert_eq!(storage.calls()[0], "search __graphite__=\"a.*\"");
    assert!(storage.calls().contains(&"search x=\"y\",__name__=~\"^(?:a).*\"".to_owned()), "{:?}", storage.calls());
}

#[test]
fn unused_series_stop_the_search() {
    let samples: &[(i64, f64)] = &[(120_000, 1.0)];
    let series: Vec<(&str, &[(i64, f64)])> = vec![("a", samples); 1000];
    let ec = config(TestStorage::with_series(&series), 120_000, 180_000, 30_000);
    let got = exec_expr(&ec, "limit(a, 1)").and_then(fetch_all_series).expect("query");
    assert_eq!(got.len(), 1);
    let mut next = exec_expr(&ec, "a").expect("query");
    assert!(next().expect("series").is_some());
}

#[test]
fn safe_path_expression() {
    let truncated = |expr: &Expr, max_len| truncate_path_expression(expr.to_string(), max_len);
    let metric = |q: &str| Expr::Metric(q.into());
    let func = |name: &str, arg: Expr| {
        Expr::Func(Arc::new(FuncExpr::new(name, vec![ArgExpr { name: String::new(), expr: arg }])))
    };
    // Short expression - no truncation.
    assert_eq!(truncated(&metric("metric.cpu.usage"), 50), "metric.cpu.usage");
    // Long expression - with truncation.
    let long = "vertica.metrics.fr4.verticamultitenant-eon.request_resource_consumption.very_long_metric_name";
    let result = truncated(&metric(long), 20);
    assert_eq!(result, format!("{}...", &long[..20]));
    assert_eq!(result.len(), 23);
    // Truncation disabled.
    let long = "very.long.metric.name.that.would.normally.be.truncated.but.should.not.be";
    assert_eq!(truncated(&metric(long), 0), long);
    // Function expression.
    assert_eq!(truncated(&func("sum", metric("metric.cpu.usage")), 30), "sum(metric.cpu.usage)");
    // Complex nested function - truncated.
    let result = truncated(&func("sum", func("avg", metric("metric.cpu.usage"))), 15);
    assert_eq!(result.len(), 18);
    assert!(result.ends_with("...") && result.starts_with("sum(avg(metric"), "{result}");
    // Boundary cases.
    assert_eq!(truncated(&metric("metric.cpu"), 10), "metric.cpu");
    assert_eq!(truncated(&metric("metric.cpu.x"), 10), "metric.cpu...");
    // A char isn't split.
    assert_eq!(truncate_path_expression("aé".to_owned(), 2), "a...");
    // The default of the flag applies.
    assert_eq!(safe(&metric("a")), "a");
}

#[test]
fn safe_path_expression_from_string() {
    // Short string - no truncation.
    let input = "sumSeries(metric1,metric2)";
    assert_eq!(truncate_path_expression(input.to_owned(), 50), input);
    // Long string - with truncation.
    let input = "sumSeries(very.long.metric.name.that.exceeds.limit,another.metric)";
    assert_eq!(truncate_path_expression(input.to_owned(), 20), "sumSeries(very.long....");
    // Truncation disabled.
    let input = "very.long.string.that.would.normally.be.truncated";
    assert_eq!(truncate_path_expression(input.to_owned(), 0), input);
    assert_eq!(safe_string(input.to_owned()), input);
}

#[test]
fn the_deepest_expressions_fit_the_stack() {
    let ec = config(Arc::new(TestStorage::default()), 120_000, 210_000, 30_000);
    // Test threads have the default stack size of 2 MiB.
    let chained = format!("constantLine(1){}", "|absolute".repeat(498));
    let nested = format!("{}constantLine(1){}", "sumSeries(".repeat(498), ")".repeat(498));
    let grouped = format!("{}constantLine(1){}", "groupByNode(".repeat(400), ",0)".repeat(400));
    for query in [chained, nested, grouped] {
        let got = exec_expr(&ec, &query).and_then(fetch_all_series);
        assert_eq!(got.unwrap_or_else(|e| panic!("{e:#}")).len(), 1);
    }
}

#[test]
fn use_series_above_selects_series_with_gaps() {
    // Go skips a value only if `v <= value`, so the NaN of a gap selects the series.
    let storage = TestStorage::with_series(&[
        ("gap", &[(120_000, 1.0)]),
        ("low", &[(120_000, 1.0), (150_000, 2.0), (180_000, 3.0)]),
    ]);
    let ec = config(storage, 120_000, 210_000, 30_000);
    // The replacement turns the selected names into queries which show what was selected.
    let query = "useSeriesAbove(exclude(a,'low'),1000,'^(.*)$','alias(constantLine(1),\"$1\")')";
    let names = |query: &str| -> Vec<String> {
        let got = exec_expr(&ec, query).and_then(fetch_all_series).unwrap_or_else(|e| panic!("{e:#}"));
        got.into_iter().map(|s| s.name).collect()
    };
    assert_eq!(names(query), ["gap"]);
    let query = "useSeriesAbove(exclude(a,'gap'),3,'^(.*)$','alias(constantLine(1),\"$1\")')";
    assert_eq!(names(query), Vec::<String>::new());
}

/// `applyByNode` calls nested through their templates, each one followed by `chain` calls.
fn nested_templates(levels: usize, chain: usize, wrap: fn(&str) -> String) -> String {
    let chain = "|max".repeat(chain);
    let mut query = format!("constantLine(1){chain}");
    for _ in 0..levels {
        query = format!("{}{chain}", wrap(&quote_string(&query)));
    }
    query
}

/// Evaluates on a thread with the stack size of the HTTP connection threads.
fn eval_on_http_stack(query: String) -> Result<usize, String> {
    std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(move || {
            let ec = config(Arc::new(TestStorage::default()), 120_000, 210_000, 30_000);
            let got = exec_expr(&ec, &query).and_then(fetch_all_series);
            got.map(|series| series.len()).map_err(|e| format!("{e:#}"))
        })
        .expect("spawn")
        .join()
        .expect("join")
}

#[test]
fn the_depth_limit_applies_across_nested_queries() {
    let apply = |q: &str| format!("applyByNode(constantLine(1),0,{q})");
    let alias = |q: &str| format!("aliasQuery(constantLine(1),'^.*$',{q},'%g')");
    let above = |q: &str| format!("useSeriesAbove(constantLine(2),1,'^.*$',{q})");
    for wrap in [apply as fn(&str) -> String, alias, above] {
        let query = nested_templates(5, 490, wrap);
        assert!(query.len() < 16 * 1024);
        let err = eval_on_http_stack(query).expect_err("too deep");
        assert!(err.contains("too deeply nested expression; the maximum depth is 500"), "{}", &err[err.len() - 200..]);
        // Nested queries within the limit work.
        assert_eq!(eval_on_http_stack(nested_templates(4, 90, wrap)), Ok(1));
    }
}

#[test]
fn the_deepest_group_by_node_fits_the_stack() {
    let query = format!("{}constantLine(1){}", "groupByNode(".repeat(498), ",0)".repeat(498));
    assert_eq!(eval_on_http_stack(query), Ok(1));
}

#[test]
fn search_threads_are_bounded() {
    let storage = TestStorage::with_series(&[("a", &[(120_000, 1.0)])]);
    let ec = config(Arc::clone(&storage), 120_000, 210_000, 30_000);
    // All the searches of `group` are started before the first of its series is consumed.
    let query = format!("group({}a)", "a,".repeat(299));
    let got = exec_expr(&ec, &query).and_then(fetch_all_series).unwrap_or_else(|e| panic!("{e:#}"));
    assert_eq!(got.len(), 300);
    assert!(got.iter().all(|s| s.name == "a" && equal_floats(&s.values, &[1.0, f64::NAN, f64::NAN])));
    // At most one thread per CPU, and the caller for the other searches.
    let threads = storage.search_threads.lock().expect("lock").len();
    assert!(threads <= esm_runtime::cgroup::available_cpus() + 1, "{threads} threads");
}

#[test]
fn the_deepest_searches_on_the_caller_fit_the_stack() {
    let chained = format!("a{}", "|absolute".repeat(498));
    let nested = format!("{}a{}", "sumSeries(".repeat(498), ")".repeat(498));
    let grouped = format!("{}a{}", "groupByNode(".repeat(498), ",0)".repeat(498));
    for query in [chained, nested, grouped] {
        let got = std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(move || {
                let mut storage = TestStorage::with_series(&[("a", &[(120_000, 1.0)])]);
                Arc::get_mut(&mut storage).expect("unshared").stack_pad = true;
                let ec = config(storage, 120_000, 210_000, 30_000);
                with_no_search_threads(|| exec_expr(&ec, &query).and_then(fetch_all_series)).map(|s| s.len())
            })
            .expect("spawn")
            .join()
            .expect("join");
        assert_eq!(got.unwrap_or_else(|e| panic!("{e:#}")), 1);
    }
}
