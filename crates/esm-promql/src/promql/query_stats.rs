//! Stats of a query evaluation (`query_stats.go`).
//!
//! The multitenant auth token of Go is nil in the single-node version, so it isn't kept.
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use parking_lot::Mutex;

use crate::promql::eval_config::EvalConfig;

#[derive(Default)]
pub struct QueryStats {
    /// The time the query took to execute.
    pub execution_duration: Mutex<Option<Duration>>,
    /// The number of series fetched from storage or cache.
    pub series_fetched: AtomicI64,
    /// The estimated memory consumption of the query.
    pub memory_usage: AtomicI64,

    pub query: String,
    pub query_type: &'static str,
    pub start: i64,
    pub end: i64,
    pub step: i64,
}

impl QueryStats {
    pub fn new(query: &str, ec: &EvalConfig) -> Self {
        Self {
            query: query.to_owned(),
            query_type: if ec.start == ec.end { "instant" } else { "range" },
            start: ec.start,
            end: ec.end,
            step: ec.step,
            ..Self::default()
        }
    }

    pub fn add_series_fetched(&self, n: usize) {
        self.series_fetched.fetch_add(n as i64, Ordering::Relaxed);
    }

    /// `start_nanos` is a [`esm_runtime::clock::monotonic_nanos`] reading.
    pub fn add_execution_time(&self, start_nanos: i64) {
        let d = esm_runtime::clock::monotonic_nanos().saturating_sub(start_nanos);
        *self.execution_duration.lock() = Some(Duration::from_nanos(d.max(0) as u64));
    }

    pub fn add_memory_usage(&self, memory_usage: i64) {
        self.memory_usage.store(memory_usage, Ordering::Relaxed);
    }

    pub fn memory_usage(&self) -> i64 {
        self.memory_usage.load(Ordering::Relaxed)
    }
}
