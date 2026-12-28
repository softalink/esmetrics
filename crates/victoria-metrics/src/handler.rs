//! The HTTP routes of the binary: `requestHandler` and `isAuthKeyProtectedPath` of `main.go`.
use std::io::{self, Write};
use std::time::Duration;

use vm_http::httpserver::{Request, ResponseWriter, write_api_help};
use vm_runtime::buildinfo;
use vm_runtime::gofmt::Quoted;

/// How long `/internal/force_flush` waits for the data of closed connections.
const MAX_INGESTION_WAIT: Duration = Duration::from_millis(200);

const USEFUL_ENDPOINTS: &[(&str, &str)] = &[
    ("vmui", "Web UI"),
    ("targets", "status for discovered active targets"),
    ("service-discovery", "labels before and after relabeling for discovered targets"),
    ("metric-relabel-debug", "debug metric relabeling"),
    ("expand-with-exprs", "WITH expressions' tutorial"),
    ("api/v1/targets", "advanced information about discovered targets in JSON format"),
    ("config", "-promscrape.config contents"),
    ("metrics", "available service metrics"),
    ("flags", "command-line flags"),
    ("api/v1/status/tsdb", "tsdb status page"),
    ("api/v1/status/top_queries", "top queries"),
    ("api/v1/status/active_queries", "active queries"),
    ("-/reload", "reload configuration"),
];

/// `%q` of a string slice in Go's log messages: the logger turns the slice into a string first.
pub fn quote_list(items: &[String]) -> String {
    Quoted(&format!("[{}]", items.join(" "))).to_string()
}

/// Whether the handler of the path verifies the corresponding `-*AuthKey` flag on its own.
pub fn is_auth_key_protected_path(r: &Request) -> bool {
    matches!(
        r.path().replace("//", "/").as_str(),
        // for vminsert
        "/prometheus/config" | "/config"
            | "/prometheus/api/v1/status/config" | "/api/v1/status/config"
            | "/prometheus/-/reload" | "/-/reload"
            // for vmselect
            | "/internal/resetRollupResultCache"
            | "/tags/delSeries" | "/graphite/tags/delSeries"
            | "/api/v1/admin/tsdb/delete_series" | "/prometheus/api/v1/admin/tsdb/delete_series"
            | "/api/v1/admin/status/metric_names_stats/reset"
            // for vmstorage
            | "/internal/force_merge" | "/internal/force_flush" | "/internal/log_new_series"
            | "/api/v1/admin/tsdb/snapshot"
            | "/snapshot/create" | "/snapshot/list" | "/snapshot/delete" | "/snapshot/delete_all"
    )
}

fn write_index(w: &mut ResponseWriter) -> io::Result<()> {
    write!(w, "<h2>Single-node VictoriaMetrics</h2></br>")?;
    write!(w, "Version {}<br>", buildinfo::version())?;
    write!(w, "See docs at <a href='https://docs.victoriametrics.com/'>https://docs.victoriametrics.com/</a></br>")?;
    write!(w, "Useful endpoints:</br>")?;
    write_api_help(w, USEFUL_ENDPOINTS)
}

/// Serves a request. Returns false if the path is unknown.
pub fn handle(w: &mut ResponseWriter, r: &mut Request) -> bool {
    if r.path() == "/" {
        if r.method != "GET" {
            return false;
        }
        w.set_header("Content-Type", "text/html; charset=utf-8");
        // An error means that the client is gone.
        let _ = write_index(w);
        return true;
    }
    if r.path() == "/internal/force_flush" {
        // Unlike in Go, data sent before over a line protocol is flushed, too.
        vm_protocol::ingestserver::wait_for_closed_conns(MAX_INGESTION_WAIT);
    }
    vm_app_insert::request_handler(w, r)
        || vm_app_select::request_handler(w, r)
        || vm_app_storage::request_handler(w, r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_page_is_served_for_get_only() {
        let mut w = ResponseWriter::recorder();
        assert!(handle(&mut w, &mut Request::new("GET", "/").unwrap()));
        let body = String::from_utf8_lossy(w.body()).into_owned();
        assert!(body.starts_with("<h2>Single-node VictoriaMetrics</h2></br>Version "), "{body}");
        assert!(!handle(&mut ResponseWriter::recorder(), &mut Request::new("POST", "/").unwrap()));
    }

    #[test]
    fn auth_key_protected_paths() {
        for (path, want) in [
            ("/-/reload", true),
            ("//internal//force_merge", true),
            ("/snapshot/delete_all", true),
            ("/snapshot", false),
            ("/api/v1/query", false),
        ] {
            assert_eq!(is_auth_key_protected_path(&Request::new("GET", path).unwrap()), want, "{path}");
        }
    }

    #[test]
    fn quotes_like_go() {
        assert_eq!(quote_list(&[":8428".to_owned(), "a\"b".to_owned()]), r#""[:8428 a\"b]""#);
    }
}
