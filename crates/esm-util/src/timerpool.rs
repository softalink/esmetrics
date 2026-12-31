//! `lib/timerpool`. Rust needs no timer pooling: a timer is just a channel which fires once.
use std::time::{Duration, Instant};

use crossbeam_channel::Receiver;

/// Returns a channel which receives a message after `d` of real time.
pub fn get(d: Duration) -> Receiver<Instant> {
    crossbeam_channel::after(d)
}

/// Releases a timer obtained via [`get`].
pub fn put(t: Receiver<Instant>) {
    drop(t);
}
