//! The HTTP routes of `main.go`.
mod ingest;
mod pages;

use std::io::{self, Write};

use anyhow::{Context, Result, bail};
use esm_http::auth::Token;
use esm_http::headers::Headers;
use esm_http::httpserver::{
    self, Request, ResponseWriter, errorf, parse_path, parse_path_and_headers, serve_static, write_api_help,
};
use esm_protocol::ingestserver::opentsdbhttp::HttpRequest;
use esm_protocol::protoparser::protoparserutil::{handle_vm_proto_server_handshake, parse_request_uri};
use esm_runtime::gofmt::Quoted;
use esm_runtime::{buildinfo, flag};

use crate::remotewrite;
use ingest::{Route, Scope};

flag!(ENABLE_MULTITENANCY_VIA_HEADERS: bool, "enableMultitenancyViaHeaders", true,
    "Enables multitenancy via HTTP headers. See https://docs.victoriametrics.com/victoriametrics/vmagent/#multitenancy");

const USEFUL_ENDPOINTS: &[(&str, &str)] = &[
    ("targets", "status for discovered active targets"),
    ("service-discovery", "labels before and after relabeling for discovered targets"),
    ("metric-relabel-debug", "debug metric relabeling"),
    ("api/v1/targets", "advanced information about discovered targets in JSON format"),
    ("config", "-promscrape.config contents"),
    ("remotewrite-relabel-config", "-remoteWrite.relabelConfig contents"),
    ("remotewrite-url-relabel-config", "-remoteWrite.urlRelabelConfig contents"),
    ("metrics", "available service metrics"),
    ("flags", "command-line flags"),
    ("-/reload", "reload configuration"),
];

/// Whether the handler of the path verifies the corresponding `-*AuthKey` flag on its own.
pub fn is_auth_key_protected_path(r: &Request) -> bool {
    pages::is_auth_key_protected(&r.path().replace("//", "/"))
}

fn write_index(w: &mut ResponseWriter) -> io::Result<()> {
    write!(w, "<h2>esmagent</h2>")?;
    write!(w, "Version {}<br>", buildinfo::version())?;
    write!(
        w,
        "See docs at <a href='https://docs.victoriametrics.com/victoriametrics/vmagent/'>https://docs.victoriametrics.com/victoriametrics/vmagent/</a></br>"
    )?;
    write!(w, "Useful endpoints:</br>")?;
    write_api_help(w, USEFUL_ENDPOINTS)
}

/// The legacy DataDog agent adds a slash to the paths.
///
/// See <https://github.com/VictoriaMetrics/VictoriaMetrics/pull/2670>
fn trim_datadog_slash<'a>(path: &'a str, prefix: &str) -> &'a str {
    if path.starts_with(prefix) { path.strip_suffix('/').unwrap_or(path) } else { path }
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
    let path = r.path().replace("//", "/");
    if path.starts_with("/prometheus/api/v1/import/prometheus") || path.starts_with("/api/v1/import/prometheus") {
        let is_pushgateway = path.starts_with("/prometheus/api/v1/import/prometheus/metrics/job/")
            || path.starts_with("/api/v1/import/prometheus/metrics/job/");
        ingest::serve_prometheus_import(w, r, Scope::SingleNode, is_pushgateway);
        return true;
    }
    let path = trim_datadog_slash(&path, "/datadog/");
    if let Some(route) = single_node_route(path) {
        if route == Route::PrometheusWrite {
            let version = r.query().get("get_vm_proto_version").to_owned();
            if let Some(body) = handle_vm_proto_server_handshake(&version) {
                let _ = w.write_all(body.as_bytes());
                return true;
            }
        }
        ingest::serve(w, r, Scope::SingleNode, route);
        return true;
    }
    if pages::serve(w, r, path) {
        return true;
    }
    if r.path().starts_with("/static") {
        let raw_path = r.path().to_owned();
        serve_static(w, r, &raw_path);
        return true;
    }
    remotewrite::is_multitenancy_enabled() && handle_multitenant(w, r, path)
}

