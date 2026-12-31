//! Periodic background tasks.
use std::time::Duration;

use crossbeam_channel::{Receiver, RecvTimeoutError};
use esm_runtime::clock;

/// Bounds the real time wait, so changes of the fake clock are noticed.
const MAX_WAIT: Duration = Duration::from_secs(2);

/// Calls `f` every `period` until the sender for `stop` is dropped.
pub(crate) fn run_periodically(stop: &Receiver<()>, period: Duration, f: impl Fn()) {
    let period = i64::try_from(period.as_nanos()).unwrap_or(i64::MAX);
    let mut deadline = clock::monotonic_nanos().saturating_add(period);
    loop {
        let wait = u64::try_from(deadline.saturating_sub(clock::monotonic_nanos())).unwrap_or(0);
        if stop.recv_timeout(Duration::from_nanos(wait).min(MAX_WAIT)) != Err(RecvTimeoutError::Timeout) {
            return;
        }
        if clock::monotonic_nanos() >= deadline {
            f();
            // Skip missed ticks like time.Ticker does.
            deadline = deadline.saturating_add(period).max(clock::monotonic_nanos());
        }
    }
}
