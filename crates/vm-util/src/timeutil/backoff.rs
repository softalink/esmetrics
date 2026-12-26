use std::time::Duration;

use crossbeam_channel::{Receiver, RecvTimeoutError};

use super::add_jitter_to_duration;

/// An exponential backoff timer with jitter.
pub struct BackoffTimer {
    min: Duration,
    max: Duration,
    current: Duration,
}

impl BackoffTimer {
    pub fn new(min_delay: Duration, max_delay: Duration) -> Self {
        let min = min_delay.min(max_delay);
        Self { min, max: max_delay, current: min }
    }

    /// Sleeps for the current delay with jitter and doubles the delay for the next call.
    ///
    /// Returns false if `stop` receives a message or gets disconnected.
    pub fn wait(&mut self, stop: &Receiver<()>) -> bool {
        let v = add_jitter_to_duration(self.current);
        self.current = self.current.saturating_mul(2).min(self.max);
        stop.recv_timeout(v) == Err(RecvTimeoutError::Timeout)
    }

    pub fn current_delay(&self) -> Duration {
        self.current
    }

    /// Overrides the current delay, e.g. for respecting `Retry-After` headers.
    pub fn set_delay(&mut self, d: Duration) {
        self.current = d.max(self.min).min(self.max);
    }

    /// Sets the delay back to the minimum.
    pub fn reset(&mut self) {
        self.current = self.min;
    }
}
