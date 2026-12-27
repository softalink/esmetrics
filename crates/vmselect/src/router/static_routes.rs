//! `handleStaticAndSimpleRequests` of the cluster version: the requests which aren't limited.
use std::io::Write;

use vm_http::auth::Token;
use vm_http::httpserver::{Request, ResponseWriter, enable_cors, redirect, send_prometheus_error};
use vm_promql::product::Tenant;
use vm_promscrape::write_target_relabel_debug;
use vm_runtime::buildinfo;

use super::counters;
use super::simple::{self, SimpleRoutes};
use crate::prometheus::query_stats_handler;
use crate::vmui;

/// The files of the `static` directory.
const FILES: &[(&str, &[u8])] =
    &[("static/css/bootstrap.min.css", include_bytes!("../../static/css/bootstrap.min.css"))];

const INDEX: &str = "vmselect - a component of VictoriaMetrics cluster<br/>
<a href=\"https://docs.victoriametrics.com/victoriametrics/cluster-victoriametrics/\">docs</a><br>
";

/// Sends the text. A failure means the client is gone.
pub(super) fn write(w: &mut ResponseWriter, text: &str) {
    let _ = w.write_all(text.as_bytes());
}

fn write_html(w: &mut ResponseWriter, text: &str) {
    w.set_header("Content-Type", "text/html; charset=utf-8");
    write(w, text);
}

/// The page of a tenant.
fn tenant_index() -> String {
    format!(
        "<h2>VictoriaMetrics cluster - vmselect</h2></br>\
         Version {}<br>\
         See <a href='https://docs.victoriametrics.com/victoriametrics/cluster-victoriametrics/#url-format'>docs</a></br>\
         Useful endpoints:</br>\
         <a href=\"vmui\">Web UI</a><br>\
         <a href=\"metric-relabel-debug\">metric-level relabel debugging</a></br>\
         <a href=\"target-relabel-debug\">target-level relabel debugging</a></br>\
         <a href=\"expand-with-exprs\">WITH expressions' tutorial</a></br>\
         <a href=\"prometheus/api/v1/status/tsdb\">tsdb status page</a><br>\
         <a href=\"prometheus/api/v1/status/top_queries\">top queries</a><br>\
         <a href=\"prometheus/api/v1/status/active_queries\">active queries</a><br>",
        buildinfo::version()
    )
}

/// Handles the paths without a tenant. Returns false for other paths.
fn handle_global(w: &mut ResponseWriter, r: &mut Request, path: &str) -> bool {
    match path {
        "/" if r.method == "GET" => write_html(w, INDEX),
        "/api/v1/status/top_queries" => {
            counters::GLOBAL_TOP_QUERIES_REQUESTS.inc();
            enable_cors(w, r);
            if let Err(err) = query_stats_handler(w, r, None) {
                counters::GLOBAL_TOP_QUERIES_ERRORS.inc();
                send_prometheus_error(w, r, &err);
            }
        }
        "/api/v1/status/active_queries" => {
            counters::GLOBAL_STATUS_ACTIVE_QUERIES_REQUESTS.inc();
            simple::active_queries(w, r, None);
        }
        _ => return false,
    }
    true
}

/// Handles `vmui` and the static files. `path` is the part after `/select/<tenant>` or after `/select/<tenant>/prometheus`.
fn handle_files(
    routes: &SimpleRoutes,
    w: &mut ResponseWriter,
    r: &mut Request,
    path: &str,
    is_prometheus: bool,
) -> bool {
    if path.starts_with("/static") {
        vmui::serve(FILES, w, r, path);
        return true;
    }
    if path == "/vmui" || path == "/graph" {
        // The URL lacks the trailing `/`. The redirect is relative, since the host name and the
        // path prefix may differ behind vmauth or a similar proxy.
        let _ = r.parse_form();
        let query = r.form().encode();
        let prefix = if is_prometheus { "../prometheus" } else { "" };
        redirect(w, format!("{prefix}{path}/?{query}").trim_start_matches('/'));
        return true;
    }
    // Serves the /graph URLs of the Prometheus datasource of Grafana.
    if path.starts_with("/graph/") {
        return routes.vmui(w, r, &path.replacen("/graph/", "/vmui/", 1));
    }
    routes.vmui(w, r, path)
}

/// Returns false if `path` isn't one of the static or simple requests.
pub(super) fn handle(routes: &SimpleRoutes, w: &mut ResponseWriter, r: &mut Request, path: &str) -> bool {
    if handle_global(w, r, path) {
        return true;
    }
    let Ok(p) = super::parse_path(path, &r.headers) else { return false };
    if p.suffix.is_empty() {
        if r.method != "GET" {
            return false;
        }
        write_html(w, &tenant_index());
        return true;
    }
    if let Some(func_name) = p.suffix.strip_prefix("graphite/functions") {
        simple::functions(w, r, func_name);
        return true;
    }
    let suffix = format!("/{}", p.suffix);
    let prometheus_path = suffix.strip_prefix("/prometheus").filter(|path| path.starts_with('/'));
    let path = prometheus_path.unwrap_or(&suffix);
    if handle_files(routes, w, r, path, prometheus_path.is_some()) {
        return true;
    }
    match path {
        "/target-relabel-debug" => {
            counters::PROMSCRAPE_TARGET_RELABEL_DEBUG_REQUESTS.inc();
            let _ = write_target_relabel_debug(w, r);
            return true;
        }
        "/metric-relabel-debug" | "/expand-with-exprs" | "/prettify-query" => return routes.handle(w, r, path),
        // The other paths need the prefix.
        _ if prometheus_path.is_none() => return false,
        _ => {}
    }
    if path == "/vmalert" {
        redirect(w, "../prometheus/vmalert/");
        return true;
    }
    if path.starts_with("/vmalert/") {
        routes.vmalert(w, r, path);
        return true;
    }
    if path == "/api/v1/status/active_queries" || path == "/api/v1/status/top_queries" {
        let Ok(at) = Token::new_possible_multitenant(&p.auth_token) else { return false };
        let tenant = at.map(|at| Tenant { account_id: at.account_id, project_id: at.project_id });
        if path.ends_with("/top_queries") {
            simple::top_queries(w, r, tenant);
        } else {
            counters::STATUS_ACTIVE_QUERIES_REQUESTS.inc();
            simple::active_queries(w, r, tenant);
        }
        return true;
    }
    routes.handle(w, r, path)
}
