//! Helpers for tests of other crates.
use std::io::Write;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

/// Go's limits are for a machine which runs a single test binary. Here the tests of a crate share the CPUs, and they
/// are built with fewer optimizations.
const LIMIT_MULTIPLIER: u32 = 10;

/// Runs `f`, and aborts the test binary if this takes longer than the limit from the Go test times 10.
///
/// A panic isn't enough: scoped threads are joined while unwinding, so a deadlock would hang the test anyway.
pub fn with_go_timeout<T>(go_timeout: Duration, f: impl FnOnce() -> T) -> T {
    let limit = go_timeout * LIMIT_MULTIPLIER;
    let test = std::thread::current().name().unwrap_or("unknown test").to_owned();
    // Dropping `_done` stops the watchdog, also if `f` panics.
    let (_done, rx) = channel::<()>();
    std::thread::spawn(move || {
        if rx.recv_timeout(limit) == Err(RecvTimeoutError::Timeout) {
            // Unlike eprintln, this isn't captured by the test harness, which won't have a chance to print it.
            let _ = writeln!(std::io::stderr(), "{test}: timeout: still running after {limit:?}");
            std::process::abort();
        }
    });
    f()
}
