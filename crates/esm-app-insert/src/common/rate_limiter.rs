//! The ingestion rate limiter of `insert_ctx.go`.
use std::sync::Arc;

use crossbeam_channel::Sender;
use esm_runtime::metrics::get_or_create_counter;
use esm_runtime::ratelimiter::RateLimiter;
use parking_lot::{Mutex, RwLock};

static LIMITER: RwLock<Option<Arc<RateLimiter>>> = RwLock::new(None);
/// Dropping it unblocks the callers of the limiter.
static STOP: Mutex<Option<Sender<()>>> = Mutex::new(None);

/// Limits the ingested samples per second to `max_ingestion_rate`; 0 means no limit.
///
/// Call it before [`crate::init`], and [`stop_ingestion_rate_limiter`] before [`crate::stop`].
pub fn start_ingestion_rate_limiter(max_ingestion_rate: i64) {
    if max_ingestion_rate <= 0 {
        return;
    }
    let reached = get_or_create_counter("vm_max_ingestion_rate_limit_reached_total");
    let (stop_tx, stop_rx) = crossbeam_channel::bounded(0);
    *STOP.lock() = Some(stop_tx);
    *LIMITER.write() = Some(Arc::new(RateLimiter::new(max_ingestion_rate, reached, stop_rx)));
}

/// Unblocks the callers of the ingestion rate limiter.
pub fn stop_ingestion_rate_limiter() {
    STOP.lock().take();
}

pub(super) fn limiter() -> Option<Arc<RateLimiter>> {
    LIMITER.read().clone()
}
