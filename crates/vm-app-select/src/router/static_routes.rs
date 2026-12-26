//! `handleStaticAndSimpleRequests`: the requests which aren't limited.
use std::io::Write as _;

use vm_graphite::graphite::{function_details_handler, functions_handler};
use vm_http::httpserver::{Request, ResponseWriter, enable_cors, errorf, redirect, send_error, with_status_code};
use vm_promql::promql::active_queries::write_active_queries_json;
use vm_protocol::promrelabel::{write_metric_relabel_debug, write_target_relabel_debug};

use super::{State, counters, record_request_error};
use crate::prometheus::{expand_with_exprs, prettify_query, query_stats_handler};
use crate::vmui;

/// Sends `body` as JSON. A failure means the client is gone.
fn write_json(w: &mut ResponseWriter, body: &str) {
    w.set_header("Content-Type", "application/json");
    let _ = w.write_all(body.as_bytes());
}

fn handle_vmui(state: &State, w: &mut ResponseWriter, r: &mut Request, path: &str) -> bool {
    match path {
        "/vmui/custom-dashboards" => {
            if let Err(err) = vmui::custom_dashboards(w, r) {
                errorf(w, r, &err);
            }
        }
        "/vmui/timezone" => {
            enable_cors(w, r);
            if let Err(err) = vmui::timezone(w, r) {
                errorf(w, r, &err);
            }
        }
        "/vmui/config.json" => vmui::serve_config(w, r, &state.vmui_config),
        _ if path.starts_with("/vmui/") => {
            // The path of a static file changes with its content, so it may be cached for long.
            // See https://developer.chrome.com/docs/lighthouse/performance/uses-long-cache-ttl/
            if path.starts_with("/vmui/static/") {
                w.set_header("Cache-Control", "max-age=31536000");
            }
            vmui::serve(w, r, path);
        }
        _ => return false,
    }
    true
}

/// `WriteMetricRelabelDebug` and `WriteTargetRelabelDebug`. There are no scrape targets to take
/// the rules from, and only the JSON format is available.
fn handle_relabel_debug(w: &mut ResponseWriter, r: &mut Request, is_target_relabel: bool) {
    let target_id = r.form_value("id").to_owned();
    let metric = r.form_value("metric").to_owned();
    let relabel_configs = r.form_value("relabel_configs").to_owned();
    let reload = !is_target_relabel && !r.form_value("reload_url_relabel_configs").is_empty();
    let load = (metric.is_empty() && relabel_configs.is_empty()) || reload;
    let err = (load && !target_id.is_empty()).then(|| format!("cannot find target for id={target_id}"));
    if r.form_value("format") != "json" {
        let err = anyhow::anyhow!("only format=json is supported by {}", r.path());
        errorf(w, r, &with_status_code(err, 501));
        return;
    }
    enable_cors(w, r);
    let mut body = String::new();
    let write = if is_target_relabel { write_target_relabel_debug } else { write_metric_relabel_debug };
    // The rules of a reloaded page come from the configs, which there are none of.
    let relabel_configs = if reload { "" } else { &relabel_configs };
    write(&mut body, &metric, relabel_configs, err.as_deref());
    write_json(w, &body);
}

/// Forwards to vmalert if it is configured, and sends the placeholder otherwise.
fn proxy_or(state: &State, w: &mut ResponseWriter, r: &mut Request, path: &str, placeholder: &str) {
    match &state.vmalert {
        Some(proxy) => proxy.handle(w, r, path),
        None => write_json(w, placeholder),
    }
}

/// Returns false if `path` isn't one of the static or simple requests.
pub(super) fn handle(state: &State, w: &mut ResponseWriter, r: &mut Request, path: &str) -> bool {
    if path == "/vmui" || path == "/graph" {
        // The URL lacks the trailing `/`. The redirect is relative, since the host name and the
        // path prefix may differ behind vmauth or a similar proxy.
        let _ = r.parse_form();
        let query = r.form().encode();
        redirect(w, &format!("{}/?{query}", path.trim_start_matches('/')));
        return true;
    }
    // Serves the /graph URLs of the Prometheus datasource of Grafana.
    let graph_path;
    let path = if path.starts_with("/graph/") {
        graph_path = path.replacen("/graph/", "/vmui/", 1);
        &graph_path
    } else {
        path
    };
    if handle_vmui(state, w, r, path) {
        return true;
    }

    if let Some(func_name) = path.strip_prefix("/functions") {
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
        return true;
    }

    if path == "/vmalert" {
        redirect(w, "vmalert/");
        return true;
    }
    if path.starts_with("/vmalert/") {
        counters::VMALERT_REQUESTS.inc();
        match &state.vmalert {
            Some(proxy) => proxy.handle(w, r, path),
            None => {
                vmui::set_late_content_type(w, r);
                w.write_header(400);
                let _ = w.write_all(
                    br#"{"status":"error","msg":"the '-vmalert.proxyURL' command-line must be configured; see https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#vmalert"}"#,
                );
            }
        }
        return true;
    }

    match path {
        "/api/v1/status/active_queries" => {
            counters::STATUS_ACTIVE_QUERIES_REQUESTS.inc();
            enable_cors(w, r);
            let mut body = String::new();
            write_active_queries_json(&mut body);
            write_json(w, &body);
        }
        "/api/v1/status/top_queries" => {
            counters::TOP_QUERIES_REQUESTS.inc();
            enable_cors(w, r);
            if let Err(err) = query_stats_handler(w, r)
                && record_request_error(r, &err, &counters::TOP_QUERIES_ERRORS)
            {
                let err = err.context("cannot query status endpoint");
                vm_http::httpserver::send_prometheus_error(w, r, &err);
            }
        }
        "/metric-relabel-debug" => {
            counters::PROMSCRAPE_METRIC_RELABEL_DEBUG_REQUESTS.inc();
            handle_relabel_debug(w, r, false);
        }
        "/target-relabel-debug" => {
            counters::PROMSCRAPE_TARGET_RELABEL_DEBUG_REQUESTS.inc();
            handle_relabel_debug(w, r, true);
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
            proxy_or(state, w, r, path, r#"{"status":"success","data":{"groups":[]}}"#);
        }
        // https://prometheus.io/docs/prometheus/latest/querying/api/#alerts
        "/api/v1/alerts" | "/alerts" => {
            counters::ALERTS_REQUESTS.inc();
            proxy_or(state, w, r, path, r#"{"status":"success","data":{"alerts":[]}}"#);
        }
        "/api/v1/notifiers" | "/notifiers" => {
            counters::NOTIFIERS_REQUESTS.inc();
            proxy_or(state, w, r, path, r#"{"status":"success","data":{"notifiers":[]}}"#);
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
