//! The status pages and the reload of configs.
use std::io::Write;

use esm_http::httpserver::{Request, ResponseWriter, check_auth_flag, errorf};
use esm_runtime::flagutil::{Flag, Password};
use esm_runtime::{counter, flag, procutil};
use esm_util::stringsutil::json_string;

use crate::remotewrite;

flag!(CONFIG_AUTH_KEY: Password, "configAuthKey", Password::new("configAuthKey"),
    "Authorization key for accessing /config and /remotewrite-.*-config pages. It must be passed via authKey query arg. It overrides -httpAuth.*");
flag!(RELOAD_AUTH_KEY: Password, "reloadAuthKey", Password::new("reloadAuthKey"),
    "Auth key for /-/reload http endpoint. It must be passed via authKey query arg. It overrides -httpAuth.*");

counter!(TARGETS, r#"vmagent_http_requests_total{path="/targets"}"#);
counter!(SERVICE_DISCOVERY, r#"vmagent_http_requests_total{path="/service-discovery"}"#);
counter!(METRIC_RELABEL_DEBUG, r#"vmagent_http_requests_total{path="/metric-relabel-debug"}"#);
counter!(TARGET_RELABEL_DEBUG, r#"vmagent_http_requests_total{path="/target-relabel-debug"}"#);
counter!(API_V1_TARGETS, r#"vmagent_http_requests_total{path="/api/v1/targets"}"#);
counter!(TARGET_RESPONSE, r#"vmagent_http_requests_total{path="/target_response"}"#);
counter!(TARGET_RESPONSE_ERRORS, r#"vmagent_http_request_errors_total{path="/target_response"}"#);
counter!(CONFIG, r#"vmagent_http_requests_total{path="/config"}"#);
counter!(STATUS_CONFIG, r#"vmagent_http_requests_total{path="/api/v1/status/config"}"#);
counter!(RELABEL_CONFIG, r#"vmagent_http_requests_total{path="/remotewrite-relabel-config"}"#);
counter!(STATUS_RELABEL_CONFIG, r#"vmagent_http_requests_total{path="/api/v1/status/remotewrite-relabel-config"}"#);
counter!(URL_RELABEL_CONFIG, r#"vmagent_http_requests_total{path="/remotewrite-url-relabel-config"}"#);
counter!(
    STATUS_URL_RELABEL_CONFIG,
    r#"vmagent_http_requests_total{path="/api/v1/status/remotewrite-url-relabel-config"}"#
);
counter!(RELOAD, r#"vmagent_http_requests_total{path="/-/reload"}"#);

/// Whether [`serve`] verifies `-configAuthKey` or `-reloadAuthKey` for the normalized `path`.
pub(super) fn is_auth_key_protected(path: &str) -> bool {
    matches!(
        path,
        "/prometheus/config"
            | "/config"
            | "/prometheus/api/v1/status/config"
            | "/api/v1/status/config"
            | "/remotewrite-relabel-config"
            | "/api/v1/status/remotewrite-relabel-config"
            | "/remotewrite-url-relabel-config"
            | "/api/v1/status/remotewrite-url-relabel-config"
            | "/prometheus/-/reload"
            | "/-/reload"
    )
}

fn promscrape_config() -> Vec<u8> {
    let mut data = Vec::new();
    // Writing to a vector doesn't fail.
    let _ = esm_promscrape::write_config_data(&mut data);
    data
}

fn is_allowed(w: &mut ResponseWriter, r: &mut Request, key: &Flag<Password>) -> bool {
    check_auth_flag(w, r, key.get())
}

fn write_config(w: &mut ResponseWriter, data: &[u8]) {
    w.set_header("Content-Type", "text/plain; charset=utf-8");
    // A failure means the client has gone.
    let _ = w.write_all(data);
}

fn write_config_json(w: &mut ResponseWriter, data: &[u8]) {
    w.set_header("Content-Type", "application/json");
    let yaml = json_string(&String::from_utf8_lossy(data));
    let _ = write!(w, r#"{{"status":"success","data":{{"yaml":{yaml}}}}}"#);
}

/// Serves a page. Returns false for other paths. Errors of writing the pages are ignored, since they mean
/// that the client has gone.
pub(super) fn serve(w: &mut ResponseWriter, r: &mut Request, path: &str) -> bool {
    match path {
        "/prometheus/targets" | "/targets" => {
            TARGETS.inc();
            let _ = esm_promscrape::write_human_readable_targets_status(w, r);
        }
        "/prometheus/service-discovery" | "/service-discovery" => {
            SERVICE_DISCOVERY.inc();
            let _ = esm_promscrape::write_service_discovery(w, r);
        }
        "/prometheus/metric-relabel-debug" | "/metric-relabel-debug" => {
            METRIC_RELABEL_DEBUG.inc();
            let global = remotewrite::relabel_config_data();
            let per_url = remotewrite::url_relabel_configs();
            let _ = esm_promscrape::write_metric_relabel_debug(w, r, &String::from_utf8_lossy(&global), &per_url);
        }
        "/prometheus/target-relabel-debug" | "/target-relabel-debug" => {
            TARGET_RELABEL_DEBUG.inc();
            let _ = esm_promscrape::write_target_relabel_debug(w, r);
        }
        "/prometheus/api/v1/targets" | "/api/v1/targets" => {
            API_V1_TARGETS.inc();
            w.set_header("Content-Type", "application/json");
            // https://prometheus.io/docs/prometheus/latest/querying/api/#targets
            let state = r.form_value("state").to_owned();
            let scrape_pool = r.form_value("scrapePool").to_owned();
            let _ = esm_promscrape::write_api_v1_targets(w, &state, &scrape_pool);
        }
        "/prometheus/target_response" | "/target_response" => {
            TARGET_RESPONSE.inc();
            if let Err(e) = esm_promscrape::write_target_response(w, r) {
                TARGET_RESPONSE_ERRORS.inc();
                errorf(w, r, &e);
            }
        }
        "/prometheus/config" | "/config" => {
            if is_allowed(w, r, &CONFIG_AUTH_KEY) {
                CONFIG.inc();
                write_config(w, &promscrape_config());
            }
        }
        "/prometheus/api/v1/status/config" | "/api/v1/status/config" => {
            // See https://prometheus.io/docs/prometheus/latest/querying/api/#config
            if is_allowed(w, r, &CONFIG_AUTH_KEY) {
                STATUS_CONFIG.inc();
                write_config_json(w, &promscrape_config());
            }
        }
        "/remotewrite-relabel-config" => {
            if is_allowed(w, r, &CONFIG_AUTH_KEY) {
                RELABEL_CONFIG.inc();
                write_config(w, &remotewrite::relabel_config_data());
            }
        }
        "/api/v1/status/remotewrite-relabel-config" => {
            if is_allowed(w, r, &CONFIG_AUTH_KEY) {
                STATUS_RELABEL_CONFIG.inc();
                write_config_json(w, &remotewrite::relabel_config_data());
            }
        }
        "/remotewrite-url-relabel-config" => {
            if is_allowed(w, r, &CONFIG_AUTH_KEY) {
                URL_RELABEL_CONFIG.inc();
                write_config(w, remotewrite::url_relabel_config_data().as_bytes());
            }
        }
        "/api/v1/status/remotewrite-url-relabel-config" => {
            if is_allowed(w, r, &CONFIG_AUTH_KEY) {
                STATUS_URL_RELABEL_CONFIG.inc();
                write_config_json(w, remotewrite::url_relabel_config_data().as_bytes());
            }
        }
        "/prometheus/-/reload" | "/-/reload" => {
            if is_allowed(w, r, &RELOAD_AUTH_KEY) {
                RELOAD.inc();
                procutil::self_sighup();
                w.write_header(200);
            }
        }
        "/ready" => {
            let pending = esm_promscrape::pending_scrape_configs();
            if pending > 0 {
                w.error(&format!("waiting for scrapes to init, left: {pending}"), 425);
            } else {
                w.set_header("Content-Type", "text/plain; charset=utf-8");
                w.write_header(200);
                let _ = w.write_all(b"OK");
            }
        }
        _ => return false,
    }
    true
}
