//! Port of `app/vmselect/main.go`: the lifecycle of the select layer and the routing of its
//! HTTP requests.
use std::sync::Arc;
use std::time::Duration;

use anyhow::anyhow;
use crossbeam_channel::{Receiver, Sender};
use parking_lot::RwLock;
use vm_http::httpserver::{
    Request, ResponseWriter, errorf, get_quoted_remote_addr, get_request_uri, log_http_error, with_status_code,
};
use vm_http::httputil;
use vm_promql::promql::rollup_result_cache::{init_rollup_result_cache, stop_rollup_result_cache};
use vm_promql::searchutil::get_max_query_duration;
use vm_runtime::gofmt::{Quoted, format_duration};
use vm_runtime::metrics::{self, Counter};
use vm_runtime::querytracer::Tracer;
use vm_runtime::{clock, flag, flagutil, infof, warnf};

use crate::metric::histogram;
use crate::netstorage::{NetStorage, init_tmp_blocks_dir};
use crate::prometheus::{Args, StartTime, is_canceled};
use crate::vmalertproxy::Proxy;
use crate::vmui;

mod counters;
mod dynamic;
mod graphite;
mod static_routes;

flag!(DELETE_AUTH_KEY: flagutil::Password, "deleteAuthKey", flagutil::Password::new("deleteAuthKey"),
    "authKey for metrics' deletion via /api/v1/admin/tsdb/delete_series and /tags/delSeries. It could be passed via authKey query arg. It overrides -httpAuth.*");
flag!(METRIC_NAMES_STATS_RESET_AUTH_KEY: flagutil::Password, "metricNamesStatsResetAuthKey", flagutil::Password::new("metricNamesStatsResetAuthKey"),
    "authKey for resetting metric names usage cache via /api/v1/admin/status/metric_names_stats/reset. It overrides -httpAuth.*. See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#track-ingested-metrics-usage");
flag!(RESET_CACHE_AUTH_KEY: flagutil::Password, "search.resetCacheAuthKey", flagutil::Password::new("search.resetCacheAuthKey"),
    "Optional authKey for resetting rollup cache via /internal/resetRollupResultCache call. It could be passed via authKey query arg. It overrides -httpAuth.*");
flag!(LOG_SLOW_QUERY_DURATION: Duration, "search.logSlowQueryDuration", Duration::from_secs(5),
    "Log queries with execution time exceeding this value. Zero disables slow query logging. See also -search.logQueryMemoryUsage");
flag!(VMALERT_PROXY_URL: String, "vmalert.proxyURL", String::new(),
    "Optional URL for proxying requests to vmalert. For example, if -vmalert.proxyURL=http://vmalert:8880 , then alerting API requests such as /api/v1/rules from Grafana will be proxied to http://vmalert:8880/api/v1/rules . See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#vmalert");

histogram!(REQUEST_DURATION, "vmselect_request_duration_seconds");

/// How often a waiting request checks whether its client is still there.
const CANCEL_CHECK_INTERVAL: Duration = Duration::from_millis(10);

/// The state between [`init`] and [`stop`].
struct State {
    ns: Arc<NetStorage>,
    max_concurrent_requests: usize,
    max_queue_duration: Duration,
    limit_tx: Sender<()>,
    limit_rx: Receiver<()>,
    vmui_config: String,
    vmalert: Option<Proxy>,
}

static STATE: RwLock<Option<Arc<State>>> = RwLock::new(None);

/// Hides the secret flags of this crate. It must be called before the flags are logged.
pub fn init_secret_flags() {
    flagutil::register_secret_flag("vmalert.proxyURL");
}

