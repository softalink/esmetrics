//! The only source of time for production code, so tests can control it.
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static FAKE: AtomicBool = AtomicBool::new(false);
static FAKE_NANOS: AtomicI64 = AtomicI64::new(0);
/// How far the fake wall clock is from the fake monotonic clock.
static FAKE_WALL_STEP: AtomicI64 = AtomicI64::new(0);
/// Counts the installed fake clocks, so that a sleeper notices a replaced one. It and `FAKE`
/// change under the lock of `TICK`.
static FAKE_GENERATION: AtomicU64 = AtomicU64::new(0);
static TICK: (Mutex<()>, Condvar) = (Mutex::new(()), Condvar::new());
static FAKE_OWNER: Mutex<()> = Mutex::new(());

/// Nanoseconds since the Unix epoch.
pub fn now_nanos() -> i64 {
    if FAKE.load(Ordering::Relaxed) {
        return FAKE_NANOS.load(Ordering::Acquire).saturating_add(FAKE_WALL_STEP.load(Ordering::Acquire));
    }
    system_nanos()
}

fn system_nanos() -> i64 {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    i64::try_from(elapsed.as_nanos()).unwrap_or(i64::MAX)
}

/// Nanoseconds on a clock which never steps, for deadlines and elapsed time.
///
/// Only differences are meaningful: it starts at the wall time of the first call and then
/// ignores all the changes of the system clock.
pub fn monotonic_nanos() -> i64 {
    static ANCHOR: LazyLock<(i64, Instant)> = LazyLock::new(|| (system_nanos(), Instant::now()));
    if FAKE.load(Ordering::Relaxed) {
        return FAKE_NANOS.load(Ordering::Acquire);
    }
    let elapsed = i64::try_from(ANCHOR.1.elapsed().as_nanos()).unwrap_or(i64::MAX);
    ANCHOR.0.saturating_add(elapsed)
}

/// Milliseconds since the Unix epoch.
pub fn now_millis() -> i64 {
    now_nanos() / 1_000_000
}

/// Seconds since the Unix epoch.
pub fn now_secs() -> u64 {
    (now_nanos() / 1_000_000_000).unsigned_abs()
}

/// [`now_secs`] from the kernel's tick, which may be some milliseconds late but costs a few
/// nanoseconds. For cache bookkeeping on hot paths, as Go's `fasttime`.
pub fn coarse_secs() -> u64 {
    if FAKE.load(Ordering::Relaxed) {
        return now_secs();
    }
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `ts` is valid for the write.
    if unsafe { libc::clock_gettime(libc::CLOCK_REALTIME_COARSE, &raw mut ts) } != 0 {
        return now_secs();
    }
    u64::try_from(ts.tv_sec).unwrap_or_default()
}

/// Sleeps for `d` on the current clock.
pub fn sleep(d: Duration) {
    if !FAKE.load(Ordering::Relaxed) {
        std::thread::sleep(d);
        return;
    }
    let mut guard = TICK.0.lock().unwrap_or_else(PoisonError::into_inner);
    let generation = FAKE_GENERATION.load(Ordering::Relaxed);
    let deadline = monotonic_nanos().saturating_add(i64::try_from(d.as_nanos()).unwrap_or(i64::MAX));
    while FAKE.load(Ordering::Relaxed)
        && FAKE_GENERATION.load(Ordering::Relaxed) == generation
        && monotonic_nanos() < deadline
    {
        guard = TICK.1.wait(guard).unwrap_or_else(PoisonError::into_inner);
    }
}

/// Process-wide fake time for tests. Real time resumes on drop.
pub struct FakeClock {
    _owner: MutexGuard<'static, ()>,
}

impl FakeClock {
    /// Freezes time at `start_nanos` since the Unix epoch.
    pub fn install(start_nanos: i64) -> Self {
        let owner = FAKE_OWNER.lock().unwrap_or_else(PoisonError::into_inner);
        let tick = TICK.0.lock().unwrap_or_else(PoisonError::into_inner);
        FAKE_GENERATION.fetch_add(1, Ordering::Relaxed);
        FAKE_NANOS.store(start_nanos, Ordering::Release);
        FAKE_WALL_STEP.store(0, Ordering::Release);
        FAKE.store(true, Ordering::SeqCst);
        TICK.1.notify_all();
        drop(tick);
        Self { _owner: owner }
    }

    /// Steps the wall clock by `nanos`, as setting the system time does. The monotonic clock stays.
    pub fn step_wall(&self, nanos: i64) {
        FAKE_WALL_STEP.fetch_add(nanos, Ordering::AcqRel);
    }

    /// Moves time forward and wakes every sleeper whose deadline has passed.
    pub fn advance(&self, d: Duration) {
        let _guard = TICK.0.lock().unwrap_or_else(PoisonError::into_inner);
        FAKE_NANOS.fetch_add(i64::try_from(d.as_nanos()).unwrap_or(i64::MAX), Ordering::AcqRel);
        TICK.1.notify_all();
    }
}

impl Drop for FakeClock {
    fn drop(&mut self) {
        let _guard = TICK.0.lock().unwrap_or_else(PoisonError::into_inner);
        FAKE.store(false, Ordering::SeqCst);
        TICK.1.notify_all();
    }
}
