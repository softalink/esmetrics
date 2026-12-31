//! Blocking waits and threads of the flushers.
//!
//! Go tests these under `testing/synctest`, which advances a fake clock only when every goroutine
//! is blocked. To allow the same, all the waits go through this module: in test mode (see
//! [`super::synctest`]) it counts the running threads and keeps the deadlines of the blocked ones.
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::thread::{JoinHandle, Scope};
use std::time::Duration;

use esm_runtime::{cgroup, clock, warnf};
use parking_lot::{Condvar, Mutex};

pub(super) static FAKE: AtomicBool = AtomicBool::new(false);

fn is_fake() -> bool {
    FAKE.load(Ordering::SeqCst)
}

#[derive(Default)]
pub(super) struct Sched {
    /// The number of threads which aren't blocked. The test driver isn't counted.
    pub running: usize,
    /// Blocked threads by their id: the monotonic deadline and the id of the stop signal.
    pub sleepers: BTreeMap<u64, (i64, u64)>,
}

pub(super) static SCHED: Mutex<Sched> = Mutex::new(Sched { running: 0, sleepers: BTreeMap::new() });
pub(super) static CHANGED: Condvar = Condvar::new();
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

impl Sched {
    /// Marks the sleepers selected by `pred` as running.
    pub fn wake(&mut self, pred: impl Fn(i64, u64) -> bool) {
        let before = self.sleepers.len();
        self.sleepers.retain(|_, &mut (deadline, stop)| !pred(deadline, stop));
        self.running += before - self.sleepers.len();
    }
}

/// A stop signal which interrupts timed waits; Go's `stopCh`.
pub(super) struct Stop {
    id: u64,
    stopped: Mutex<bool>,
    cv: Condvar,
}

impl Stop {
    pub fn new() -> Self {
        Self { id: NEXT_ID.fetch_add(1, Ordering::Relaxed), stopped: Mutex::new(false), cv: Condvar::new() }
    }

    pub fn stop(&self) {
        *self.stopped.lock() = true;
        self.cv.notify_all();
        if is_fake() {
            SCHED.lock().wake(|_, stop| stop == self.id);
            CHANGED.notify_all();
        }
    }

    pub fn is_stopped(&self) -> bool {
        *self.stopped.lock()
    }

    /// Waits until [`clock::monotonic_nanos`] reaches `deadline`. Returns false if stopped.
    pub fn wait_until(&self, deadline: i64) -> bool {
        if is_fake() {
            return self.fake_wait_until(deadline);
        }
        let mut stopped = self.stopped.lock();
        loop {
            if *stopped {
                return false;
            }
            let left = deadline.saturating_sub(clock::monotonic_nanos());
            if left <= 0 {
                return true;
            }
            self.cv.wait_for(&mut stopped, Duration::from_nanos(left.unsigned_abs()));
        }
    }

    fn fake_wait_until(&self, deadline: i64) -> bool {
        let mut s = SCHED.lock();
        // `stop` sets the flag before taking SCHED, so it can't be missed here.
        if self.is_stopped() {
            return false;
        }
        if clock::monotonic_nanos() >= deadline {
            return true;
        }
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        s.sleepers.insert(id, (deadline, self.id));
        s.running = s.running.saturating_sub(1);
        CHANGED.notify_all();
        while s.sleepers.contains_key(&id) {
            CHANGED.wait(&mut s);
        }
        !self.is_stopped()
    }

    /// Sleeps for `d` unless stopped.
    pub fn sleep(&self, d: Duration) {
        if !d.is_zero() {
            let nanos = i64::try_from(d.as_nanos()).unwrap_or(i64::MAX);
            self.wait_until(clock::monotonic_nanos().saturating_add(nanos));
        }
    }
}

/// Go's `time.Ticker`: ticks missed by a slow receiver collapse into the first one.
pub(super) struct Ticker {
    next: i64,
    period: i64,
}

impl Ticker {
    pub fn new(period: i64) -> Self {
        Self { next: clock::monotonic_nanos().saturating_add(period), period }
    }

