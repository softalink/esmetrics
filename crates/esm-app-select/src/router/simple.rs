//! The requests which need neither the storage nor the limiter, and which both versions serve at the same paths.
use std::io::Write as _;

use esm_graphite::graphite::{function_details_handler, functions_handler};
use esm_http::httpserver::{Request, ResponseWriter, enable_cors, errorf, send_error};
use esm_promql::product::Tenant;
use esm_promql::promql::active_queries::write_active_queries_json;
use esm_promscrape::write_metric_relabel_debug;

use super::counters;
use super::limiter::record_request_error;
use crate::esmalertproxy::Proxy;
use crate::esmui;
use crate::product::{NO_VMALERT_RESPONSE, VMALERT_PROXY_URL};
use crate::prometheus::{expand_with_exprs, prettify_query, query_stats_handler};

/// Sends `body` as JSON. A failure means the client is gone.
fn write_json(w: &mut ResponseWriter, body: &str) {
    w.set_header("Content-Type", "application/json");
    let _ = w.write_all(body.as_bytes());
}

/// Handles `/api/v1/status/active_queries` for the queries of the tenant, or for all of them.
pub(super) fn active_queries(w: &mut ResponseWriter, r: &Request, tenant: Option<Tenant>) {
    enable_cors(w, r);
    let mut body = String::new();
    write_active_queries_json(&mut body, tenant);
    write_json(w, &body);
}

/// Handles `/api/v1/status/top_queries` for the queries of the tenant, or for all of them.
pub(super) fn top_queries(w: &mut ResponseWriter, r: &mut Request, tenant: Option<Tenant>) {
    counters::TOP_QUERIES_REQUESTS.inc();
    enable_cors(w, r);
    if let Err(err) = query_stats_handler(w, r, tenant) {
        record_request_error(r, &err, &counters::TOP_QUERIES_ERRORS);
        let err = err.context("cannot query status endpoint");
        esm_http::httpserver::send_prometheus_error(w, r, &err);
    }
}

/// Handles `/functions` and `/functions/<func_name>` of the Graphite API.
pub(super) fn functions(w: &mut ResponseWriter, r: &mut Request, func_name: &str) {
    let func_name = func_name.strip_prefix('/').unwrap_or(func_name);
    let (requests, errors, result) = if func_name.is_empty() {
        let result = functions_handler(w, r);
        (&counters::GRAPHITE_FUNCTIONS_REQUESTS, &counters::GRAPHITE_FUNCTIONS_ERRORS, result)
    } else {
        let result = function_details_handler(func_name, w, r);
        (&counters::GRAPHITE_FUNCTION_DETAILS_REQUESTS, &counters::GRAPHITE_FUNCTION_DETAILS_ERRORS, result)
    };
    requests.inc();
    if let Err(err) = result {
        record_request_error(r, &err, errors);
        send_error(w, &err);
    }
}

/// The routes with the state they need.
pub(super) struct SimpleRoutes {
    vmui_config: String,
    esmalert: Option<Proxy>,
}

impl SimpleRoutes {
    /// Reads `-vmalert.proxyURL` and the config of `vmui`.
    pub(super) fn new() -> Self {
        let esmalert = Proxy::new(VMALERT_PROXY_URL.get());
        Self { vmui_config: esmui::config(esmalert.is_some()), esmalert }
    }

    /// Serves the paths starting with `/vmui/`. Returns false for the other ones.
    pub(super) fn esmui(&self, w: &mut ResponseWriter, r: &mut Request, path: &str) -> bool {
        match path {
            "/vmui/custom-dashboards" => {
                if let Err(err) = esmui::custom_dashboards(w, r) {
                    errorf(w, r, &err);
                }
            }
            "/vmui/timezone" => {
                enable_cors(w, r);
                if let Err(err) = esmui::timezone(w, r) {
                    errorf(w, r, &err);
                }
            }
            "/vmui/config.json" => esmui::serve_config(w, r, &self.vmui_config),
            _ if path.starts_with("/vmui/") => {
                // The path of a static file changes with its content, so it may be cached for long.
                // See https://developer.chrome.com/docs/lighthouse/performance/uses-long-cache-ttl/
                if path.starts_with("/vmui/static/") {
                    w.set_header("Cache-Control", "max-age=31536000");
                }
                esmui::serve(esmui::FILES, w, r, path);
            }
            _ => return false,
        }
        true
    }

    /// Serves the paths starting with `/vmalert/`.
    pub(super) fn esmalert(&self, w: &mut ResponseWriter, r: &mut Request, path: &str) {
        counters::VMALERT_REQUESTS.inc();
        match &self.esmalert {
            Some(proxy) => proxy.handle(w, r, path),
            None => {
                esmui::set_late_content_type(w, r);
                w.write_header(400);
                let _ = w.write_all(NO_VMALERT_RESPONSE.as_bytes());
            }
        }
    }

    /// Forwards to vmalert if it is configured, and sends the placeholder otherwise.
    fn proxy_or(&self, w: &mut ResponseWriter, r: &mut Request, path: &str, placeholder: &str) {
        match &self.esmalert {
            Some(proxy) => proxy.handle(w, r, path),
            None => write_json(w, placeholder),
        }
    }

    /// Returns false if `path` isn't one of the pages for debugging queries and relabeling, or one of the APIs without queries.
    pub(super) fn handle(&self, w: &mut ResponseWriter, r: &mut Request, path: &str) -> bool {
        match path {
            "/metric-relabel-debug" => {
                counters::PROMSCRAPE_METRIC_RELABEL_DEBUG_REQUESTS.inc();
                // A single node has no remote write rules. A failed write means the client is gone.
                let _ = write_metric_relabel_debug(w, r, "", &[]);
            }
            "/expand-with-exprs" => {
                counters::EXPAND_WITH_EXPRS_REQUESTS.inc();
                expand_with_exprs(w, r);
            }
            "/prettify-query" => {
                counters::PRETTIFY_QUERY_REQUESTS.inc();
                prettify_query(w, r);
            }
            // https://prometheus.io/docs/prometheus/latest/querying/api/#rules
            "/api/v1/rules" | "/rules" => {
                counters::RULES_REQUESTS.inc();
                self.proxy_or(w, r, path, r#"{"status":"success","data":{"groups":[]}}"#);
            }
            // https://prometheus.io/docs/prometheus/latest/querying/api/#alerts
            "/api/v1/alerts" | "/alerts" => {
                counters::ALERTS_REQUESTS.inc();
                self.proxy_or(w, r, path, r#"{"status":"success","data":{"alerts":[]}}"#);
            }
            "/api/v1/notifiers" | "/notifiers" => {
                counters::NOTIFIERS_REQUESTS.inc();
                self.proxy_or(w, r, path, r#"{"status":"success","data":{"notifiers":[]}}"#);
            }
            "/api/v1/status/buildinfo" => {
                counters::BUILD_INFO_REQUESTS.inc();
                // The Prometheus version affects which API Grafana uses for label values.
                // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/5370
                write_json(w, r#"{"status":"success","data":{"version":"2.24.0"}}"#);
            }
            // https://prometheus.io/docs/prometheus/latest/querying/api/#querying-exemplars
            "/api/v1/query_exemplars" => {
                counters::QUERY_EXEMPLARS_REQUESTS.inc();
                write_json(w, r#"{"status":"success","data":[]}"#);
            }
            _ => return false,
        }
        true
    }
}
