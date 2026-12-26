//! Queries must give the same results when no evaluation thread can be started.

use std::sync::Arc;

use vm_runtime::querytracer::Tracer;

use super::threads::with_no_eval_threads;
use crate::promql::eval_config::EvalConfig;
use crate::promql::exec::exec;
use crate::promql::test_storage::{MemStorage, Stored};
use crate::storage::MetricName;

fn eval_config() -> EvalConfig {
    let series = (0..8)
        .map(|i| {
            let mut metric_name = MetricName { metric_group: b"c".to_vec(), tags: Vec::new() };
            metric_name.add_tag("i", i.to_string());
            let timestamps: Vec<i64> = (0..100).map(|j| 900_000 + j * 10_000).collect();
            let values = timestamps.iter().map(|&t| (t / 10_000 * (i + 1) % 97) as f64 / 7.0).collect();
            Stored { metric_name, values, timestamps }
        })
        .collect();
    EvalConfig {
        start: 1_000_000,
        end: 1_600_000,
        step: 60_000,
        max_points_per_series: 10_000,
        max_series: 1000,
        round_digits: 100,
        storage: Some(Arc::new(MemStorage::new(series, 1))),
        ..Default::default()
    }
}

fn eval(q: &str) -> Vec<(String, Vec<u64>)> {
    let rv = exec(&Tracer::new(false, format_args!("test")), &eval_config(), q, false).unwrap();
    rv.iter().map(|r| (r.metric_name.to_string(), r.values.iter().map(|v| v.to_bits()).collect())).collect()
}

#[test]
fn results_do_not_depend_on_evaluation_threads() {
    for q in [
        "union(c, c * 2, sum(c), 1)",
        "(c or vector(1)) - (c and c)",
        "sum(rate(c[1m])) / count(c)",
        "max_over_time(rate(c[1m])[5m:10s])",
        "quantile_over_time(0.5, (c or c)[5m:30s])",
    ] {
        assert_eq!(with_no_eval_threads(|| eval(q)), eval(q), "{q}");
    }
}

/// Without threads the whole query is evaluated on a single stack, which must be big enough for
/// the deepest queries the parser accepts.
#[test]
fn deep_queries_without_evaluation_threads() {
    with_no_eval_threads(|| {
        let plain = eval("c");
        assert_eq!(eval(&format!("c{}", " or c".repeat(1950))), plain);
        assert_eq!(eval(&format!("{}c{}", "union(".repeat(900), ", vector(1))".repeat(900))).len(), 9);
        assert_eq!(eval(&format!("{}c{}", "(".repeat(900), " or c)".repeat(900))), plain);
        // Short queries are evaluated on the stack of the caller.
        assert_eq!(eval(&format!("c{}", " or c".repeat(50))), plain);
    });
}