    /// Waits for the next tick and returns the wall time it was scheduled at, in nanoseconds.
    /// Returns `None` if stopped.
    pub fn tick(&mut self, stop: &Stop) -> Option<i64> {
        if !stop.wait_until(self.next) {
            return None;
        }
        let now = clock::monotonic_nanos();
        let scheduled = self.next;
        self.next += self.period;
        if self.next <= now {
            self.next += ((now - self.next) / self.period + 1) * self.period;
        }
        Some(clock::now_nanos() - (now - scheduled))
    }
}

/// Converts a wall clock deadline into a monotonic one.
pub(super) fn monotonic_deadline(wall_nanos: i64) -> i64 {
    clock::monotonic_nanos().saturating_add(wall_nanos.saturating_sub(clock::now_nanos()))
}

/// Marks the current thread as finished on drop.
struct Running(bool);

impl Running {
    /// Must be called by the spawning thread.
    fn new() -> Self {
        let fake = is_fake();
        if fake {
            SCHED.lock().running += 1;
        }
        Self(fake)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if self.0 {
            let mut s = SCHED.lock();
            s.running = s.running.saturating_sub(1);
            CHANGED.notify_all();
        }
    }
}

/// Starts a flusher thread.
pub(super) fn spawn(name: &str, f: impl FnOnce() + Send + 'static) -> std::io::Result<JoinHandle<()>> {
    let running = Running::new();
    std::thread::Builder::new().name(name.to_owned()).spawn(move || {
        let _running = running;
        f();
    })
}

/// The workers of one [`run_workers`] call.
#[derive(Default)]
struct Group {
    pending: usize,
    parent_waits: bool,
}

/// The helper threads of all the [`run_workers`] calls of the process.
static HELPERS: AtomicUsize = AtomicUsize::new(0);

/// The right to run one helper thread. There is one less than CPUs, since the callers work too.
/// Go bounds all the concurrent flushes with one channel of the same size.
struct Permit;

impl Permit {
    fn take() -> Option<Self> {
        let limit = cgroup::available_cpus().saturating_sub(1);
        let taken = HELPERS.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| (n < limit).then(|| n + 1));
        taken.ok().map(|_| Self)
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        HELPERS.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Starts a helper in `scope`; false if the thread couldn't be created.
fn spawn_helper<'s>(scope: &'s Scope<'s, '_>, f: impl FnOnce() + Send + 's) -> bool {
    let spawned = std::thread::Builder::new().name("streamaggr-help".to_owned()).spawn_scoped(scope, f);
    spawned.inspect_err(|e| warnf!("cannot start a stream aggregation flush thread: {}", e)).is_ok()
}

/// Runs `f` on the calling thread and on up to `n - 1` helper threads, and waits for all of them.
/// `f` must share its work between however many threads run it: there are fewer helpers, or none,
/// while other calls use them.
pub(super) fn run_workers(n: usize, f: impl Fn() + Sync) {
    // Not waiting for a permit: a call always progresses on its own thread.
    let permits: Vec<Permit> = (1..n).map_while(|_| Permit::take()).collect();
    if permits.is_empty() {
        f();
        return;
    }
    if !is_fake() {
        std::thread::scope(|s| {
            let f = &f;
            for permit in permits {
                spawn_helper(s, move || {
                    let _permit = permit;
                    f();
                });
            }
            f();
        });
        return;
    }
    // The parent is a flusher thread here, so it is counted as running.
    let group = Arc::new(Mutex::new(Group { pending: permits.len(), parent_waits: false }));
    SCHED.lock().running += permits.len();
    std::thread::scope(|s| {
        for permit in permits {
            let group = Arc::clone(&group);
            let f = &f;
            let finished = Arc::clone(&group);
            let started = spawn_helper(s, move || {
                let _permit = permit;
                f();
                finish_helper(&finished);
            });
            if !started {
                finish_helper(&group);
            }
        }
        f();
        let mut s = SCHED.lock();
        let mut g = group.lock();
        if g.pending > 0 {
            g.parent_waits = true;
            s.running = s.running.saturating_sub(1);
            CHANGED.notify_all();
        }
    });
}

fn finish_helper(group: &Mutex<Group>) {
    let mut s = SCHED.lock();
    let mut g = group.lock();
    g.pending -= 1;
    // The last worker hands its running slot over to the waiting parent.
    if !(g.pending == 0 && g.parent_waits) {
        s.running = s.running.saturating_sub(1);
        CHANGED.notify_all();
    }
}
