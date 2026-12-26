//! Runs the scrapes of any number of targets on a bounded number of threads.
//!
//! One thread keeps the timers. A due target is queued for a pool of workers, which grows
//! while scrapes wait for their responses, up to [`MAX_WORKERS`], and shrinks when idle.
//! Like a Go ticker, a target buffers at most one tick while it is being scraped.
use std::cmp::Reverse;
use std::collections::{BinaryHeap, VecDeque};
use std::sync::{Arc, LazyLock};
use std::thread;
use std::time::Duration;

use parking_lot::{Condvar, Mutex};
use vm_runtime::{clock, errorf};
use xxhash_rust::xxh64::xxh64;

use crate::cluster;
use crate::flags::CLUSTER_NAME;
use crate::scrapework::{METRICS, ScrapeWorker};
use crate::targetstatus::tsm_global;

/// Scrapes mostly wait for the network, so there are many more workers than CPUs.
const MAX_WORKERS: usize = 1024;
const WORKER_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const WORKER_STACK_SIZE: usize = 512 << 10;

/// A scheduled target.
pub(crate) struct Task {
    pub worker: Arc<ScrapeWorker>,
    state: Mutex<TaskState>,
    on_stop: Box<dyn Fn() + Send + Sync>,
}

#[derive(Default)]
struct TaskState {
    /// Queued or being scraped.
    busy: bool,
    /// The one tick which arrived while busy, in Unix nanoseconds.
    pending_tick: Option<i64>,
    stopped: bool,
    /// Unix nanoseconds of the previous tick; `None` before the first scrape.
    prev_tick: Option<i64>,
    /// The sample timestamp, in Unix milliseconds.
    timestamp: i64,
}

/// The time to the first scrape, which spreads the targets over the interval.
///
/// The offset depends on the URL and the labels, so that it survives restarts, and on the
/// cluster name and member, so that replicas scrape at different times.
fn first_delay(worker: &ScrapeWorker, now_nanos: i64) -> u64 {
    let cfg = worker.config();
    let interval = (cfg.scrape_interval.as_nanos() as u64).max(1);
    let now = now_nanos.max(0) as u64;
    let align = if cfg.scrape_offset.is_zero() { cfg.scrape_align_interval } else { cfg.scrape_interval };
    if align.is_zero() {
        let key = format!(
            "clusterName={}, clusterMemberID={}, ScrapeURL={}, Labels={}",
            CLUSTER_NAME.get(),
            cluster::member_id(),
            cfg.scrape_url,
            cfg.labels
        );
        let h = xxh64(key.as_bytes(), 0);
        let mut delay = (interval as f64 * (h as f64 / 18_446_744_073_709_551_616.0)) as u64;
        let offset = now % interval;
        if delay < offset {
            delay += interval;
        }
        delay - offset
    } else {
        let d = align.as_nanos() as u64;
        (d - now % d + cfg.scrape_offset.as_nanos() as u64) % interval
    }
}

struct Timer {
    /// Monotonic nanoseconds.
    deadline: i64,
    seq: u64,
    task: Arc<Task>,
}

impl PartialEq for Timer {
    fn eq(&self, o: &Self) -> bool {
        (self.deadline, self.seq) == (o.deadline, o.seq)
    }
}

impl Eq for Timer {}

impl PartialOrd for Timer {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}

impl Ord for Timer {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        (self.deadline, self.seq).cmp(&(o.deadline, o.seq))
    }
}

#[derive(Default)]
struct Queue {
    timers: BinaryHeap<Reverse<Timer>>,
    seq: u64,
    timer_thread: bool,
    ready: VecDeque<(Arc<Task>, i64)>,
    workers: usize,
    idle: usize,
}

#[derive(Default)]
struct Scheduler {
    queue: Mutex<Queue>,
    timer_changed: Condvar,
    work_ready: Condvar,
}

static SCHEDULER: LazyLock<Scheduler> = LazyLock::new(Scheduler::default);

/// Schedules the scrapes of `worker`; `on_stop` runs when it is stopped.
pub(crate) fn start(worker: Arc<ScrapeWorker>, on_stop: Box<dyn Fn() + Send + Sync>) -> Arc<Task> {
    let delay = first_delay(&worker, clock::now_nanos());
    let task = Arc::new(Task { worker, state: Mutex::default(), on_stop });
    let deadline = clock::monotonic_nanos().saturating_add(delay as i64);
    SCHEDULER.add_timer(&mut SCHEDULER.queue.lock(), deadline, Arc::clone(&task));
    task
}

impl Task {
    /// Stops the scrapes. `send_markers` is false on shutdown.
    ///
    /// Waits for the processing of a scrape in progress, but not for a response.
    pub(crate) fn stop(&self, send_markers: bool) {
        let scraped = {
            let mut state = self.state.lock();
            if std::mem::replace(&mut state.stopped, true) {
                return;
            }
            state.prev_tick.is_some()
        };
        // Like Go, a target which was never scraped sends no markers.
        self.worker.finish(send_markers && scraped, clock::now_millis());
        tsm_global().unregister(&self.worker);
        (self.on_stop)();
    }
}

