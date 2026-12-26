//! `Results.RunParallel`: unpacking the found series and passing them to a callback.
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, ScopedJoinHandle};

use anyhow::Result;
use parking_lot::Mutex;
use vm_app_storage::StorageHold;
use vm_promql::promql::{SeriesFn, SeriesSet};
use vm_promql::searchutil::Deadline;
use vm_runtime::counter;
use vm_runtime::querytracer::Tracer;
use vm_storage::storage::block_ref::PartRef;
use vm_storage::storage::time::TimeRange;
use vm_util::atomicutil::CachePadded;

use super::max_workers;
use super::search::FoundSeries;
use super::tmp_blocks_file::TmpBlocksFile;
use super::unpack::Buffers;
use crate::metric::histogram;

histogram!(ROWS_READ_PER_SERIES, "vm_rows_read_per_series");
histogram!(ROWS_READ_PER_QUERY, "vm_rows_read_per_query");
histogram!(SERIES_READ_PER_QUERY, "vm_series_read_per_query");
counter!(METRIC_ROWS_SKIPPED, r#"vm_metric_rows_skipped_total{name="vmselect"}"#);

/// The number of samples worth an additional thread. Unpacking and processing them takes much
/// longer than starting a thread.
const MIN_SAMPLES_PER_THREAD: usize = 32 * 1024;
/// The fixed cost of processing a series, in samples.
const SERIES_COST: usize = 256;

/// The result of a search. Dropping it releases the storage.
pub struct Results {
    pub(super) tr: TimeRange,
    pub(super) found: FoundSeries,
    pub(super) tbf: TmpBlocksFile,
    pub(super) parts: Vec<PartRef>,
    pub(super) deadline: Deadline,
    // It must be dropped after `parts`, since the storage cannot be closed while they are in use.
    pub(super) _hold: StorageHold,
}

/// The state shared by the threads of [`Results::run_parallel`].
struct Shared<'a> {
    f: &'a SeriesFn<'a>,
    /// The number of series taken from the queue of every worker. The queue of the worker `id`
    /// consists of the series `id, id + workers, id + 2*workers, ...`
    queues: Vec<CachePadded<AtomicUsize>>,
    threads: usize,
    must_stop: AtomicBool,
    /// The failed series with the lowest index. Other errors are likely the same.
    first_err: Mutex<Option<(usize, anyhow::Error)>>,
}

impl Shared<'_> {
    /// Takes the next series of the queue.
    fn next_series(&self, queue: usize, series_count: usize) -> Option<usize> {
        let taken = &self.queues[queue].0;
        let series = |n: usize| queue + n * self.queues.len();
        // The load prevents from needless writes to the finished queues of other workers.
        if self.must_stop.load(Ordering::Relaxed) || series(taken.load(Ordering::Relaxed)) >= series_count {
            return None;
        }
        Some(series(taken.fetch_add(1, Ordering::Relaxed))).filter(|&i| i < series_count)
    }

    fn fail(&self, series: usize, e: anyhow::Error) {
        self.must_stop.store(true, Ordering::Relaxed);
        let mut first_err = self.first_err.lock();
        if first_err.as_ref().is_none_or(|(i, _)| series < *i) {
            *first_err = Some((series, e));
        }
    }
}

/// What a thread has processed.
#[derive(Default)]
struct Stats {
    /// The number of samples per series.
    samples: Vec<u32>,
    rows_skipped: u64,
}

impl Stats {
    fn total(&self, from: usize) -> u64 {
        self.samples[from..].iter().map(|&n| u64::from(n)).sum()
    }
}

impl Results {
    /// The number of threads worth starting for the given number of `workers`.
    pub(super) fn threads_count(&self, workers: usize) -> usize {
        let cost = self.found.samples.saturating_add(self.found.len().saturating_mul(SERIES_COST));
        workers.min(cost / MIN_SAMPLES_PER_THREAD + 1)
    }

