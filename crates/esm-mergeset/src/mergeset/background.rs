//! Background work shared by all the tables of the process.
//!
//! Go starts several goroutines per table. Many tables are open at once and most of them are idle, so here
//! a single timer thread watches all the tables, and the work is done by threads which exit when idle.
use std::collections::VecDeque;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use esm_runtime::{cgroup, clock};
use parking_lot::{Condvar, Mutex};

/// How long an idle worker waits for the next job before exiting.
const WORKER_IDLE_TIMEOUT: Duration = Duration::from_secs(5);

/// The longest sleep of the timer thread. New tables may need attention after this time.
const MAX_TIMER_SLEEP: Duration = Duration::from_secs(1);

type Job = Box<dyn FnOnce() + Send>;

struct Workers {
    jobs: VecDeque<Job>,
    idle: usize,
}

static WORKERS: Mutex<Workers> = Mutex::new(Workers { jobs: VecDeque::new(), idle: 0 });
static JOB_ADDED: Condvar = Condvar::new();

/// Runs `job` in the background. Like a goroutine, it always starts without waiting for other jobs.
pub(super) fn spawn(job: impl FnOnce() + Send + 'static) {
    let mut workers = WORKERS.lock();
    workers.jobs.push_back(Box::new(job));
    if workers.idle >= workers.jobs.len() {
        JOB_ADDED.notify_one();
    } else {
        std::thread::spawn(run_worker);
    }
}

fn run_worker() {
    let mut workers = WORKERS.lock();
    loop {
        while let Some(job) = workers.jobs.pop_front() {
            drop(workers);
            job();
            workers = WORKERS.lock();
        }
        workers.idle += 1;
        let timed_out = JOB_ADDED.wait_for(&mut workers, WORKER_IDLE_TIMEOUT).timed_out();
        workers.idle -= 1;
        if timed_out && workers.jobs.is_empty() {
            return;
        }
    }
}

/// Something with periodic tasks.
pub(super) trait Ticker: Send + Sync {
    /// Starts the tasks which are due at `now` on the monotonic clock, and returns when to call it again.
    ///
    /// It delays the tasks of all the other tickers, so it must not block.
    fn tick(self: Arc<Self>, now: i64) -> i64;
}

struct Tickers {
    list: Vec<Arc<dyn Ticker>>,
    is_timer_running: bool,
}

static TICKERS: Mutex<Tickers> = Mutex::new(Tickers { list: Vec::new(), is_timer_running: false });

/// Calls [`Ticker::tick`] periodically until [`unregister`]. The first call may happen in a second.
pub(super) fn register(ticker: Arc<dyn Ticker>) {
    let mut tickers = TICKERS.lock();
    tickers.list.push(ticker);
    if !tickers.is_timer_running {
        tickers.is_timer_running = true;
        std::thread::spawn(run_timer);
    }
}

/// Once this returns, the ticker isn't called anymore.
pub(super) fn unregister(ticker: &Arc<dyn Ticker>) {
    TICKERS.lock().list.retain(|t| !std::ptr::addr_eq(Arc::as_ptr(t), Arc::as_ptr(ticker)));
}

fn run_timer() {
    loop {
        let mut tickers = TICKERS.lock();
        if tickers.list.is_empty() {
            tickers.is_timer_running = false;
            return;
        }
        let now = clock::monotonic_nanos();
        let next = tickers.list.iter().map(|t| Arc::clone(t).tick(now)).min().unwrap_or(now);
        drop(tickers);
        let wait = Duration::from_nanos(u64::try_from(next.saturating_sub(now)).unwrap_or(0));
        // The lower bound prevents from a busy loop on bogus intervals. This is a sleep in real time, since a fake
        // clock may be replaced by another one with an earlier time, which never reaches the end of the sleep.
        std::thread::sleep(wait.clamp(Duration::from_millis(1), MAX_TIMER_SLEEP));
    }
}

/// Counts running jobs.
#[derive(Default)]
pub(super) struct JobCounter {
    running: Mutex<usize>,
    finished: Condvar,
}

impl JobCounter {
    pub(super) fn add(&self) {
        *self.running.lock() += 1;
    }

    pub(super) fn done(&self) {
        *self.running.lock() -= 1;
        self.finished.notify_all();
    }

    /// Waits until there are no running jobs.
    pub(super) fn wait(&self) {
        let mut running = self.running.lock();
        while *running > 0 {
            self.finished.wait(&mut running);
        }
    }
}

/// Limits the concurrency over the whole process.
pub(super) struct Limiter {
    free: Mutex<usize>,
    released: Condvar,
    pub(super) concurrency: usize,
}

/// In-memory parts are processed by up to the number of CPU cores of threads, since it is CPU-bound.
pub(super) static INMEMORY_PARTS_LIMITER: LazyLock<Limiter> = LazyLock::new(|| Limiter::new(cgroup::available_cpus()));

/// At least 4 file merges are allowed, so small parts are merged while big merges are in progress.
pub(super) static FILE_PARTS_LIMITER: LazyLock<Limiter> =
    LazyLock::new(|| Limiter::new(cgroup::available_cpus().max(4)));

impl Limiter {
    fn new(concurrency: usize) -> Self {
        Self { free: Mutex::new(concurrency), released: Condvar::new(), concurrency }
    }

    /// Runs `f` as soon as the concurrency permits. `f` must not call it again for the same limiter.
    pub(super) fn run<T>(&self, f: impl FnOnce() -> T) -> T {
        struct Permit<'a>(&'a Limiter);
        impl Drop for Permit<'_> {
            fn drop(&mut self) {
                *self.0.free.lock() += 1;
                self.0.released.notify_one();
            }
        }

        let mut free = self.free.lock();
        while *free == 0 {
            self.released.wait(&mut free);
        }
        *free -= 1;
        drop(free);
        let _permit = Permit(self);
        f()
    }

    /// Runs `f` for every task in parallel and returns the results in any order.
    pub(super) fn run_all<T: Send, R: Send>(&self, tasks: Vec<T>, f: impl Fn(T) -> R + Sync) -> Vec<R> {
        if tasks.len() <= 1 {
            return tasks.into_iter().map(|task| self.run(|| f(task))).collect();
        }
        let workers = tasks.len().min(self.concurrency);
        let results = Mutex::new(Vec::with_capacity(tasks.len()));
        let tasks = Mutex::new(tasks.into_iter());
        let work = || {
            loop {
                let Some(task) = tasks.lock().next() else { return };
                let result = self.run(|| f(task));
                results.lock().push(result);
            }
        };
        std::thread::scope(|s| {
            for _ in 1..workers {
                s.spawn(work);
            }
            work();
        });
        results.into_inner()
    }
}
