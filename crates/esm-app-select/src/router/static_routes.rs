//! `handleStaticAndSimpleRequests`: the requests which aren't limited.
use esm_http::httpserver::{Request, ResponseWriter, redirect};
use esm_promscrape::write_target_relabel_debug;

use super::counters;
use super::simple::{self, SimpleRoutes};

/// Returns false if `path` isn't one of the static or simple requests.
pub(super) fn handle(routes: &SimpleRoutes, w: &mut ResponseWriter, r: &mut Request, path: &str) -> bool {
    if matches!(path, "/esmui" | "/vmui" | "/graph") {
        // The URL lacks the trailing `/`. The redirect is relative, since the host name and the
        // path prefix may differ behind vmauth or a similar proxy.
        let _ = r.parse_form();
        let query = r.form().encode();
        redirect(w, &format!("{}/?{query}", path.trim_start_matches('/')));
        return true;
    }
    // Serves the /graph URLs of the Prometheus datasource of Grafana.
    let vmui_path;
    let path = if path.starts_with("/graph/") {
        vmui_path = path.replacen("/graph/", "/vmui/", 1);
        &vmui_path
    } else if path.starts_with("/esmui/") {
        vmui_path = path.replacen("/esmui/", "/vmui/", 1);
        &vmui_path
    } else {
        path
    };
    if routes.esmui(w, r, path) {
        return true;
    }
    if let Some(func_name) = path.strip_prefix("/functions") {
        simple::functions(w, r, func_name);
        return true;
    }
    if path == "/vmalert" {
        redirect(w, "vmalert/");
        return true;
    }
    if path.starts_with("/vmalert/") {
        routes.esmalert(w, r, path);
        return true;
    }
    match path {
        "/api/v1/status/active_queries" => {
            counters::STATUS_ACTIVE_QUERIES_REQUESTS.inc();
            simple::active_queries(w, r, None);
        }
        "/api/v1/status/top_queries" => simple::top_queries(w, r, None),
        "/target-relabel-debug" => {
            counters::PROMSCRAPE_TARGET_RELABEL_DEBUG_REQUESTS.inc();
            let _ = write_target_relabel_debug(w, r);
        }
        _ => return routes.handle(w, r, path),
    }
    true
}