    fn process(&self, qt: &Tracer, f: &SeriesFn) -> (Vec<Stats>, Result<()>) {
        let series_count = self.found.len();
        if series_count == 0 {
            return (Vec::new(), Ok(()));
        }
        // Every worker has its own queue, like in Go, since the queue of a series defines the order
        // of results. A thread serves several queues if there is too little work for more threads.
        let workers = max_workers().min(series_count);
        let shared = Shared {
            f,
            queues: (0..workers).map(|_| CachePadded::default()).collect(),
            threads: self.threads_count(workers),
            must_stop: AtomicBool::new(false),
            first_err: Mutex::new(None),
        };
        let stats = thread::scope(|scope| {
            let mut handles = Vec::with_capacity(shared.threads - 1);
            for id in 1..shared.threads {
                let qt = qt.new_child(format_args!("worker #{id}"));
                let (shared, worker_qt) = (&shared, qt.clone());
                let worker = move || {
                    let stats = self.run_worker(&worker_qt, shared, id);
                    worker_qt.done();
                    stats
                };
                match thread::Builder::new().name("vmselect-worker".to_owned()).spawn_scoped(scope, worker) {
                    Ok(handle) => handles.push(handle),
                    Err(e) => {
                        // The running threads take over the work.
                        qt.donef(format_args!("cannot start the thread: {e}"));
                        break;
                    }
                }
            }
            let own_qt = qt.new_child(format_args!("worker #0"));
            let own = self.run_worker(&own_qt, &shared, 0);
            own_qt.done();
            let join = |h: ScopedJoinHandle<'_, Stats>| h.join().unwrap_or_else(|e| std::panic::resume_unwind(e));
            [own].into_iter().chain(handles.into_iter().map(join)).collect()
        });
        (stats, shared.first_err.into_inner().map_or(Ok(()), |(_, e)| Err(e)))
    }

    fn run_worker(&self, qt: &Tracer, shared: &Shared, id: usize) -> Stats {
        let mut b = Buffers::get();
        let mut stats = Stats::default();
        // Perform own work at first.
        let queues = shared.queues.len();
        // A lone thread starts with the last queue, since the Go scheduler runs the goroutine started
        // last at first. This is visible as the first series of a response to `metric[d]`.
        let last = (shared.threads == 1).then_some(queues - 1);
        for queue in last.into_iter().chain((id..queues).step_by(shared.threads)) {
            self.drain_queue(shared, queue, queue, &mut b, &mut stats);
        }
        let own = stats.samples.len();
        qt.printf(format_args!("own work processed: series={own}, samples={}", stats.total(0)));
        // Then help others with the remaining work.
        for queue in (1..queues).map(|i| (id + i) % queues).filter(|queue| queue % shared.threads != id) {
            self.drain_queue(shared, queue, id, &mut b, &mut stats);
        }
        qt.printf(format_args!(
            "others work processed: series={}, samples={}",
            stats.samples.len() - own,
            stats.total(own)
        ));
        b.recycle();
        stats
    }

    fn drain_queue(&self, shared: &Shared, queue: usize, worker_id: usize, b: &mut Buffers, stats: &mut Stats) {
        while let Some(i) = shared.next_series(queue, self.found.len()) {
            if let Err(e) = self.process_series(shared.f, i, worker_id, b, stats) {
                shared.fail(i, e);
            }
        }
    }

    fn process_series(
        &self,
        f: &SeriesFn,
        i: usize,
        worker_id: usize,
        b: &mut Buffers,
        stats: &mut Stats,
    ) -> Result<()> {
        if let Some(e) = self.deadline.err() {
            return Err(e);
        }
        let rows_skipped = self.unpack(i, b).map_err(|e| e.context("error during time series unpacking"))?;
        let samples = b.series.timestamps.len();
        stats.samples.push(u32::try_from(samples).unwrap_or(u32::MAX));
        stats.rows_skipped += rows_skipped as u64;
        if samples > 0 { f(&mut b.series, worker_id) } else { Ok(()) }
    }
}

impl SeriesSet for Results {
    fn len(&self) -> usize {
        self.found.len()
    }

    /// The threads belong to the call, so `f` may block for long.
    fn run_parallel(self: Box<Self>, qt: &Tracer, f: &SeriesFn) -> Result<()> {
        let qt = qt.new_child(format_args!("parallel process of fetched data"));
        let (stats, result) = self.process(&qt, f);
        let mut samples_total = 0;
        let mut rows_skipped = 0;
        for s in &stats {
            samples_total += s.total(0);
            rows_skipped += s.rows_skipped;
            s.samples.iter().for_each(|&n| ROWS_READ_PER_SERIES.update(f64::from(n)));
        }
        ROWS_READ_PER_QUERY.update(samples_total as f64);
        SERIES_READ_PER_QUERY.update(self.found.len() as f64);
        METRIC_ROWS_SKIPPED.add(rows_skipped);
        qt.donef(format_args!("series={}, samples={samples_total}", self.found.len()));
        result
    }
}