impl Scheduler {
    fn add_timer(&'static self, queue: &mut Queue, deadline: i64, task: Arc<Task>) {
        queue.seq += 1;
        let seq = queue.seq;
        queue.timers.push(Reverse(Timer { deadline, seq, task }));
        if !queue.timer_thread {
            queue.timer_thread = true;
            if let Err(e) = thread::Builder::new().name("scrape-timer".into()).spawn(move || self.run_timers()) {
                vm_runtime::panicf!("FATAL: cannot start the scrape timer thread: {}", e);
            }
        }
        self.timer_changed.notify_one();
    }

    fn run_timers(&'static self) {
        let mut queue = self.queue.lock();
        loop {
            let now = clock::monotonic_nanos();
            match queue.timers.peek() {
                None => self.timer_changed.wait(&mut queue),
                Some(Reverse(t)) if t.deadline > now => {
                    let wait = Duration::from_nanos((t.deadline - now) as u64);
                    self.timer_changed.wait_for(&mut queue, wait);
                }
                Some(_) => {
                    let Some(Reverse(timer)) = queue.timers.pop() else { continue };
                    self.tick(&mut queue, timer, now);
                }
            }
        }
    }

    fn tick(&'static self, queue: &mut Queue, timer: Timer, now: i64) {
        let task = timer.task;
        let tick = clock::now_nanos();
        {
            let mut state = task.state.lock();
            if state.stopped {
                return;
            }
            if !state.busy {
                state.busy = true;
                queue.ready.push_back((Arc::clone(&task), tick));
                self.wake_worker(queue);
            } else if state.pending_tick.is_none() {
                state.pending_tick = Some(tick);
            }
        }
        let interval = (task.worker.config().scrape_interval.as_nanos() as i64).max(1);
        // Ticks which are already due are dropped, as a ticker does.
        let periods = (now - timer.deadline).max(0) / interval + 1;
        let deadline = timer.deadline.saturating_add(periods.saturating_mul(interval));
        self.add_timer(queue, deadline, task);
    }

    fn wake_worker(&'static self, queue: &mut Queue) {
        if queue.ready.len() > queue.idle && queue.workers < MAX_WORKERS {
            let builder = thread::Builder::new().name("scraper".into()).stack_size(WORKER_STACK_SIZE);
            match builder.spawn(move || self.run_worker()) {
                Ok(_) => queue.workers += 1,
                Err(e) => errorf!("cannot start a scrape worker thread: {}", e),
            }
        }
        self.work_ready.notify_one();
    }

    fn run_worker(&'static self) {
        let mut queue = self.queue.lock();
        loop {
            if let Some((task, tick)) = queue.ready.pop_front() {
                drop(queue);
                let again = task.scrape(tick);
                queue = self.queue.lock();
                // At the back, so that a slow target doesn't keep a worker to itself.
                if let Some(tick) = again {
                    queue.ready.push_back((task, tick));
                }
                continue;
            }
            queue.idle += 1;
            let timed_out = self.work_ready.wait_for(&mut queue, WORKER_IDLE_TIMEOUT).timed_out();
            queue.idle -= 1;
            if timed_out && queue.ready.is_empty() {
                queue.workers -= 1;
                return;
            }
        }
    }
}

impl Task {
    /// Scrapes for the tick at `tick` Unix nanoseconds; returns the next tick if one is due.
    fn scrape(&self, tick: i64) -> Option<i64> {
        let interval = self.worker.config().scrape_interval;
        let tick_msecs = tick / 1_000_000;
        let (timestamp, real_timestamp) = {
            let mut state = self.state.lock();
            if state.stopped {
                return None;
            }
            match state.prev_tick.replace(tick) {
                None => state.timestamp = tick_msecs,
                Some(prev) => {
                    let interval_msecs = interval.as_millis() as i64;
                    state.timestamp += interval_msecs;
                    let elapsed = ((tick - prev) as f64 / (interval.as_nanos() as f64).max(1.0)).round() as i64;
                    if elapsed > 1 {
                        METRICS.missed.add_int64(elapsed - 1);
                    }
                    // A too big jitter moves the timestamps.
                    let diff = (tick_msecs - state.timestamp).abs() as f64;
                    if diff > 0.0 && diff / interval_msecs as f64 > 0.1 {
                        state.timestamp = tick_msecs;
                    }
                }
            }
            (state.timestamp, tick_msecs)
        };
        self.worker.scrape_and_log_error(&self.worker, timestamp, real_timestamp);
        let mut state = self.state.lock();
        let next = state.pending_tick.take().filter(|_| !state.stopped);
        state.busy = next.is_some();
        next
    }
}
