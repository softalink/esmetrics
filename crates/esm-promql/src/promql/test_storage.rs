//! An in-memory storage for tests.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::Result;
use esm_runtime::querytracer::Tracer;
use metricsql::compile_regexp_anchored;
use parking_lot::Mutex;

use crate::product::PartialResponse;
use crate::promql::series_source::{QueryStorage, SearchQuery, Series, SeriesFn, SeriesSet};
use crate::searchutil::Deadline;
use crate::storage::{MetricName, TagFilter};

/// A storage for queries which must not reach it.
pub(crate) struct NoStorage;

impl QueryStorage for NoStorage {
    fn search(&self, _: &Tracer, sq: &SearchQuery, _: &Deadline, _: &PartialResponse) -> Result<Box<dyn SeriesSet>> {
        panic!("unexpected storage search: {sq:?}")
    }

    fn max_workers(&self) -> usize {
        4
    }
}

/// The stored series with sorted samples.
pub(crate) struct Stored {
    pub metric_name: MetricName,
    pub values: Vec<f64>,
    pub timestamps: Vec<i64>,
}

fn matches(mn: &MetricName, f: &TagFilter) -> bool {
    let value: &[u8] = if f.key.is_empty() { &mn.metric_group } else { mn.get_tag_value(&f.key) };
    let ok = if f.is_regexp {
        let re = std::str::from_utf8(&f.value).expect("regexp");
        compile_regexp_anchored(re).expect("regexp").is_match(&String::from_utf8_lossy(value))
    } else {
        value == f.value
    };
    ok != f.is_negative
}

pub(crate) struct MemStorage {
    series: Arc<Vec<Stored>>,
    workers: usize,
    /// The queries passed to `search`.
    pub queries: Mutex<Vec<SearchQuery>>,
}

impl MemStorage {
    pub fn new(series: Vec<Stored>, workers: usize) -> Self {
        Self { series: Arc::new(series), workers, queries: Mutex::default() }
    }
}

struct MemSeriesSet {
    series: Arc<Vec<Stored>>,
    found: Vec<usize>,
    min_timestamp: i64,
    max_timestamp: i64,
    workers: usize,
}

impl QueryStorage for MemStorage {
    fn search(&self, _: &Tracer, sq: &SearchQuery, _: &Deadline, _: &PartialResponse) -> Result<Box<dyn SeriesSet>> {
        self.queries.lock().push(sq.clone());
        let found = (0..self.series.len())
            .filter(|&i| {
                let s = &self.series[i];
                sq.tag_filterss.iter().any(|tfs| tfs.iter().all(|f| matches(&s.metric_name, f)))
                    && s.timestamps.iter().any(|&t| t >= sq.min_timestamp && t <= sq.max_timestamp)
            })
            .collect();
        Ok(Box::new(MemSeriesSet {
            series: self.series.clone(),
            found,
            min_timestamp: sq.min_timestamp,
            max_timestamp: sq.max_timestamp,
            workers: self.workers,
        }))
    }

    fn max_workers(&self) -> usize {
        self.workers
    }
}

impl SeriesSet for MemSeriesSet {
    fn len(&self) -> usize {
        self.found.len()
    }

    fn run_parallel(self: Box<Self>, _: &Tracer, f: &SeriesFn) -> Result<()> {
        let next = AtomicUsize::new(0);
        let error = Mutex::new(None);
        std::thread::scope(|scope| {
            for worker_id in 0..self.workers {
                let (this, next, error) = (&self, &next, &error);
                scope.spawn(move || {
                    let mut series = Series::default();
                    while let Some(&i) = this.found.get(next.fetch_add(1, Ordering::Relaxed)) {
                        let s = &this.series[i];
                        let from = s.timestamps.partition_point(|&t| t < this.min_timestamp);
                        let to = s.timestamps.partition_point(|&t| t <= this.max_timestamp);
                        series.metric_name.copy_from(&s.metric_name);
                        series.values.clear();
                        series.values.extend_from_slice(&s.values[from..to]);
                        series.timestamps.clear();
                        series.timestamps.extend_from_slice(&s.timestamps[from..to]);
                        if let Err(err) = f(&mut series, worker_id) {
                            error.lock().get_or_insert(err);
                        }
                    }
                });
            }
        });
        error.into_inner().map_or(Ok(()), Err)
    }
}
