//! Limits on concurrent requests.
use std::time::{Duration, Instant};

use esm_http::Canceler;
use esm_runtime::clock;
use parking_lot::{Condvar, Mutex};

/// How often a waiting request checks whether its client is still there.
const CHECK_INTERVAL: Duration = Duration::from_millis(100);

/// Why a [`Context`] is done.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ContextError {
    DeadlineExceeded,
    Canceled,
}

/// How long the preparation of a request may take, like a Go context with a timeout.
pub struct Context {
    canceler: Canceler,
    /// On the monotonic clock.
    deadline_nanos: i64,
    timeout: Duration,
}

impl Context {
    pub fn new(canceler: Canceler, timeout: Duration) -> Self {
        let nanos = i64::try_from(timeout.as_nanos()).unwrap_or(i64::MAX);
        Context { canceler, deadline_nanos: clock::monotonic_nanos().saturating_add(nanos), timeout }
    }

    /// A context which only ends when the client is gone.
    pub fn without_timeout(canceler: Canceler) -> Self {
        Self::new(canceler, Duration::MAX)
    }

    /// The whole time from the start.
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    fn left(&self) -> Duration {
        let nanos = self.deadline_nanos.saturating_sub(clock::monotonic_nanos());
        Duration::from_nanos(u64::try_from(nanos).unwrap_or(0))
    }

    /// The deadline for socket operations.
    pub fn deadline(&self) -> Instant {
        let now = Instant::now();
        now.checked_add(self.left()).unwrap_or(now + Duration::from_secs(365 * 24 * 3600))
    }

    pub fn err(&self) -> Option<ContextError> {
        if self.canceler.is_canceled() {
            return Some(ContextError::Canceled);
        }
        self.left().is_zero().then_some(ContextError::DeadlineExceeded)
    }
}

/// Allows a limited number of requests at once.
pub(super) struct Limiter {
    capacity: usize,
    current: Mutex<usize>,
    released: Condvar,
}

/// The permission to run a request, until it is dropped.
pub(super) struct Permit<'a>(&'a Limiter);

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        *self.0.current.lock() -= 1;
        self.0.released.notify_one();
    }
}

impl Limiter {
    pub fn new(capacity: usize) -> Self {
        Limiter { capacity, current: Mutex::new(0), released: Condvar::new() }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn current(&self) -> usize {
        *self.current.lock()
    }

    /// Waits for a permission until `ctx` is done.
    pub fn acquire(&self, ctx: &Context) -> Result<Permit<'_>, ContextError> {
        let mut current = self.current.lock();
        while *current >= self.capacity {
            if let Some(err) = ctx.err() {
                // This waiter may have been the one woken for a free slot.
                self.released.notify_one();
                return Err(err);
            }
            self.released.wait_for(&mut current, ctx.left().min(CHECK_INTERVAL));
        }
        *current += 1;
        Ok(Permit(self))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(timeout_millis: u64) -> Context {
        Context::new(Canceler::default(), Duration::from_millis(timeout_millis))
    }

    #[test]
    fn waits_for_a_free_slot() {
        let limiter = Limiter::new(1);
        let permit = limiter.acquire(&context(0)).unwrap();
        assert_eq!((limiter.current(), limiter.capacity()), (1, 1));
        assert_eq!(limiter.acquire(&context(20)).err(), Some(ContextError::DeadlineExceeded));

        let (cancel, canceled) = crossbeam_channel::bounded(0);
        drop(cancel);
        let ctx = Context::new(Canceler::from_channel(canceled), Duration::from_secs(60));
        assert_eq!(limiter.acquire(&ctx).err(), Some(ContextError::Canceled));

        std::thread::scope(|s| {
            let waiter = s.spawn(|| limiter.acquire(&context(60_000)).is_ok());
            std::thread::sleep(Duration::from_millis(20));
            drop(permit);
            assert!(waiter.join().unwrap());
        });
        assert_eq!(limiter.current(), 0);
        assert_eq!(Limiter::new(0).acquire(&context(10)).err(), Some(ContextError::DeadlineExceeded));
    }
}
