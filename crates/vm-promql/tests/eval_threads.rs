//! Queries with many parallel parts must not start a thread for every one of them.
//!
//! A test binary of its own, since it counts the threads of the process.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::Result;
use vm_promql::product::{PartialResponse, QueryTenants};
use vm_promql::promql::{EvalConfig, QueryStorage, SearchQuery, Series, SeriesFn, SeriesSet, exec};
use vm_promql::searchutil::Deadline;
use vm_runtime::querytracer::Tracer;

/// The documented limit is 1024 evaluation threads plus the few threads of the test harness. On Windows up to 1325 were
/// seen, likely since threads which have finished their work are counted until they are gone.
const MAX_THREADS: usize = if cfg!(windows) { 1600 } else { 1100 };

/// Records the number of threads of the process at every search.
#[derive(Default)]
struct ThreadCounter {
    peak: AtomicUsize,
}

fn threads() -> usize {
    vm_testutil::process::thread_names().len()
}

struct OneSeries;

impl SeriesSet for OneSeries {
    fn len(&self) -> usize {
        1
    }

    fn run_parallel(self: Box<Self>, _: &Tracer, f: &SeriesFn) -> Result<()> {
        let mut series = Series::default();
        series.metric_name.metric_group = b"c".to_vec();
        series.timestamps = vec![1_000_000];
        series.values = vec![1.0];
        f(&mut series, 0)
    }
}

impl QueryStorage for ThreadCounter {
    fn search(&self, _: &Tracer, _: &SearchQuery, _: &Deadline, _: &PartialResponse) -> Result<Box<dyn SeriesSet>> {
        self.peak.fetch_max(threads(), Ordering::Relaxed);
        Ok(Box::new(OneSeries))
    }

    fn max_workers(&self) -> usize {
        1
    }
}

fn run(q: &str) -> (Vec<f64>, usize) {
    let storage = Arc::new(ThreadCounter::default());
    let ec = EvalConfig {
        start: 1_000_000,
        end: 1_000_000,
        step: 60_000,
        max_points_per_series: 10_000,
        max_series: 1000,
        round_digits: 100,
        storage: Some(storage.clone()),
        ..EvalConfig::new(QueryTenants::for_tests())
    };
    let rv = exec(&Tracer::new(false, format_args!("test")), &ec, q, false).unwrap();
    let values = rv.iter().flat_map(|r| r.values.iter().copied()).collect();
    (values, storage.peak.load(Ordering::Relaxed))
}

#[test]
fn threads_are_bounded() {
    // Every level of the left-nested chain waits for the level below it.
    let (values, peak) = run(&format!("c{}", " or c".repeat(1950)));
    assert_eq!(values, [1.0]);
    assert!(peak <= MAX_THREADS, "`or` chain: {peak} threads");

    let (values, peak) = run(&format!("count(union({}c))", "c,".repeat(1900)));
    assert_eq!(values, [1.0]);
    assert!(peak <= MAX_THREADS, "union: {peak} threads");
}
