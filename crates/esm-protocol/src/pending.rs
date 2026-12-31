//! Counts the received data which isn't processed yet, so that a flush can include it. Go has nothing like this.
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use esm_runtime::clock;

/// The open TCP connections of the line protocols, and the blocks passed to the unmarshal workers.
static PENDING: AtomicUsize = AtomicUsize::new(0);

/// Data which is pending until this is dropped.
pub(crate) struct Pending(());

impl Pending {
    pub(crate) fn new() -> Self {
        PENDING.fetch_add(1, Ordering::SeqCst);
        Self(())
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        PENDING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Waits until the received data is processed, up to `max_wait`.
///
/// This is the best effort for clients which get no response, or get it before the data is processed: a connection which isn't accepted within the
/// first step is missed, and with connections which stay open, or a constant stream of data, it takes `max_wait`.
pub fn wait(max_wait: Duration) {
    const STEP: Duration = Duration::from_millis(5);
    let deadline = Instant::now() + max_wait;
    loop {
        // The first step gives new connections the time to be accepted.
        clock::sleep(STEP);
        if PENDING.load(Ordering::SeqCst) == 0 || Instant::now() >= deadline {
            return;
        }
    }
}