/// Initializes the select layer. `vm_app_storage::init` must have been called.
pub fn init(max_concurrent_requests: usize, max_queue_duration: Duration) {
    let data_path = vm_app_storage::data_path();
    let tmp_dir = format!("{data_path}/tmp");
    vm_fs::fs::must_remove_dir_contents(&tmp_dir);
    init_tmp_blocks_dir(&tmp_dir);
    init_rollup_result_cache(format!("{data_path}/cache/rollupResult"));

    let (limit_tx, limit_rx) = crossbeam_channel::bounded(max_concurrent_requests);
    metrics::register_gauge("vm_concurrent_select_capacity", move || max_concurrent_requests as f64);
    let current = limit_rx.clone();
    metrics::register_gauge("vm_concurrent_select_current", move || current.len() as f64);

    let proxy = Proxy::new(VMALERT_PROXY_URL.get());
    let state = State {
        ns: Arc::new(NetStorage::new(vm_app_storage::storage())),
        max_concurrent_requests,
        max_queue_duration,
        limit_tx,
        limit_rx,
        vmui_config: vmui::config(proxy.is_some()),
        vmalert: proxy,
    };
    *STATE.write() = Some(Arc::new(state));
}

/// Stops the select layer. The HTTP server must have been stopped already, and
/// `vm_app_storage::stop` must be called afterwards.
pub fn stop() {
    *STATE.write() = None;
    stop_rollup_result_cache();
}

/// A slot of the concurrency limiter, released when dropped.
struct Slot<'a>(&'a Receiver<()>);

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
fn wait_for_slot<'a>(
    state: &'a State,
    qt: &Tracer,
    start: StartTime,
    w: &mut ResponseWriter,
    r: &mut Request,
) -> Option<Slot<'a>> {
    if state.limit_tx.try_send(()).is_ok() {
        return Some(Slot(&state.limit_rx));
    }
    // Waiting for a while resolves short bursts of requests.
    counters::CONCURRENCY_LIMIT_REACHED.inc();
    let d = get_max_query_duration(&Args::new(r)).min(state.max_queue_duration);
    let waiting_since = clock::monotonic_nanos();
    loop {
        let left = d.saturating_sub(elapsed(waiting_since));
        if state.limit_tx.send_timeout((), left.min(CANCEL_CHECK_INTERVAL)).is_ok() {
            qt.printf(format_args!(
                "wait in queue because -search.maxConcurrentRequests={} concurrent requests are executed",
                state.max_concurrent_requests
            ));
            return Some(Slot(&state.limit_rx));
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
        state.max_concurrent_requests,
        format_duration(state.max_queue_duration)
    );
    w.set_header("Retry-After", "10");
    errorf(w, r, &with_status_code(err, 429));
    None
}

fn log_if_slow(start: i64, r: &mut Request) {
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
fn record_request_error(r: &mut Request, err: &anyhow::Error, counter: &Counter) {
    if is_canceled(err) {
        return;
    }
    counter.inc();
    log_http_error(r, &format!("{err:#}"));
}

/// Updates the histogram of the request durations when dropped.
struct DurationUpdater(StartTime);

impl Drop for DurationUpdater {
    fn drop(&mut self) {
        REQUEST_DURATION.update_duration(self.0.monotonic_nanos);
    }
}

/// Serves the paths of `vmselect`. Returns false for the other ones.
pub fn request_handler(w: &mut ResponseWriter, r: &mut Request) -> bool {
    let Some(state) = STATE.read().clone() else { return false };
    let mut path = r.path().replace("//", "/");
    // The prefixes give path compatibility with the cluster version.
    // See https://docs.victoriametrics.com/victoriametrics/cluster-victoriametrics/#url-format
    for prefix in ["/prometheus/", "/graphite/"] {
        if path.starts_with(prefix) {
            path.drain(..prefix.len() - 1);
            break;
        }
    }

    if static_routes::handle(&state, w, r, &path) {
        return true;
    }

    // The other requests may take much time and resources.
    let start = StartTime::now();
    let _duration = DurationUpdater(start);
    let tracer_enabled = httputil::get_bool(r, "trace");
    let qt = Tracer::new(tracer_enabled, format_args!("{}", r.path()));

    // Limits the number of concurrent queries.
    let Some(_slot) = wait_for_slot(&state, &qt, start, w, r) else { return true };

    let executing_since = clock::monotonic_nanos();
    let handled = dynamic::handle(&state, &qt, start, w, r, &path);
    log_if_slow(executing_since, r);
    handled
}
