//! Helpers for tests of other crates.
use std::io::Write;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

mod fs;
pub mod process;

pub use fs::symlink;

/// Runs `f`, and aborts the test binary if this takes longer than `limit`, the time limit of the Go test.
///
/// A panic isn't enough: scoped threads are joined while unwinding, so a deadlock would hang the test anyway.
pub fn with_go_timeout<T>(limit: Duration, f: impl FnOnce() -> T) -> T {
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
