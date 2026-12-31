//! Port of `app/vmselect/main.go`: the lifecycle of the select layer and the routing of its
//! HTTP requests.
use std::sync::Arc;
use std::time::Duration;

use esm_http::httpserver::{Request, ResponseWriter};
use esm_http::httputil;
use esm_promql::promql::rollup_result_cache::{init_rollup_result_cache, stop_rollup_result_cache};
use esm_runtime::querytracer::Tracer;
use esm_runtime::{clock, flagutil};
use parking_lot::RwLock;

use self::limiter::{DurationUpdater, Limiter, log_if_slow, wait_for_slot};
use self::simple::SimpleRoutes;
use crate::netstorage::{NetStorage, init_tmp_blocks_dir};
use crate::prometheus::StartTime;

mod admin;
mod counters;
mod dynamic;
mod graphite;
mod limiter;
mod simple;
mod static_routes;

/// The state between [`init`] and [`stop`].
struct State {
    ns: Arc<NetStorage>,
    limiter: Limiter,
    simple: SimpleRoutes,
}

static STATE: RwLock<Option<Arc<State>>> = RwLock::new(None);

/// Hides the secret flags of this crate. It must be called before the flags are logged.
pub fn init_secret_flags() {
    flagutil::register_secret_flag("vmalert.proxyURL");
}

/// Initializes the select layer. `esm_app_storage::init` must have been called.
pub fn init(max_concurrent_requests: usize, max_queue_duration: Duration) {
    let data_path = esm_app_storage::data_path();
    let tmp_dir = format!("{data_path}/tmp");
    esm_fs::fs::must_remove_dir_contents(&tmp_dir);
    init_tmp_blocks_dir(&tmp_dir);
    init_rollup_result_cache(format!("{data_path}/cache/rollupResult"));

    let state = State {
        ns: Arc::new(NetStorage::new(esm_app_storage::storage())),
        limiter: Limiter::new(max_concurrent_requests, max_queue_duration),
        simple: SimpleRoutes::new(),
    };
    *STATE.write() = Some(Arc::new(state));
}

/// Stops the select layer. The HTTP server must have been stopped already, and
/// `esm_app_storage::stop` must be called afterwards.
pub fn stop() {
    *STATE.write() = None;
    stop_rollup_result_cache();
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

    if static_routes::handle(&state.simple, w, r, &path) {
        return true;
    }

    // The other requests may take much time and resources.
    let start = StartTime::now();
    let _duration = DurationUpdater(start);
    let tracer_enabled = httputil::get_bool(r, "trace");
    let qt = Tracer::new(tracer_enabled, format_args!("{}", r.path()));

    // Limits the number of concurrent queries.
    let Some(_slot) = wait_for_slot(&state.limiter, &qt, start, w, r) else { return true };

    let executing_since = clock::monotonic_nanos();
    let handled = admin::handle(&state.ns, &qt, start, w, r, &path);
    log_if_slow(executing_since, r);
    handled
}
