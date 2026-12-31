//! The limit on concurrent queries, and what is done for every query: measuring its duration and recording its error.
use std::time::Duration;

use anyhow::anyhow;
use crossbeam_channel::{Receiver, Sender};
use esm_http::httpserver::{
    Request, ResponseWriter, errorf, get_quoted_remote_addr, get_request_uri, log_http_error, with_status_code,
};
use esm_promql::searchutil::get_max_query_duration;
use esm_runtime::gofmt::{Quoted, format_duration};
use esm_runtime::metrics::{self, Counter};
use esm_runtime::querytracer::Tracer;
use esm_runtime::{clock, flag, infof, warnf};

use super::counters;
use crate::metric::histogram;
use crate::prometheus::{Args, StartTime, is_canceled};

flag!(LOG_SLOW_QUERY_DURATION: Duration, "search.logSlowQueryDuration", Duration::from_secs(5),
    "Log queries with execution time exceeding this value. Zero disables slow query logging. See also -search.logQueryMemoryUsage");

histogram!(REQUEST_DURATION, "vmselect_request_duration_seconds");

/// How often a waiting request checks whether its client is still there.
const CANCEL_CHECK_INTERVAL: Duration = Duration::from_millis(10);

/// The limiter with the limits of `-search.maxConcurrentRequests` and `-search.maxQueueDuration`.
pub(super) struct Limiter {
    max_concurrent_requests: usize,
    max_queue_duration: Duration,
    limit_tx: Sender<()>,
    limit_rx: Receiver<()>,
}

impl Limiter {
    /// Creates the limiter and its metrics.
    pub(super) fn new(max_concurrent_requests: usize, max_queue_duration: Duration) -> Self {
        let (limit_tx, limit_rx) = crossbeam_channel::bounded(max_concurrent_requests);
        metrics::register_gauge("vm_concurrent_select_capacity", move || max_concurrent_requests as f64);
        let current = limit_rx.clone();
        metrics::register_gauge("vm_concurrent_select_current", move || current.len() as f64);
        Self { max_concurrent_requests, max_queue_duration, limit_tx, limit_rx }
    }
}

/// A slot of the concurrency limiter, released when dropped.
pub(super) struct Slot<'a>(&'a Receiver<()>);

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        // The slot was taken by sending into the channel, so there is a value.
        let _ = self.0.try_recv();
    }
}

/// The time since `start`, which is on `clock::monotonic_nanos`.
fn elapsed(start: i64) -> Duration {
    Duration::from_nanos(u64::try_from(clock::monotonic_nanos() - start).unwrap_or(0))
}

/// Waits for a slot of the limiter. Returns `None` if the request is finished without one.
pub(super) fn wait_for_slot<'a>(
    limiter: &'a Limiter,
    qt: &Tracer,
    start: StartTime,
    w: &mut ResponseWriter,
    r: &mut Request,
) -> Option<Slot<'a>> {
    if limiter.limit_tx.try_send(()).is_ok() {
        return Some(Slot(&limiter.limit_rx));
    }
    // Waiting for a while resolves short bursts of requests.
    counters::CONCURRENCY_LIMIT_REACHED.inc();
    let d = get_max_query_duration(&Args::new(r)).min(limiter.max_queue_duration);
    let waiting_since = clock::monotonic_nanos();
    loop {
        let left = d.saturating_sub(elapsed(waiting_since));
        if limiter.limit_tx.send_timeout((), left.min(CANCEL_CHECK_INTERVAL)).is_ok() {
            qt.printf(format_args!(
                "wait in queue because -search.maxConcurrentRequests={} concurrent requests are executed",
                limiter.max_concurrent_requests
            ));
            return Some(Slot(&limiter.limit_rx));
        }
        if r.is_canceled() {
            let remote_addr = get_quoted_remote_addr(r);
            let request_uri = get_request_uri(r);
            infof!(
                "client has canceled the request after {:.3} seconds: remoteAddr={}, requestURI: {}",
                elapsed(start.monotonic_nanos).as_secs_f64(),
                remote_addr,
                Quoted(&request_uri)
            );
            return None;
        }
        if left.is_zero() {
            break;
        }
    }
    counters::CONCURRENCY_LIMIT_TIMEOUT.inc();
    let err = anyhow!(
        "couldn't start executing the request in {:.3} seconds, since -search.maxConcurrentRequests={} concurrent requests \
         are executed. Possible solutions: to reduce query load; to add more compute resources to the server; \
         to increase -search.maxQueueDuration={}; to increase -search.maxQueryDuration; to increase -search.maxConcurrentRequests",
        d.as_secs_f64(),
        limiter.max_concurrent_requests,
        format_duration(limiter.max_queue_duration)
    );
    w.set_header("Retry-After", "10");
    errorf(w, r, &with_status_code(err, 429));
    None
}

pub(super) fn log_if_slow(start: i64, r: &mut Request) {
    let limit = *LOG_SLOW_QUERY_DURATION.get();
    let d = elapsed(start);
    if limit.is_zero() || d < limit {
        return;
    }
    let remote_addr = get_quoted_remote_addr(r);
    let request_uri = get_request_uri(r);
    warnf!(
        "slow query according to -search.logSlowQueryDuration={}: remoteAddr={}, duration={:.3} seconds; requestURI: {}",
        format_duration(limit),
        remote_addr,
        d.as_secs_f64(),
        Quoted(&request_uri)
    );
    counters::SLOW_QUERIES.inc();
}

/// Counts and logs the error of a request. Canceled requests are neither counted nor logged,
/// but the error must be sent for them too: otherwise the response looks successful to clients
/// which are still there, as during a shutdown.
pub(super) fn record_request_error(r: &mut Request, err: &anyhow::Error, counter: &Counter) {
    if is_canceled(err) {
        return;
    }
    counter.inc();
    log_http_error(r, &format!("{err:#}"));
}

/// Updates the histogram of the request durations when dropped.
pub(super) struct DurationUpdater(pub(super) StartTime);

impl Drop for DurationUpdater {
    fn drop(&mut self) {
        REQUEST_DURATION.update_duration(self.0.monotonic_nanos);
    }
}
