//! `app/vmctl/limiter`: limits the rate of written bytes.
use std::io::{self, Write};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use vm_runtime::{clock, counter};

counter!(BYTES_PROCESSED, "vmctl_limiter_bytes_processed_total");
counter!(THROTTLE_EVENTS_TOTAL, "vmctl_limiter_throttle_events_total");

const SECOND: i64 = 1_000_000_000;

/// Controls the amount of budget that can be spent according to the configured limit.
pub struct Limiter {
    per_second_limit: i64,
    state: Mutex<State>,
}

struct State {
    /// The current budget. It is increased by the limit every second.
    budget: i64,
    /// The next deadline for increasing the budget, in monotonic nanoseconds.
    deadline: i64,
}

impl Limiter {
    pub fn new(per_second_limit: i64) -> Limiter {
        Limiter { per_second_limit, state: Mutex::new(State { budget: 0, deadline: i64::MIN }) }
    }

    /// Blocks for the time needed to process `len` bytes.
    pub fn register(&self, len: usize) {
        let limit = self.per_second_limit;
        if limit <= 0 {
            return;
        }
        let mut state = self.state.lock();
        while state.budget <= 0 {
            let left = state.deadline.saturating_sub(clock::monotonic_nanos());
            if left > 0 {
                clock::sleep(Duration::from_nanos(left.unsigned_abs()));
                THROTTLE_EVENTS_TOTAL.inc();
            }
            state.budget += limit;
            state.deadline = clock::monotonic_nanos() + SECOND;
        }
        state.budget -= len as i64;
        BYTES_PROCESSED.add(len as u64);
    }
}

/// Limits the bytes written per second.
pub struct WriteLimiter<W> {
    writer: W,
    limiter: Arc<Limiter>,
}

impl<W: Write> WriteLimiter<W> {
    pub fn new(writer: W, limiter: Arc<Limiter>) -> Self {
        WriteLimiter { writer, limiter }
    }

    pub fn into_inner(self) -> W {
        self.writer
    }
}

impl<W: Write> Write for WriteLimiter<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.limiter.register(data.len());
        self.writer.write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn throttles_after_the_budget_is_spent() {
        let start = clock::monotonic_nanos();
        let mut w = WriteLimiter::new(Vec::new(), Arc::new(Limiter::new(10)));
        w.write_all(&[0; 10]).unwrap();
        assert!(clock::monotonic_nanos() - start < SECOND);
        w.write_all(&[0; 1]).unwrap();
        assert!(clock::monotonic_nanos() - start >= SECOND);
        assert_eq!(w.into_inner().len(), 11);
    }
}
