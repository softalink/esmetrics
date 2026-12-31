//! The part of Go's `context.Context` needed by the RPC: a deadline and a cancellation.
use std::sync::Arc;
use std::time::Duration;

use esm_runtime::clock;
use parking_lot::{Condvar, Mutex};

/// Why a [`Context`] is done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextError {
    Canceled,
    DeadlineExceeded,
}

impl std::fmt::Display for ContextError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ContextError::Canceled => "context canceled",
            ContextError::DeadlineExceeded => "context deadline exceeded",
        })
    }
}

impl std::error::Error for ContextError {}

#[derive(Default)]
struct Cancel {
    canceled: Mutex<bool>,
    changed: Condvar,
}

/// The context of a request. Clones share the cancellation.
#[derive(Clone)]
pub struct Context {
    /// On `clock::monotonic_nanos`.
    deadline: i64,
    cancel: Arc<Cancel>,
}

impl Context {
    /// `deadline` is a unix timestamp in seconds.
    pub(super) fn with_deadline(deadline: u64) -> Self {
        let left = i128::from(deadline) * 1_000_000_000 - i128::from(clock::now_nanos());
        let left = i64::try_from(left).unwrap_or(i64::MAX);
        Self { deadline: clock::monotonic_nanos().saturating_add(left), cancel: Arc::default() }
    }

    /// The nanoseconds until the deadline, which are negative after it.
    pub fn time_left(&self) -> i64 {
        self.deadline.saturating_sub(clock::monotonic_nanos())
    }

    /// Cancels the request. It has no effect after the deadline, since the first error stays.
    pub(super) fn cancel(&self) {
        if self.time_left() > 0 {
            *self.cancel.canceled.lock() = true;
            self.cancel.changed.notify_all();
        }
    }

    fn error_of(&self, canceled: bool) -> Option<ContextError> {
        if canceled {
            return Some(ContextError::Canceled);
        }
        (self.time_left() <= 0).then_some(ContextError::DeadlineExceeded)
    }

    pub fn err(&self) -> Option<ContextError> {
        self.error_of(*self.cancel.canceled.lock())
    }

    /// Fails if the request must stop. This is the `CancelCheck` of the storage.
    pub fn check(&self) -> anyhow::Result<()> {
        match self.err() {
            None => Ok(()),
            Some(e) => Err(e.into()),
        }
    }

    /// Blocks until the request is canceled or its time is up.
    pub fn wait(&self) -> ContextError {
        let mut canceled = self.cancel.canceled.lock();
        loop {
            if let Some(e) = self.error_of(*canceled) {
                return e;
            }
            let left = Duration::from_nanos(self.time_left().max(0).unsigned_abs());
            self.cancel.changed.wait_for(&mut canceled, left);
        }
    }
}
