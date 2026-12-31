//! The limit on client connections over all the listeners of the process.
//!
//! Go has no such limit, but there an idle connection doesn't take a thread. The storage can't go on without
//! files and threads, so connections must not take all of them.
use std::fmt::Display;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use esm_runtime::logger::{LogThrottler, with_throttler};
use esm_runtime::metrics::{Counter, get_or_create_counter};
use esm_runtime::{procutil, throttled_errorf, throttled_warnf};

static TOO_MANY_CONNS: LazyLock<Arc<Counter>> =
    LazyLock::new(|| get_or_create_counter("vm_rejected_conns_total{reason=\"too_many_conns\"}"));
static CANNOT_START_THREAD: LazyLock<Arc<Counter>> =
    LazyLock::new(|| get_or_create_counter("vm_rejected_conns_total{reason=\"cannot_start_thread\"}"));

/// Shows `vm_rejected_conns_total` from the start. Go lacks this metric, so programs which don't call this have it
/// only once a connection was rejected.
pub fn register_rejected_conns_metrics() {
    LazyLock::force(&TOO_MANY_CONNS);
    LazyLock::force(&CANNOT_START_THREAD);
}

static LOGGER: LazyLock<Arc<LogThrottler>> = LazyLock::new(|| with_throttler("rejectedConns", Duration::from_secs(5)));

/// Half of the file descriptors and threads the process may have.
static MAX_SLOTS: LazyLock<usize> =
    LazyLock::new(|| (procutil::open_files_limit().min(procutil::threads_limit()) / 2).max(1));

static USED_SLOTS: AtomicUsize = AtomicUsize::new(0);

/// The part of the limit which is taken by a connection until this is dropped.
pub(super) struct ConnSlots(usize);

impl ConnSlots {
    /// Takes `n` slots, one per file descriptor of the connection. If there are too few of them, this is counted
    /// and logged, and the caller must close the connection.
    pub(super) fn acquire(n: usize, listen_addr: &dyn Display) -> Option<Self> {
        let max = *MAX_SLOTS;
        let take = |used: usize| used.checked_add(n).filter(|&used| used <= max);
        if USED_SLOTS.try_update(Ordering::Relaxed, Ordering::Relaxed, take).is_ok() {
            return Some(Self(n));
        }
        TOO_MANY_CONNS.inc();
        throttled_warnf!(
            LOGGER,
            "closing the connection accepted at {}, since the limit of {} client connections is reached; it is half of \
             the limits on open files and threads, since the storage needs them too; increase them if more connections are needed",
            listen_addr,
            max
        );
        None
    }
}

impl Drop for ConnSlots {
    fn drop(&mut self) {
        USED_SLOTS.fetch_sub(self.0, Ordering::Relaxed);
    }
}

/// Counts and logs a connection which is closed because `err` prevented its thread from starting.
pub fn report_conn_without_thread(listener: impl Display, err: &std::io::Error) {
    CANNOT_START_THREAD.inc();
    throttled_errorf!(LOGGER, "closing the connection accepted by {}: cannot start a thread for it: {}", listener, err);
}
