//! The storage side of query evaluation, implemented by `app/vmselect/netstorage`.
//!
//! Queries never receive all the raw samples at once: [`SeriesSet::run_parallel`] hands the
//! series to a callback one at a time per worker, so the memory needed for samples is bounded
//! by the number of workers.

use std::sync::Arc;

use anyhow::Result;
use esm_runtime::querytracer::Tracer;

use crate::product::{PartialResponse, QueryTenants};
use crate::searchutil::Deadline;
use crate::storage::{MetricName, TagFilter};

/// The series to search for (`storage.SearchQuery`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchQuery {
    pub tenants: QueryTenants,
    pub min_timestamp: i64,
    pub max_timestamp: i64,
    /// Series matching any of the filter sets are returned.
    pub tag_filterss: Vec<Vec<TagFilter>>,
    /// The maximum number of series.
    pub max_metrics: usize,
    /// Series with this label are updates of the series without it. There are no updates if it is empty.
    pub merge_label: Arc<str>,
}

/// The limit of a query without one.
const DEFAULT_MAX_METRICS: usize = 2_000_000_000;

impl SearchQuery {
    /// `storage.NewSearchQuery`: a negative start is clamped to 0 and a zero `max_metrics`
    /// means the default.
    pub fn new(
        tenants: QueryTenants,
        min_timestamp: i64,
        max_timestamp: i64,
        tag_filterss: Vec<Vec<TagFilter>>,
        max_metrics: usize,
    ) -> Self {
        let max_metrics = if max_metrics == 0 { DEFAULT_MAX_METRICS } else { max_metrics };
        Self {
            tenants,
            min_timestamp: min_timestamp.max(0),
            max_timestamp,
            tag_filterss,
            max_metrics,
            merge_label: Arc::default(),
        }
    }
}

/// A single series with its raw samples (`netstorage.Result`).
///
/// The callback of [`SeriesSet::run_parallel`] may modify it. The implementation is expected
/// to reuse the buffers for the following series of the same worker.
#[derive(Debug, Default)]
pub struct Series {
    pub metric_name: MetricName,
    /// Sorted by timestamp, like `timestamps`.
    pub values: Vec<f64>,
    pub timestamps: Vec<i64>,
}

/// Processes a series on the worker with the given id, which is below
/// [`QueryStorage::max_workers`]. A worker processes one series at a time.
///
/// Like Go, give the series `i` to the worker `i % workers`, so that unsorted results and sums
/// of aggregates come out in the same order.
pub type SeriesFn<'a> = dyn Fn(&mut Series, usize) -> Result<()> + Sync + 'a;

/// The series found by a search (`netstorage.Results`). Dropping it cancels the search.
///
/// The implementation must check [`Deadline::err`] of the search while it reads and unpacks the
/// data, and return that error if it stops early. It must never return partial results as
/// successful ones, since they may get cached.
pub trait SeriesSet {
    /// The number of series.
    fn len(&self) -> usize;

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Calls `f` for every series on up to [`QueryStorage::max_workers`] threads and returns
    /// the first error.
    fn run_parallel(self: Box<Self>, qt: &Tracer, f: &SeriesFn) -> Result<()>;
}

pub trait QueryStorage: Send + Sync {
    /// Searches the series of `sq` (`netstorage.ProcessSearchQuery`). The deadline also
    /// applies to the following [`SeriesSet::run_parallel`].
    /// `partial` is set if the found series may be incomplete.
    fn search(
        &self,
        qt: &Tracer,
        sq: &SearchQuery,
        deadline: &Deadline,
        partial: &PartialResponse,
    ) -> Result<Box<dyn SeriesSet>>;

    /// `netstorage.MaxWorkers()`: the number of threads a single query may use. Must be positive.
    fn max_workers(&self) -> usize;
}
