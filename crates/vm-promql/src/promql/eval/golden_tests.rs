//! Queries over series selectors compared with Go.
//!
//! `testdata/eval_golden.jsonl.zst` is written by `testdata/eval_dump_test.go.txt`, which runs
//! inside Go's `app/vmselect/promql` over a real storage. It holds the samples as Go's storage
//! returns them and the results of sessions of queries, which exercise the rollup result cache.

use std::sync::Arc;

use serde_json::Value;
use vm_runtime::querytracer::Tracer;

use crate::promql::eval_config::EvalConfig;
use crate::promql::exec::exec;
use crate::promql::query_stats::QueryStats;
use crate::promql::rollup_result_cache::{self, tests::TEST_LOCK};
use crate::promql::test_storage::{MemStorage, Stored};
use crate::promql::timeseries::Timeseries;
use crate::searchutil::parse_metric_selector;
use crate::storage::MetricName;

fn lines() -> Vec<Value> {
    let data = include_bytes!("../../../testdata/eval_golden.jsonl.zst");
    let mut text = Vec::new();
    vm_encoding::zstd::decompress(&mut text, data).expect("cannot decompress the golden data");
    text.split(|&c| c == b'\n').filter(|l| !l.is_empty()).map(|l| serde_json::from_slice(l).unwrap()).collect()
}

fn metric_name(v: &Value) -> MetricName {
    let mut mn = MetricName { metric_group: v["group"].as_str().unwrap().into(), tags: Vec::new() };
    for tag in v["tags"].as_array().unwrap() {
        mn.add_tag(tag[0].as_str().unwrap(), tag[1].as_str().unwrap());
    }
    mn
}

fn floats(v: &Value) -> Vec<f64> {
    let bits = |v: &Value| u64::from_str_radix(v.as_str().unwrap(), 16).unwrap();
    v.as_array().unwrap().iter().map(|v| f64::from_bits(bits(v))).collect()
}

fn ints(v: &Value) -> Vec<i64> {
    v.as_array().unwrap().iter().map(|v| v.as_i64().unwrap()).collect()
}

/// Sums depend on the order of the series, which differs from Go's.
fn same_value(v: f64, want: f64) -> bool {
    if v.is_nan() || want.is_nan() {
        return v.is_nan() && want.is_nan();
    }
    v == want || (v - want).abs() <= 1e-12 * want.abs().max(1.0)
}

fn difference(result: &[Timeseries], want: &[Value]) -> Option<String> {
    let mut got: Vec<(String, &Timeseries)> = result.iter().map(|ts| (ts.metric_name.to_string(), ts)).collect();
    let mut want: Vec<(String, &Value)> = want.iter().map(|v| (metric_name(v).to_string(), v)).collect();
    got.sort_by(|a, b| a.0.cmp(&b.0));
    want.sort_by(|a, b| a.0.cmp(&b.0));
    let got_names: Vec<&String> = got.iter().map(|g| &g.0).collect();
    let want_names: Vec<&String> = want.iter().map(|w| &w.0).collect();
    if got_names != want_names {
        return Some(format!("series {got_names:?}; want {want_names:?}"));
    }
    for ((name, ts), (_, w)) in got.iter().zip(&want) {
        if *ts.timestamps != *ints(&w["timestamps"]) {
            return Some(format!("{name}: timestamps {:?}; want {}", ts.timestamps, w["timestamps"]));
        }
        let values = floats(&w["values"]);
        if ts.values.len() != values.len() || !ts.values.iter().zip(&values).all(|(&a, &b)| same_value(a, b)) {
            return Some(format!("{name}: values {:?}; want {values:?}", ts.values));
        }
    }
    None
}

#[test]
fn queries_over_selectors_match_go() {
    let _lock = TEST_LOCK.lock();
    rollup_result_cache::init_rollup_result_cache("");
    let lines = lines();
    let series = lines
        .iter()
        .filter(|l| l["kind"] == "series")
        .map(|l| Stored {
            metric_name: metric_name(l),
            values: floats(&l["values"]),
            timestamps: ints(&l["timestamps"]),
        })
        .collect();
    let storage = Arc::new(MemStorage::new(series, 3));
    let qt = Tracer::new(false, format_args!(""));
    let mut failures = Vec::new();
    let mut queries = 0;
    for l in lines.iter().filter(|l| l["kind"] == "query") {
        queries += 1;
        if l["first"].as_bool().unwrap() {
            rollup_result_cache::reset_rollup_result_cache();
        }
        let q = l["q"].as_str().unwrap();
        let enforced = l["enforced"].as_str().unwrap();
        let etfs = if enforced.is_empty() { Vec::new() } else { parse_metric_selector(enforced).unwrap() };
        let qs = Arc::new(QueryStats::default());
        let ec = EvalConfig {
            start: l["start"].as_i64().unwrap(),
            end: l["end"].as_i64().unwrap(),
            step: l["step"].as_i64().unwrap(),
            max_points_per_series: 10_000,
            max_series: 1000,
            round_digits: 100,
            may_cache: l["may_cache"].as_bool().unwrap(),
            optimize_repeated_binary_op_subexprs: true,
            enforced_tag_filterss: etfs.clone(),
            cache_tag_filters: etfs,
            query_stats: Some(qs.clone()),
            storage: Some(storage.clone()),
            ..Default::default()
        };
        let context = format!("{q} [{}..{}] may_cache={}", ec.start, ec.end, ec.may_cache);
        let want = l["results"].as_array().unwrap();
        match exec(&qt, &ec, q, false) {
            Err(err) if l["failed"].as_bool().unwrap() => drop(err),
            Err(err) => failures.push(format!("{context}: unexpected error: {err:#}")),
            Ok(_) if l["failed"].as_bool().unwrap() => failures.push(format!("{context}: expecting an error")),
            Ok(rv) => {
                if let Some(diff) = difference(&rv, want) {
                    failures.push(format!("{context}: {diff}"));
                }
                let fetched = qs.series_fetched.load(std::sync::atomic::Ordering::Relaxed);
                let want_fetched = l["series_fetched"].as_i64().unwrap();
                if fetched != want_fetched {
                    failures.push(format!("{context}: series fetched {fetched}; want {want_fetched}"));
                }
            }
        }
    }
    assert!(queries > 400, "{queries}");
    let shown: Vec<String> = failures.iter().take(15).map(|f| f.chars().take(600).collect()).collect();
    assert!(failures.is_empty(), "{} of {queries} failures:\n{}", failures.len(), shown.join("\n"));
}
