//! The only source of time for production code, so tests can control it.
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static FAKE: AtomicBool = AtomicBool::new(false);
static FAKE_NANOS: AtomicI64 = AtomicI64::new(0);
static TICK: (Mutex<()>, Condvar) = (Mutex::new(()), Condvar::new());
static FAKE_OWNER: Mutex<()> = Mutex::new(());

/// Nanoseconds since the Unix epoch.
pub fn now_nanos() -> i64 {
    if FAKE.load(Ordering::Relaxed) {
        return FAKE_NANOS.load(Ordering::Acquire);
    }
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    i64::try_from(elapsed.as_nanos()).unwrap_or(i64::MAX)
}

/// Milliseconds since the Unix epoch.
pub fn now_millis() -> i64 {
    now_nanos() / 1_000_000
}

/// Seconds since the Unix epoch.
pub fn now_secs() -> u64 {
    (now_nanos() / 1_000_000_000).unsigned_abs()
}

/// Sleeps for `d` on the current clock.
pub fn sleep(d: Duration) {
    if !FAKE.load(Ordering::Relaxed) {
        std::thread::sleep(d);
        return;
    }
    let deadline = now_nanos().saturating_add(i64::try_from(d.as_nanos()).unwrap_or(i64::MAX));
    let mut guard = TICK.0.lock().unwrap_or_else(PoisonError::into_inner);
    while FAKE.load(Ordering::Relaxed) && now_nanos() < deadline {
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
        FAKE_NANOS.store(start_nanos, Ordering::Release);
        FAKE.store(true, Ordering::SeqCst);
        Self { _owner: owner }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_clock_controls_now_and_sleep() {
        let clock = FakeClock::install(5_000_000_000);
        assert_eq!(now_secs(), 5);
        let sleeper = std::thread::spawn(|| {
            sleep(Duration::from_secs(10));
            now_secs()
        });
        while !sleeper.is_finished() {
            clock.advance(Duration::from_secs(1));
            std::thread::yield_now();
        }
        assert!(sleeper.join().unwrap() >= 15);
        drop(clock);
        assert!(now_secs() > 1_700_000_000);
    }
}
