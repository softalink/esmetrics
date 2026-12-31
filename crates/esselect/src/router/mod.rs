//! Port of `app/vmselect/main.go` of the cluster version: the routing of the HTTP requests.
//!
//! The path of most requests is `/{select,delete}/<tenant>/{prometheus,graphite}/<path>`. The handlers of `<path>` are the ones of
//! `esm-app-select`.
use std::sync::Arc;

use anyhow::{Context, Result, anyhow};
use esm_http::auth::Token;
use esm_http::headers::Headers;
use esm_http::httpserver::{
    self, Path, Request, ResponseWriter, check_auth_flag, check_csrf, enable_cors, errorf, parse_path_and_headers,
    parse_tenant_path,
};
use esm_http::httputil;
use esm_http::tenantmetrics::CounterMap;
use esm_runtime::clock;
use esm_runtime::gofmt::Quoted;
use esm_runtime::querytracer::Tracer;

use self::dynamic::{ErrorFormat, finish, handle_graphite, handle_prometheus};
use self::limiter::{DurationUpdater, Limiter, log_if_slow, wait_for_slot};
use self::simple::SimpleRoutes;
use crate::netstorage::{NetStorage, StorageNodes};
use crate::product::{
    DELETE_AUTH_KEY, DENY_PARTIAL_RESPONSE, ENABLE_MULTITENANCY_VIA_HEADERS, MAX_QUEUE_DURATION, RESET_CACHE_AUTH_KEY,
};
use crate::prometheus::{self, StartTime};
use crate::stats::{self, METRIC_NAMES_STATS_RESET_AUTH_KEY};
use crate::{reset_cache, tenants};

mod counters;
mod static_routes;

#[path = "../../../esm-app-select/src/router/dynamic.rs"]
mod dynamic;
#[path = "../../../esm-app-select/src/router/graphite.rs"]
mod graphite;
#[path = "../../../esm-app-select/src/router/limiter.rs"]
mod limiter;
#[path = "../../../esm-app-select/src/router/simple.rs"]
mod simple;

static TENANT_REQUESTS: CounterMap = CounterMap::new("vm_tenant_select_requests_total");
static TENANT_REQUESTS_DURATION: CounterMap = CounterMap::new("vm_tenant_select_requests_duration_ms_total");

const DELETE_SERIES: &str = "prometheus/api/v1/admin/tsdb/delete_series";
const METRIC_NAMES_STATS_RESET: &str = "/admin/api/v1/admin/status/metric_names_stats/reset";
const RESET_CACHE: &str = "/internal/resetRollupResultCache";

/// The state of the HTTP handler.
pub struct Router {
    nodes: Arc<StorageNodes>,
    limiter: Limiter,
    simple: SimpleRoutes,
}

fn parse_path(path: &str, headers: &Headers) -> Result<Path> {
    if *ENABLE_MULTITENANCY_VIA_HEADERS.get() { parse_path_and_headers(path, headers) } else { parse_tenant_path(path) }
}

fn normalized_path(r: &Request) -> String {
    r.path().replace("//", "/")
}

/// Whether the handler of the path verifies `-search.resetCacheAuthKey`, `-metricNamesStatsResetAuthKey` or `-deleteAuthKey` on its own.
pub fn is_auth_key_protected_path(r: &Request) -> bool {
    let path = normalized_path(r);
    if path == RESET_CACHE || path == METRIC_NAMES_STATS_RESET {
        return true;
    }
    parse_path(&path, &r.headers).is_ok_and(|p| {
        matches!(p.prefix.as_str(), "select" | "delete")
            && (p.suffix == "graphite/tags/delSeries" || p.suffix == DELETE_SERIES)
    })
}

/// Counts the requests of a tenant and their duration when dropped.
struct TenantStats {
    at: Option<Token>,
    start: StartTime,
}

impl Drop for TenantStats {
    fn drop(&mut self) {
        let msecs = (clock::monotonic_nanos() - self.start.monotonic_nanos) / 1_000_000;
        TENANT_REQUESTS.get_by_tenant(self.at.as_ref()).inc();
        TENANT_REQUESTS_DURATION.get_by_tenant(self.at.as_ref()).add(u64::try_from(msecs).unwrap_or(0));
    }
}

impl Router {
    pub fn new(nodes: Arc<StorageNodes>, max_concurrent_requests: usize) -> Self {
        let limiter = Limiter::new(max_concurrent_requests, *MAX_QUEUE_DURATION.get());
        Self { nodes, limiter, simple: SimpleRoutes::new() }
    }

    /// Access to the data for the request. `None` stands for all the tenants.
    fn net_storage(&self, r: &mut Request, at: Option<Token>) -> Arc<NetStorage> {
        let deny_partial_response = *DENY_PARTIAL_RESPONSE.get() || httputil::get_bool(r, "deny_partial_response");
        Arc::new(NetStorage::new(Arc::clone(&self.nodes), at, deny_partial_response))
    }

