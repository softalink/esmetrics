//! The routes of the requests which the concurrency limiter covers. The ones which change something have other paths in the cluster version.
use std::sync::Arc;

use esm_http::httpserver::{Request, ResponseWriter, check_auth_flag, check_csrf};
use esm_promql::promql::rollup_result_cache::reset_rollup_result_cache;
use esm_runtime::querytracer::Tracer;

use super::counters as c;
use super::dynamic::{ErrorFormat, finish, handle_graphite, handle_prometheus};
use crate::netstorage::NetStorage;
use crate::product::{DELETE_AUTH_KEY, RESET_CACHE_AUTH_KEY};
use crate::prometheus::{self, StartTime};
use crate::stats::{self, METRIC_NAMES_STATS_RESET_AUTH_KEY};

/// Handles the requests which change something and need an `authKey`.
fn handle_admin(
    ns: &NetStorage,
    qt: &Tracer,
    start: StartTime,
    w: &mut ResponseWriter,
    r: &mut Request,
    path: &str,
) -> bool {
    match path {
        "/internal/resetRollupResultCache" => {
            if check_auth_flag(w, r, RESET_CACHE_AUTH_KEY.get()) && check_csrf(w, r) {
                reset_rollup_result_cache();
            }
        }
        "/api/v1/admin/tsdb/delete_series" => {
            if check_auth_flag(w, r, DELETE_AUTH_KEY.get()) && check_csrf(w, r) {
                c::DELETE_REQUESTS.inc();
                match prometheus::delete_handler(ns, start, r) {
                    Ok(()) => w.write_header(204),
                    Err(err) => finish(w, r, Err(err), &c::DELETE_ERRORS, ErrorFormat::Text),
                }
            }
        }
        "/api/v1/admin/status/metric_names_stats/reset" => {
            c::METRIC_NAMES_STATS_RESET_REQUESTS.inc();
            if check_auth_flag(w, r, METRIC_NAMES_STATS_RESET_AUTH_KEY.get()) && check_csrf(w, r) {
                match stats::reset_metric_names_stats_handler(ns, start, qt, r) {
                    Ok(()) => w.write_header(204),
                    Err(err) => finish(w, r, Err(err), &c::METRIC_NAMES_STATS_RESET_ERRORS, ErrorFormat::Text),
                }
            }
        }
        _ => return false,
    }
    true
}

pub(super) fn handle(
    ns: &Arc<NetStorage>,
    qt: &Tracer,
    start: StartTime,
    w: &mut ResponseWriter,
    r: &mut Request,
    path: &str,
) -> bool {
    handle_prometheus(ns, qt, start, w, r, path)
        || handle_admin(ns, qt, start, w, r, path)
        || handle_graphite(ns, start, w, r, path)
}