fn single_node_route(path: &str) -> Option<Route> {
    Some(match path {
        "/prometheus/api/v1/write" | "/api/v1/write" | "/api/v1/push" | "/prometheus/api/v1/push" => {
            Route::PrometheusWrite
        }
        "/prometheus/api/v1/import" | "/api/v1/import" => Route::VmImport,
        "/prometheus/api/v1/import/csv" | "/api/v1/import/csv" => Route::CsvImport,
        "/prometheus/api/v1/import/native" | "/api/v1/import/native" => Route::NativeImport,
        "/influx/write" | "/influx/api/v2/write" | "/write" | "/api/v2/write" => Route::InfluxWrite,
        "/influx/query" | "/query" => Route::InfluxQuery,
        "/influx/health" => Route::InfluxHealth,
        "/influx/ping" => Route::InfluxPing,
        _ => return common_route(path.strip_prefix('/')?),
    })
}

fn tenant_route(suffix: &str) -> Option<Route> {
    Some(match suffix {
        "prometheus/" | "prometheus" | "prometheus/api/v1/write" | "prometheus/api/v1/push" => Route::PrometheusWrite,
        "prometheus/api/v1/import" => Route::VmImport,
        "prometheus/api/v1/import/csv" => Route::CsvImport,
        "prometheus/api/v1/import/native" => Route::NativeImport,
        "influx/write" | "influx/api/v2/write" => Route::InfluxWrite,
        "influx/query" => Route::InfluxQuery,
        "influx/health" => Route::InfluxHealth,
        // Go's vmagent has this slash, so it rejects /insert/0/influx/ping.
        "/influx/ping" => Route::InfluxPing,
        _ => return common_route(suffix),
    })
}

/// The routes with the same paths for both kinds of URLs.
fn common_route(path: &str) -> Option<Route> {
    Some(match path {
        "opentelemetry/api/v1/push" | "opentelemetry/v1/metrics" => Route::OpenTelemetry,
        "zabbixconnector/api/v1/history" => Route::Zabbix,
        "newrelic" => Route::NewRelicCheck,
        "newrelic/inventory/deltas" => Route::NewRelicInventory,
        "newrelic/infra/v2/metrics/events/bulk" => Route::NewRelicWrite,
        "datadog/api/v1/series" => Route::DatadogV1,
        "datadog/api/v2/series" => Route::DatadogV2,
        "datadog/api/beta/sketches" => Route::DatadogSketches,
        "datadog/api/v1/validate" => Route::DatadogValidate,
        "datadog/api/v1/check_run" => Route::DatadogCheckRun,
        "datadog/intake" => Route::DatadogIntake,
        "datadog/api/v1/metadata" => Route::DatadogMetadata,
        _ => return None,
    })
}

fn parse_tenant_path(path: &str, headers: &Headers) -> Result<httpserver::Path> {
    if *ENABLE_MULTITENANCY_VIA_HEADERS.get() { parse_path_and_headers(path, headers) } else { parse_path(path) }
}

/// Serves `/insert/<tenant>/...`.
fn handle_multitenant(w: &mut ResponseWriter, r: &mut Request, path: &str) -> bool {
    let Ok(p) = parse_tenant_path(path, &r.headers) else { return false };
    if p.prefix != "insert" {
        // This is called for all the unknown paths.
        return false;
    }
    let at = match Token::parse_possible_multitenant(&p.auth_token) {
        Ok(at) => at,
        Err(e) => {
            errorf(w, r, &e.context("cannot obtain auth token"));
            return true;
        }
    };
    let scope = Scope::Tenant(at.as_ref());
    if p.suffix.starts_with("prometheus/api/v1/import/prometheus") {
        let is_pushgateway = p.suffix.starts_with("prometheus/api/v1/import/prometheus/metrics/job/");
        ingest::serve_prometheus_import(w, r, scope, is_pushgateway);
        return true;
    }
    match tenant_route(trim_datadog_slash(&p.suffix, "datadog/")) {
        Some(route) => ingest::serve(w, r, scope, route),
        None => {
            let suffix = trim_datadog_slash(&p.suffix, "datadog/");
            errorf(w, r, &anyhow::anyhow!("unsupported multitenant path suffix: {}", Quoted(suffix)));
        }
    }
    true
}

