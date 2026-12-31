//! Queries with many parallel parts must not start a thread for every one of them.
//!
//! A test binary of its own, since it counts the threads of the process.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::Duration;

use anyhow::Result;
use esm_promql::product::{PartialResponse, QueryTenants};
use esm_promql::promql::{EvalConfig, QueryStorage, SearchQuery, Series, SeriesFn, SeriesSet, exec};
use esm_promql::searchutil::Deadline;
use esm_runtime::querytracer::Tracer;

/// The documented limit is 1024 evaluation threads plus the few threads of the test harness.
const MAX_THREADS: usize = 1100;

/// Counts the threads of the process once, while all the searches wait for the result. So no thread has finished yet: the system
/// counts such threads until they are gone, although others may start already.
#[derive(Default)]
struct ThreadCounter {
    searches: AtomicUsize,
    threads: OnceLock<usize>,
}

impl ThreadCounter {
    fn count(&self) -> usize {
        let mut searches = 0;
        // Wait until no further search starts.
        while searches != self.searches.load(Ordering::Relaxed) {
            searches = self.searches.load(Ordering::Relaxed);
            thread::sleep(Duration::from_millis(500));
        }
        esm_testutil::process::thread_names().len()
    }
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
        self.searches.fetch_add(1, Ordering::Relaxed);
        self.threads.get_or_init(|| self.count());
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
    (values, *storage.threads.get().unwrap())
}

#[test]
fn threads_are_bounded() {
    // Every level of the left-nested chain waits for the level below it.
    let (values, threads) = run(&format!("c{}", " or c".repeat(1950)));
    assert_eq!(values, [1.0]);
    assert!(threads <= MAX_THREADS, "`or` chain: {threads} threads");

    let (values, threads) = run(&format!("count(union({}c))", "c,".repeat(1900)));
    assert_eq!(values, [1.0]);
    assert!(threads <= MAX_THREADS, "union: {threads} threads");
}
