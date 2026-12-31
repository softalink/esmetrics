//! What Go's `context.Context` does for requests to the storage nodes.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context as _, Result};
use esm_promql::promql::CanceledError;
use esm_promql::searchutil::Deadline;
use esm_rpc::esselectapi::{self, ContextError};
use esm_runtime::clock;

/// Who limits the time of the request and may cancel it.
#[derive(Clone)]
enum Source {
    /// A client of the HTTP server.
    Http(Deadline),
    /// Another `vmselect`.
    Rpc(esselectapi::Context),
}

/// The deadline and the cancellation of a request. It is passed to the threads which talk to the storage nodes.
#[derive(Clone)]
pub struct RequestContext {
    source: Source,
    /// Set when the results of the threads aren't needed anymore.
    is_stopped: Arc<AtomicBool>,
}

impl From<&Deadline> for RequestContext {
    fn from(deadline: &Deadline) -> Self {
        Self { source: Source::Http(deadline.clone()), is_stopped: Arc::default() }
    }
}

impl From<&esselectapi::Context> for RequestContext {
    fn from(ctx: &esselectapi::Context) -> Self {
        Self { source: Source::Rpc(ctx.clone()), is_stopped: Arc::default() }
    }
}

impl RequestContext {
    /// Returns a context which is also canceled by dropping the returned guard.
    pub(super) fn with_stop(&self) -> (Self, StopGuard) {
        let is_stopped = Arc::<AtomicBool>::default();
        (Self { source: self.source.clone(), is_stopped: Arc::clone(&is_stopped) }, StopGuard(is_stopped))
    }

    /// Returns the error of a request which must stop. [`is_canceled`] tells the cause.
    pub(super) fn err(&self) -> Option<anyhow::Error> {
        if self.is_stopped.load(Ordering::Relaxed) {
            return Some(CanceledError.into());
        }
        match &self.source {
            Source::Http(deadline) => deadline.err(),
            Source::Rpc(ctx) => ctx.err().map(Into::into),
        }
    }

    pub(super) fn check(&self) -> Result<()> {
        self.err().map_or(Ok(()), Err)
    }

    /// Fails before a request which has no time to be processed.
    pub(super) fn check_before(&self, what: &str) -> Result<()> {
        self.check().with_context(|| format!("context error before {what}"))
    }

    /// The nanoseconds until the deadline, which are negative after it.
    pub(super) fn time_left(&self) -> i64 {
        match &self.source {
            Source::Http(deadline) => {
                let left = i128::from(deadline.deadline_timestamp()) * 1_000_000_000 - i128::from(clock::now_nanos());
                // The nanoseconds of a century, so the sum with the current time doesn't overflow.
                left.clamp(-MAX_TIME_LEFT, MAX_TIME_LEFT) as i64
            }
            Source::Rpc(ctx) => ctx.time_left().clamp(-MAX_TIME_LEFT as i64, MAX_TIME_LEFT as i64),
        }
    }
}

const MAX_TIME_LEFT: i128 = 100 * 365 * 24 * 3600 * 1_000_000_000;

/// Stops the threads of a request when dropped.
pub(super) struct StopGuard(Arc<AtomicBool>);

impl StopGuard {
    pub(super) fn stop(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl Drop for StopGuard {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Whether the error is caused by the cancellation of the request.
pub(super) fn is_canceled(err: &anyhow::Error) -> bool {
    err.chain().any(|e| e.is::<CanceledError>() || e.downcast_ref() == Some(&ContextError::Canceled))
}
