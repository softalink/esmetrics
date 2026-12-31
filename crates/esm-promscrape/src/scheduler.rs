//! Runs the scrapes of any number of targets on a bounded number of threads.
//!
//! One thread keeps the timers. A due target is queued for a pool of workers, which grows
//! while scrapes wait for their responses, up to [`MAX_WORKERS`], and shrinks when idle.
//! Each scrape which takes longer than [`STALLED_AFTER`] raises that limit by one, so that hung
//! targets don't delay the healthy ones. A target occupies one worker at most.
//! Like a Go ticker, a target buffers at most one tick while it is being scraped.
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, VecDeque};
use std::sync::{Arc, LazyLock};
use std::thread;
use std::time::Duration;

use esm_runtime::{clock, errorf};
use parking_lot::{Condvar, Mutex};
use xxhash_rust::xxh64::xxh64;

use crate::cluster;
use crate::flags::CLUSTER_NAME;
use crate::scrapework::{METRICS, ScrapeWorker};
use crate::targetstatus::tsm_global;

/// Scrapes mostly wait for the network, so there are many more workers than CPUs.
const MAX_WORKERS: usize = 1024;
/// A scrape which takes this long is taken to wait for its target.
const STALLED_AFTER: Duration = Duration::from_secs(1);
/// How often the pool is checked for stalled scrapes while targets wait for a worker.
const STALL_CHECK_INTERVAL: Duration = Duration::from_millis(100);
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
    /// The start of each scrape in progress, in monotonic nanoseconds, in the order of starting.
    running: BTreeMap<u64, i64>,
    run_seq: u64,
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
                esm_runtime::panicf!("FATAL: cannot start the scrape timer thread: {}", e);
            }
        }
        self.timer_changed.notify_one();
    }

    fn run_timers(&'static self) {
        let mut queue = self.queue.lock();
        loop {
            let now = clock::monotonic_nanos();
            self.replace_stalled(&mut queue, now);
            // Nothing else notices that the scrapes of a full pool have stalled.
            let full = !queue.ready.is_empty() && queue.workers >= MAX_WORKERS;
            match queue.timers.peek() {
                None if !full => self.timer_changed.wait(&mut queue),
                None => {
                    self.timer_changed.wait_for(&mut queue, STALL_CHECK_INTERVAL);
                }
                Some(Reverse(t)) if t.deadline > now => {
                    let mut wait = Duration::from_nanos((t.deadline - now) as u64);
                    if full {
                        wait = wait.min(STALL_CHECK_INTERVAL);
                    }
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
            self.spawn_worker(queue);
        }
        self.work_ready.notify_one();
    }

    /// Adds workers beyond [`MAX_WORKERS`] for the waiting targets, one per stalled scrape.
    fn replace_stalled(&'static self, queue: &mut Queue, now: i64) {
        let waiting = queue.ready.len().saturating_sub(queue.idle);
        if waiting == 0 || queue.workers < MAX_WORKERS {
            return;
        }
        let since = now - STALLED_AFTER.as_nanos() as i64;
        let stalled = queue.running.values().take_while(|&&start| start <= since).count();
        for _ in 0..waiting.min((MAX_WORKERS + stalled).saturating_sub(queue.workers)) {
            self.spawn_worker(queue);
        }
    }

    fn spawn_worker(&'static self, queue: &mut Queue) {
        let builder = thread::Builder::new().name("scraper".into()).stack_size(WORKER_STACK_SIZE);
        match builder.spawn(move || self.run_worker()) {
            Ok(_) => queue.workers += 1,
            Err(e) => errorf!("cannot start a scrape worker thread: {}", e),
        }
    }

    fn run_worker(&'static self) {
        let mut queue = self.queue.lock();
        loop {
            if let Some((task, tick)) = queue.ready.pop_front() {
                queue.run_seq += 1;
                let run = queue.run_seq;
                queue.running.insert(run, clock::monotonic_nanos());
                drop(queue);
                let again = task.scrape(tick);
                queue = self.queue.lock();
                queue.running.remove(&run);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scrapework::ScrapeWork;

    #[test]
    fn hung_targets_do_not_delay_others() {
        // The blocked workers would show up in the thread counts of other tests, so this
        // one runs in a process of its own.
        const CHILD: &str = "VM_PROMSCRAPE_HUNG_TARGETS";
        if std::env::var_os(CHILD).is_none() {
            let name = "scheduler::tests::hung_targets_do_not_delay_others";
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name])
                .env(CHILD, "1")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success() && stdout.contains("1 passed"), "{stdout}");
            return;
        }
        const HUNG: usize = 1100;
        let (release, released) = crossbeam_channel::bounded::<()>(0);
        let (scraped, scrapes) = crossbeam_channel::unbounded();
        let task = |read: crate::scrapework::ReadDataFn| {
            let cfg = ScrapeWork {
                scrape_interval: Duration::from_millis(500),
                max_scrape_size: 1 << 20,
                ..Default::default()
            };
            let worker = ScrapeWorker::new(Arc::new(cfg), "hung", read, Arc::new(|_, _| {}));
            tsm_global().register(&worker);
            start(worker, Box::new(|| {}))
        };
        let hung: Vec<_> = (0..HUNG)
            .map(|_| {
                let released = released.clone();
                task(Box::new(move |_| {
                    let _ = released.recv();
                    Ok(false)
                }))
            })
            .collect();
        // All of them are due within an interval.
        thread::sleep(Duration::from_secs(1));
        let healthy = task(Box::new(move |_| {
            let _ = scraped.send(());
            Ok(false)
        }));
        let res = scrapes.recv_timeout(Duration::from_secs(5));
        drop(release);
        hung.iter().chain([&healthy]).for_each(|t| t.stop(false));
        assert!(res.is_ok(), "the healthy target wasn't scraped");
    }
}
