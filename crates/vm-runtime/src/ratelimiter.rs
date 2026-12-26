//! `lib/ratelimiter`: a per-second limit on arbitrary resources.
use std::sync::Arc;
use std::time::Duration;

use crossbeam_channel::{Receiver, RecvTimeoutError};
use parking_lot::Mutex;

use crate::metrics::Counter;

struct Budget {
    budget: i64,
    deadline_nanos: i64,
}

/// Limits the per-second rate of the resources passed to [`RateLimiter::register`].
pub struct RateLimiter {
    per_second_limit: i64,
    stop: Receiver<()>,
    state: Mutex<Budget>,
    limit_reached: Arc<Counter>,
}

impl RateLimiter {
    /// Closing the channel of `stop` unblocks `register` calls. A limit of 0 or less disables limiting.
    pub fn new(per_second_limit: i64, limit_reached: Arc<Counter>, stop: Receiver<()>) -> Self {
        Self { per_second_limit, stop, state: Mutex::new(Budget { budget: 0, deadline_nanos: 0 }), limit_reached }
    }

    /// Registers `count` resources, blocking while the limit is exceeded.
    pub fn register(&self, count: i64) {
        let limit = self.per_second_limit;
        if limit <= 0 {
            return;
        }
        let mut s = self.state.lock();
        while s.budget <= 0 {
            let wait = s.deadline_nanos.saturating_sub(crate::clock::monotonic_nanos());
            if wait > 0 {
                self.limit_reached.inc();
                match self.stop.recv_timeout(Duration::from_nanos(wait.unsigned_abs())) {
                    Err(RecvTimeoutError::Timeout) => {}
                    _ => return,
                }
            }
            s.budget = s.budget.saturating_add(limit);
            s.deadline_nanos = crate::clock::monotonic_nanos().saturating_add(1_000_000_000);
        }
        s.budget = s.budget.saturating_sub(count);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_until_stopped() {
        let (tx, rx) = crossbeam_channel::bounded(0);
        let reached = Arc::new(Counter::default());
        let rl = RateLimiter::new(10, Arc::clone(&reached), rx);
        rl.register(25);
        assert_eq!(reached.get(), 0);
        drop(tx);
        // The budget is exhausted, but the closed stop channel unblocks the call.
        rl.register(1);
        assert_eq!(reached.get(), 1);
    }
}
