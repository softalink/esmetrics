//! The HTTP routes of `main.go`.
use std::io::Write;
use std::sync::{Arc, LazyLock};

use vm_http::httpserver::{Request, ResponseWriter, check_auth_flag, errorf};
use vm_protocol::influxutil;
use vm_protocol::protoparser::opentelemetry::firehose;
use vm_protocol::protoparser::protoparserutil::handle_vm_proto_server_handshake;
use vm_runtime::gofmt::Quoted;
use vm_runtime::metrics::{Histogram, get_or_create_histogram};
use vm_runtime::{clock, counter, procutil};
use vm_util::stringsutil::json_string;

use crate::flags::{CONFIG_AUTH_KEY, RELOAD_AUTH_KEY};
use crate::promscrape::Promscrape;

static REQUEST_DURATION: LazyLock<Arc<Histogram>> =
    LazyLock::new(|| get_or_create_histogram("vminsert_request_duration_seconds"));
vm_runtime::inventory::submit! {
    vm_runtime::metrics::Init(|| { LazyLock::force(&REQUEST_DURATION); })
}

/// Declares the request counter of a route.
macro_rules! requests {
    ($ident:ident, $path:literal $(, $protocol:literal)?) => {
        counter!($ident, concat!("vm_http_requests_total{path=\"", $path, "\"" $(, ", protocol=\"", $protocol, "\"")?, "}"));
    };
}

/// Declares the request and error counters of a route.
macro_rules! route_metrics {
    ($requests:ident, $errors:ident, $path:literal $(, $protocol:literal)?) => {
        requests!($requests, $path $(, $protocol)?);
        counter!($errors, concat!("vm_http_request_errors_total{path=\"", $path, "\"" $(, ", protocol=\"", $protocol, "\"")?, "}"));
    };
}

route_metrics!(PROM_WRITE, PROM_WRITE_ERRORS, "/api/v1/write", "promremotewrite");
route_metrics!(VMIMPORT, VMIMPORT_ERRORS, "/api/v1/import", "vmimport");
route_metrics!(CSVIMPORT, CSVIMPORT_ERRORS, "/api/v1/import/csv", "csvimport");
route_metrics!(PROMIMPORT, PROMIMPORT_ERRORS, "/api/v1/import/prometheus", "prometheusimport");
route_metrics!(NATIVE, NATIVE_ERRORS, "/api/v1/import/native", "nativeimport");
route_metrics!(INFLUX_WRITE, INFLUX_WRITE_ERRORS, "/influx/write", "influx");
requests!(INFLUX_QUERY, "/influx/query", "influx");
requests!(INFLUX_HEALTH, "/influx/health", "influx");
requests!(INFLUX_PING, "/influx/ping", "influx");
route_metrics!(DATADOG_V1, DATADOG_V1_ERRORS, "/datadog/api/v1/series", "datadog");
route_metrics!(DATADOG_V2, DATADOG_V2_ERRORS, "/datadog/api/v2/series", "datadog");
route_metrics!(DATADOG_SKETCHES, DATADOG_SKETCHES_ERRORS, "/datadog/api/beta/sketches", "datadog");
requests!(DATADOG_VALIDATE, "/datadog/api/v1/validate", "datadog");
requests!(DATADOG_CHECK_RUN, "/datadog/api/v1/check_run", "datadog");
requests!(DATADOG_INTAKE, "/datadog/intake", "datadog");
requests!(DATADOG_METADATA, "/datadog/api/v1/metadata", "datadog");
route_metrics!(OPENTELEMETRY, OPENTELEMETRY_ERRORS, "/opentelemetry/v1/metrics", "opentelemetry");
route_metrics!(ZABBIX, ZABBIX_ERRORS, "/zabbixconnector/api/v1/history", "zabbixconnector");
route_metrics!(NEWRELIC, NEWRELIC_ERRORS, "/newrelic/infra/v2/metrics/events/bulk", "newrelic");
requests!(NEWRELIC_INVENTORY, "/newrelic/inventory/deltas", "newrelic");
requests!(NEWRELIC_CHECK, "/newrelic", "newrelic");
requests!(TARGETS, "/targets");
requests!(SERVICE_DISCOVERY, "/service-discovery");
requests!(API_V1_TARGETS, "/api/v1/targets");
route_metrics!(TARGET_RESPONSE, TARGET_RESPONSE_ERRORS, "/target_response");
requests!(CONFIG, "/config");
requests!(STATUS_CONFIG, "/api/v1/status/config");
requests!(RELOAD, "/-/reload");