/// Handles a request to the servers at `-opentsdbHTTPListenAddr` and `-opentsdbListenAddr`.
pub fn handle_opentsdb_http(req: &mut HttpRequest<'_>) -> Result<()> {
    let path = parse_request_uri(&req.uri).0.replace("//", "/");
    if !remotewrite::is_multitenancy_enabled() {
        if path != "/api/put" {
            bail!("unsupported path requested: {}; expecting '/api/put'", Quoted(&path));
        }
        return crate::opentsdbhttp::insert_handler(None, req);
    }
    let at = get_auth_token_from_path(&path, &req.headers)
        .with_context(|| format!("cannot obtain auth token from path {}", Quoted(&path)))?;
    crate::opentsdbhttp::insert_handler(at.as_ref(), req)
}

fn get_auth_token_from_path(path: &str, headers: &Headers) -> Result<Option<Token>> {
    let p = parse_tenant_path(path, headers).context("cannot parse multitenant path")?;
    if p.prefix != "insert" {
        bail!(r#"unsupported multitenant prefix: {}; expected "insert""#, Quoted(&p.prefix));
    }
    if p.suffix != "opentsdb/api/put" {
        bail!("unsupported path requested: {}; expecting 'opentsdb/api/put'", Quoted(&p.suffix));
    }
    Token::parse_possible_multitenant(&p.auth_token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_token_is_reported_like_in_the_single_node_version() {
        let err = get_auth_token_from_path("/insert/a:b/opentsdb/api/put", &Headers::default()).unwrap_err();
        let want = r#"cannot parse accountID from "a": strconv.ParseUint: parsing "a": invalid syntax"#;
        assert_eq!(format!("{err:#}"), want);
    }

    #[test]
    fn index_page_is_served_for_get_only() {
        let mut w = ResponseWriter::recorder();
        assert!(handle(&mut w, &mut Request::new("GET", "/").unwrap()));
        let body = String::from_utf8_lossy(w.body()).into_owned();
        assert!(body.starts_with("<h2>esmagent</h2>Version "), "{body}");
        assert!(!handle(&mut ResponseWriter::recorder(), &mut Request::new("POST", "/").unwrap()));
    }

    #[test]
    fn auth_key_protected_paths() {
        for (path, want) in [
            ("/-/reload", true),
            ("//config", true),
            ("/remotewrite-relabel-config", true),
            ("/api/v1/status//remotewrite-url-relabel-config", true),
            ("/targets", false),
            ("/api/v1/write", false),
        ] {
            assert_eq!(is_auth_key_protected_path(&Request::new("GET", path).unwrap()), want, "{path}");
        }
    }

    #[test]
    fn multitenant_requests() {
        let f = |path: &str, want: Option<(u16, &str)>| {
            let mut w = ResponseWriter::recorder();
            let handled = handle_multitenant(&mut w, &mut Request::new("POST", path).unwrap(), path);
            let got = handled.then(|| (w.status(), String::from_utf8_lossy(w.body()).into_owned()));
            assert_eq!(got.as_ref().map(|(status, body)| (*status, body.trim_end())), want, "{path}");
        };
        f("/foo", None);
        f("/select/0/prometheus/api/v1/write", None);
        f("/insert/0/datadog/api/v1/validate/", Some((200, r#"{"valid":true}"#)));
        f("/insert/newrelic", Some((202, STATUS_OK)));
        f("/insert/0/foo", Some((400, r#"unsupported multitenant path suffix: "foo""#)));
        f("/insert/0/influx/ping", Some((400, r#"unsupported multitenant path suffix: "influx/ping""#)));
    }

    const STATUS_OK: &str = r#"{"status":"ok"}"#;

    #[test]
    fn opentsdb_auth_token() {
        let f = |path: &str| get_auth_token_from_path(path, &Headers::new()).map_err(|e| format!("{e:#}"));
        assert_eq!(f("/insert/1:2/opentsdb/api/put"), Ok(Some(Token { account_id: 1, project_id: 2 })));
        assert_eq!(f("/insert/multitenant/opentsdb/api/put"), Ok(None));
        assert!(f("/select/1/opentsdb/api/put").unwrap_err().starts_with("unsupported multitenant prefix"));
        assert!(f("/insert/1/api/put").unwrap_err().starts_with("unsupported path requested"));
        let mut headers = Headers::new();
        headers.set("AccountID", "5");
        let at = get_auth_token_from_path("/insert/opentsdb/api/put", &headers).unwrap();
        assert_eq!(at, Some(Token { account_id: 5, project_id: 0 }));
    }
}
