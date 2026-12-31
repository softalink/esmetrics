//! A rollup aggregated over many series must not hold the raw samples of all of them.
//!
//! A test binary of its own, since it measures the heap with a global allocator.

use std::alloc::{GlobalAlloc, Layout, System};
use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::Result;
use esm_promql::product::{PartialResponse, QueryTenants};
use esm_promql::promql::{EvalConfig, QueryStorage, SearchQuery, Series, SeriesFn, SeriesSet, exec};
use esm_promql::searchutil::Deadline;
use esm_promql::storage::Tag;
use esm_runtime::querytracer::Tracer;

struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: forwards to the system allocator and only counts the sizes.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
        PEAK.fetch_max(live, Ordering::Relaxed);
        // SAFETY: the caller upholds the contract of `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: `ptr` was returned by `alloc` with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const METRICS: usize = 10;
const HOSTS: usize = 4000;
const WORKERS: usize = 4;
const HOUR: i64 = 3_600_000;
const SCRAPE_INTERVAL: i64 = 60_000;

/// Generates the samples of a series only when a worker asks for it.
struct Generated;

struct GeneratedSet {
    min_timestamp: i64,
    max_timestamp: i64,
}

impl QueryStorage for Generated {
    fn search(&self, _: &Tracer, sq: &SearchQuery, _: &Deadline, _: &PartialResponse) -> Result<Box<dyn SeriesSet>> {
        Ok(Box::new(GeneratedSet { min_timestamp: sq.min_timestamp, max_timestamp: sq.max_timestamp }))
    }

    fn max_workers(&self) -> usize {
        WORKERS
    }
}

impl SeriesSet for GeneratedSet {
    fn len(&self) -> usize {
        METRICS * HOSTS
    }

    fn run_parallel(self: Box<Self>, _: &Tracer, f: &SeriesFn) -> Result<()> {
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..WORKERS)
                .map(|worker_id| {
                    let this = &self;
                    scope.spawn(move || -> Result<()> {
                        let mut series = Series::default();
                        series.metric_name.tags = vec![Tag { key: b"hostname".to_vec(), value: Vec::new() }];
                        for i in (worker_id..this.len()).step_by(WORKERS) {
                            let (metric, host) = (i % METRICS, i / METRICS);
                            series.metric_name.metric_group.clear();
                            write!(series.metric_name.metric_group, "cpu_{metric}")?;
                            let value = &mut series.metric_name.tags[0].value;
                            value.clear();
                            write!(value, "host_{host}")?;
                            series.values.clear();
                            series.timestamps.clear();
                            let mut t = this.min_timestamp;
                            while t <= this.max_timestamp {
                                series.timestamps.push(t);
                                series.values.push(metric as f64);
                                t += SCRAPE_INTERVAL;
                            }
                            f(&mut series, worker_id)?;
                        }
                        Ok(())
                    })
                })
                .collect();
            handles.into_iter().try_for_each(|h| h.join().expect("worker panicked"))
        })
    }
}

#[test]
fn double_groupby_streams_series() {
    let ec = EvalConfig {
        start: 100 * HOUR,
        end: 111 * HOUR,
        step: HOUR,
        max_points_per_series: 1000,
        round_digits: 100,
        storage: Some(Arc::new(Generated)),
        ..EvalConfig::new(QueryTenants::for_tests())
    };
    let qt = Tracer::new(false, format_args!(""));
    let base = LIVE.load(Ordering::Relaxed);
    PEAK.store(base, Ordering::Relaxed);
    let started = std::time::Instant::now();
    let rv = exec(&qt, &ec, "avg(avg_over_time(cpu[1h])) by (__name__, hostname)", false).unwrap();
    let elapsed = started.elapsed();
    let peak = PEAK.load(Ordering::Relaxed) - base;

    assert_eq!(rv.len(), METRICS * HOSTS);
    assert!(rv.iter().all(|ts| ts.values.len() == 12));
    // The samples of all the series take 16 bytes each.
    let samples = METRICS * HOSTS * (12 * HOUR / SCRAPE_INTERVAL) as usize;
    println!("peak heap {} MB, raw samples {} MB, {elapsed:?}", peak >> 20, (samples * 16) >> 20);
    assert!(peak < samples * 16 / 4, "peak heap {peak} bytes");
}