/// Handles the requests of the insert layer. Returns false for other paths.
pub fn request_handler(w: &mut ResponseWriter, r: &mut Request) -> bool {
    let start = clock::monotonic_nanos();
    let handled = route(w, r);
    REQUEST_DURATION.update_duration(start);
    handled
}

fn reply(w: &mut ResponseWriter, body: &str) {
    // A failure means the client has gone.
    let _ = w.write_all(body.as_bytes());
}

fn json(w: &mut ResponseWriter, status: u16, body: &str) {
    w.set_header("Content-Type", "application/json");
    w.write_header(status);
    reply(w, body);
}

/// Runs an ingestion handler; on success `ok` writes the response.
fn ingest(
    w: &mut ResponseWriter,
    r: &mut Request,
    requests: &vm_runtime::metrics::Counter,
    errors: &vm_runtime::metrics::Counter,
    handler: fn(&mut Request) -> anyhow::Result<()>,
    ok: impl FnOnce(&mut ResponseWriter, &Request),
) {
    requests.inc();
    match handler(r) {
        Ok(()) => ok(w, r),
        Err(e) => {
            errors.inc();
            errorf(w, r, &e);
        }
    }
}

fn no_content(w: &mut ResponseWriter, _: &Request) {
    w.write_header(204);
}