    /// Serves a request. Returns false if the path is unknown.
    pub fn handle(&self, w: &mut ResponseWriter, r: &mut Request) -> bool {
        let path = normalized_path(r);
        if static_routes::handle(&self.simple, w, r, &path) {
            return true;
        }

        // The other requests may take much time and resources.
        let start = StartTime::now();
        let _duration = DurationUpdater(start);
        let tracer_enabled = httputil::get_bool(r, "trace");
        let qt = Tracer::new(tracer_enabled, format_args!("{}", r.path()));

        // Limit the number of concurrent queries.
        let Some(_slot) = wait_for_slot(&self.limiter, &qt, start, w, r) else { return true };

        let executing_since = clock::monotonic_nanos();
        let handled = self.handle_admin(&qt, start, w, r, &path) || self.handle_tenant(&qt, start, w, r, &path);
        log_if_slow(executing_since, r);
        handled
    }

    /// Handles the paths without a tenant.
    fn handle_admin(&self, qt: &Tracer, start: StartTime, w: &mut ResponseWriter, r: &mut Request, path: &str) -> bool {
        match path {
            RESET_CACHE => {
                if check_auth_flag(w, r, RESET_CACHE_AUTH_KEY.get()) && check_csrf(w, r) {
                    reset_cache::handle(r);
                }
            }
            "/admin/tenants" => {
                counters::TENANTS_REQUESTS.inc();
                enable_cors(w, r);
                let ns = self.net_storage(r, None);
                let result = tenants::tenants_handler(&ns, qt, start, w, r);
                finish(w, r, result, &counters::TENANTS_ERRORS, ErrorFormat::Text);
            }
            METRIC_NAMES_STATS_RESET => {
                counters::METRIC_NAMES_STATS_RESET_REQUESTS.inc();
                if check_auth_flag(w, r, METRIC_NAMES_STATS_RESET_AUTH_KEY.get()) && check_csrf(w, r) {
                    let ns = self.net_storage(r, None);
                    match stats::reset_metric_names_stats_handler(&ns, start, qt, r) {
                        Ok(()) => w.write_header(204),
                        Err(err) => {
                            finish(w, r, Err(err), &counters::METRIC_NAMES_STATS_RESET_ERRORS, ErrorFormat::Text);
                        }
                    }
                }
            }
            _ => return false,
        }
        true
    }

    fn handle_tenant(
        &self,
        qt: &Tracer,
        start: StartTime,
        w: &mut ResponseWriter,
        r: &mut Request,
        path: &str,
    ) -> bool {
        let parse = || -> Result<(Path, Option<Token>)> {
            let p = parse_path(path, &r.headers).with_context(|| format!("cannot parse path {}", Quoted(path)))?;
            if p.prefix != "select" && p.prefix != "delete" {
                return Err(anyhow!(
                    "unsupported URL format for path {}. Make sure you're using cluster URL format https://docs.victoriametrics.com/victoriametrics/cluster-victoriametrics/#url-format.",
                    Quoted(path)
                ));
            }
            let at = Token::new_possible_multitenant(&p.auth_token).context("auth error")?;
            Ok((p, at))
        };
        let (p, at) = match parse() {
            Ok(parsed) => parsed,
            Err(err) => {
                errorf(w, r, &err);
                return true;
            }
        };
        let ns = self.net_storage(r, at);
        if p.prefix == "delete" {
            return delete(&ns, start, w, r, &p.suffix);
        }
        let _stats = TenantStats { at, start };
        if let Some(path) = p.suffix.strip_prefix("graphite").filter(|path| path.starts_with('/')) {
            if at.is_none() {
                errorf(w, r, &anyhow!("multi-tenant queries are not supported by Graphite endpoints"));
                return true;
            }
            return handle_graphite(&ns, start, w, r, path);
        }
        let Some(path) = p.suffix.strip_prefix("prometheus") else { return false };
        // These are needed for Prometheus compatibility.
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/1833
        let health = match path {
            "/-/healthy" => "EsMetrics is Healthy.\n",
            "/-/ready" => "EsMetrics is Ready.\n",
            _ => return handle_prometheus(&ns, qt, start, w, r, path),
        };
        static_routes::write(w, health);
        true
    }
}

fn delete(ns: &NetStorage, start: StartTime, w: &mut ResponseWriter, r: &mut Request, suffix: &str) -> bool {
    if suffix != DELETE_SERIES {
        return false;
    }
    if check_auth_flag(w, r, DELETE_AUTH_KEY.get()) && check_csrf(w, r) {
        counters::DELETE_REQUESTS.inc();
        match prometheus::delete_handler(ns, start, r) {
            Ok(()) => w.write_header(204),
            Err(err) => finish(w, r, Err(err), &counters::DELETE_ERRORS, ErrorFormat::Text),
        }
    }
    true
}

/// Hides the secret flags of this program.
pub fn init_secret_flags() {
    esm_runtime::flagutil::register_secret_flag("vmalert.proxyURL");
}

/// The handler for the HTTP server.
pub fn handler(router: Arc<Router>) -> Arc<httpserver::Handler> {
    httpserver::handler(move |w, r| router.handle(w, r))
}
