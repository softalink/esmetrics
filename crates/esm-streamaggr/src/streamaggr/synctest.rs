//! The part of Go's `testing/synctest` needed by the tests of this package.
//! Only one [`Bubble`] exists at a time, and the threads of the package run inside it.
use std::sync::atomic::Ordering;
use std::time::Duration;

use esm_runtime::clock::{self, FakeClock};

use super::sched::{CHANGED, FAKE, SCHED, Sched, Stop};

/// 2000-01-01 00:00:00 UTC, where the clock of a synctest bubble starts.
pub const EPOCH_NANOS: i64 = 946_684_800 * 1_000_000_000;

/// A fake clock, which the owning thread moves forward while the other threads are blocked.
pub struct Bubble {
    clock: FakeClock,
}

impl Bubble {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        let clock = FakeClock::install(EPOCH_NANOS);
        *SCHED.lock() = Sched::default();
        FAKE.store(true, Ordering::SeqCst);
        Self { clock }
    }

    /// Go's `synctest.Wait`: waits until every thread of the package is blocked.
    pub fn wait(&self) {
        let mut s = SCHED.lock();
        while s.running > 0 {
            let timeout = CHANGED.wait_for(&mut s, Duration::from_secs(30));
            assert!(!timeout.timed_out(), "synctest: {} threads don't block", s.running);
        }
    }

    /// Sleeps until `nanos` since the Unix epoch, waking the other threads at their deadlines.
    pub fn sleep_until(&self, nanos: i64) {
        loop {
            self.wait();
            let mut s = SCHED.lock();
            let now = clock::monotonic_nanos();
            let target = now.max(nanos);
            let next = s.sleepers.values().map(|&(deadline, _)| deadline).min().filter(|&d| d <= target);
            let to = next.unwrap_or(target);
            self.clock.advance(Duration::from_nanos((to - now).max(0).unsigned_abs()));
            if next.is_none() {
                return;
            }
            s.wake(|deadline, _| deadline <= to);
            CHANGED.notify_all();
        }
    }

    pub fn sleep(&self, d: Duration) {
        self.sleep_until(clock::now_nanos() + i64::try_from(d.as_nanos()).unwrap_or(i64::MAX));
    }
}

impl Drop for Bubble {
    fn drop(&mut self) {
        FAKE.store(false, Ordering::SeqCst);
        SCHED.lock().sleepers.clear();
        CHANGED.notify_all();
    }
}

/// `time.Sleep` for a thread of the package, such as one running a push callback.
pub fn sleep(d: Duration) {
    Stop::new().sleep(d);
}