fn accepted(w: &mut ResponseWriter, _: &Request) {
    json(w, 202, r#"{"status":"ok"}"#);
}

fn firehose_success(w: &mut ResponseWriter, r: &Request) {
    let request_id = r.header("X-Amz-Firehose-Request-Id");
    if request_id.is_empty() {
        // This isn't an AWS Firehose request.
        w.write_header(200);
        return;
    }
    let body = firehose::response_body(request_id, clock::now_nanos() / 1_000_000, None);
    w.set_header("Content-Type", "application/json");
    w.set_header("Content-Length", &body.len().to_string());
    reply(w, &body);
}

fn route(w: &mut ResponseWriter, r: &mut Request) -> bool {
    let mut path = r.path().replace("//", "/");
    if path.starts_with("/static") {
        let raw = r.path().to_owned();
        crate::static_files::serve(w, r, &raw);
        return true;
    }
    if path.starts_with("/prometheus/static") {
        let stripped = path.trim_start_matches("/prometheus").to_owned();
        crate::static_files::serve(w, r, &stripped);
        return true;
    }
    if path.starts_with("/prometheus/api/v1/import/prometheus") || path.starts_with("/api/v1/import/prometheus") {
        // Pushgateway clients expect 200.
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/3636
        let pushgateway = path.trim_start_matches("/prometheus").starts_with("/api/v1/import/prometheus/metrics/job/");
        ingest(w, r, &PROMIMPORT, &PROMIMPORT_ERRORS, crate::prometheusimport::insert_handler, |w, _| {
            w.write_header(if pushgateway { 200 } else { 204 })
        });
        return true;
    }
    if path.starts_with("/datadog/") {
        // The legacy DataDog agent adds a suffix.
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/pull/2670
        path.truncate(path.strip_suffix('/').map_or(path.len(), str::len));
    }
    match path.as_str() {
        "/prometheus/api/v1/write" | "/api/v1/write" | "/api/v1/push" | "/prometheus/api/v1/push" => {
            let version = r.query().get("get_vm_proto_version").to_owned();
            if let Some(body) = handle_vm_proto_server_handshake(&version) {
                reply(w, body);
                return true;
            }
            ingest(w, r, &PROM_WRITE, &PROM_WRITE_ERRORS, crate::promremotewrite::insert_handler, no_content);
        }
        "/prometheus/api/v1/import" | "/api/v1/import" => {
            ingest(w, r, &VMIMPORT, &VMIMPORT_ERRORS, crate::vmimport::insert_handler, no_content);
        }
        "/prometheus/api/v1/import/csv" | "/api/v1/import/csv" => {
            ingest(w, r, &CSVIMPORT, &CSVIMPORT_ERRORS, crate::csvimport::insert_handler, no_content);
        }
        "/prometheus/api/v1/import/native" | "/api/v1/import/native" => {
            ingest(w, r, &NATIVE, &NATIVE_ERRORS, crate::native::insert_handler, no_content);
        }
        "/influx/write" | "/influx/api/v2/write" | "/write" | "/api/v2/write" => {
            add_influx_response_headers(w);
            ingest(w, r, &INFLUX_WRITE, &INFLUX_WRITE_ERRORS, crate::influx::insert_handler_for_http, no_content);
        }
        "/influx/query" | "/query" => {
            INFLUX_QUERY.inc();
            add_influx_response_headers(w);
            let mut body = String::new();
            influxutil::write_database_names(&mut body);
            w.set_header("Content-Type", influxutil::DATABASE_NAMES_CONTENT_TYPE);
            reply(w, &body);
        }
        "/influx/health" => {
            INFLUX_HEALTH.inc();
            add_influx_response_headers(w);
            reply(w, influxutil::HEALTH_CHECK_RESPONSE);
        }
        "/influx/ping" => {
            INFLUX_PING.inc();
            add_influx_response_headers(w);
            w.write_header(204);
        }
        "/opentelemetry/api/v1/push" | "/opentelemetry/v1/metrics" => {
            let handler = crate::opentelemetry::insert_handler;
            ingest(w, r, &OPENTELEMETRY, &OPENTELEMETRY_ERRORS, handler, firehose_success);
        }
        "/zabbixconnector/api/v1/history" => {
            ZABBIX.inc();
            match crate::zabbixconnector::insert_handler(r) {
                Ok(()) => w.write_header(200),
                Err(e) => {
                    ZABBIX_ERRORS.inc();
                    json(w, 400, &format!(r#"{{"error":{}}}"#, Quoted(&format!("{e:#}"))));
                }
            }
        }
        "/newrelic" => {
            NEWRELIC_CHECK.inc();
            accepted(w, r);
        }
        "/newrelic/inventory/deltas" => {
            NEWRELIC_INVENTORY.inc();
            json(w, 202, r#"{"payload":{"version": 1, "state": {}, "reset": "false"}}"#);
        }
        "/newrelic/infra/v2/metrics/events/bulk" => {
            ingest(w, r, &NEWRELIC, &NEWRELIC_ERRORS, crate::newrelic::insert_handler, accepted);
        }
        "/datadog/api/v1/series" => {
            ingest(w, r, &DATADOG_V1, &DATADOG_V1_ERRORS, crate::datadogv1::insert_handler, accepted);
        }
        "/datadog/api/v2/series" => {
            // See https://docs.datadoghq.com/api/latest/metrics/#submit-metrics
            ingest(w, r, &DATADOG_V2, &DATADOG_V2_ERRORS, crate::datadogv2::insert_handler, accepted);
        }
        "/datadog/api/beta/sketches" => {
            let handler = crate::datadogsketches::insert_handler;
            ingest(w, r, &DATADOG_SKETCHES, &DATADOG_SKETCHES_ERRORS, handler, |w, _| w.write_header(202));
        }
        "/datadog/api/v1/validate" => {
            // See https://docs.datadoghq.com/api/latest/authentication/#validate-api-key
            DATADOG_VALIDATE.inc();
            json(w, 200, r#"{"valid":true}"#);
        }
        "/datadog/api/v1/check_run" => {
            // See https://docs.datadoghq.com/api/latest/service-checks/#submit-a-service-check
            DATADOG_CHECK_RUN.inc();
            accepted(w, r);
        }
        "/datadog/intake" => {
            DATADOG_INTAKE.inc();
            json(w, 200, "{}");
        }
        "/datadog/api/v1/metadata" => {
            DATADOG_METADATA.inc();
            json(w, 200, "{}");
        }
        "/prometheus/-/reload" | "/-/reload" => {
            if check_auth_flag(w, r, RELOAD_AUTH_KEY.get()) {
                RELOAD.inc();
                procutil::self_sighup();
                w.write_header(200);
            }
        }
        _ => return promscrape_route(w, r, &path),
    }
    true
}

/// The pages of the scraper.
fn promscrape_route(w: &mut ResponseWriter, r: &mut Request, path: &str) -> bool {
    let scraper: Option<Arc<dyn Promscrape>> = crate::lifecycle::promscrape();
    match path {
        "/prometheus/config" | "/config" => {
            if check_auth_flag(w, r, CONFIG_AUTH_KEY.get()) {
                CONFIG.inc();
                w.set_header("Content-Type", "text/plain; charset=utf-8");
                let data = config_data(scraper.as_deref());
                let _ = w.write_all(&data);
            }
        }
        "/prometheus/api/v1/status/config" | "/api/v1/status/config" => {
            // See https://prometheus.io/docs/prometheus/latest/querying/api/#config
            if check_auth_flag(w, r, CONFIG_AUTH_KEY.get()) {
                STATUS_CONFIG.inc();
                let data = config_data(scraper.as_deref());
                let yaml = json_string(&String::from_utf8_lossy(&data));
                json(w, 200, &format!(r#"{{"status":"success","data":{{"yaml":{yaml}}}}}"#));
            }
        }
        "/ready" => match scraper.map_or(0, |s| s.pending_scrape_configs()) {
            pending if pending > 0 => {
                w.error(&format!("waiting for scrape config to init targets, configs left: {pending}"), 425);
            }
            _ => {
                w.set_header("Content-Type", "text/plain; charset=utf-8");
                w.write_header(200);
                reply(w, "OK");
            }
        },
        _ => {
            let Some(scraper) = scraper else { return false };
            match path {
                "/prometheus/targets" | "/targets" => {
                    TARGETS.inc();
                    scraper.write_human_readable_targets_status(w, r);
                }
                "/prometheus/service-discovery" | "/service-discovery" => {
                    SERVICE_DISCOVERY.inc();
                    scraper.write_service_discovery(w, r);
                }
                "/prometheus/api/v1/targets" | "/api/v1/targets" => {
                    API_V1_TARGETS.inc();
                    w.set_header("Content-Type", "application/json");
                    // https://prometheus.io/docs/prometheus/latest/querying/api/#targets
                    let state = r.form_value("state").to_owned();
                    let scrape_pool = r.form_value("scrapePool").to_owned();
                    scraper.write_api_v1_targets(w, &state, &scrape_pool);
                }
                "/prometheus/target_response" | "/target_response" => {
                    TARGET_RESPONSE.inc();
                    if let Err(e) = scraper.write_target_response(w, r) {
                        TARGET_RESPONSE_ERRORS.inc();
                        errorf(w, r, &e);
                    }
                }
                _ => return false,
            }
        }
    }
    true
}

fn config_data(scraper: Option<&dyn Promscrape>) -> Vec<u8> {
    let mut data = Vec::new();
    if let Some(s) = scraper {
        s.write_config_data(&mut data);
    }
    data
}

fn add_influx_response_headers(w: &mut ResponseWriter) {
    // Some clients expect the InfluxDB version.
    // See https://github.com/ntop/ntopng/issues/5449#issuecomment-1005347597
    w.set_header("X-Influxdb-Version", "1.8.0");
}
