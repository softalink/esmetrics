//! The ingestion routes, with and without a tenant in the path.
use std::io::Write;
use std::sync::{Arc, LazyLock};

use anyhow::Result;
use esm_http::auth::Token;
use esm_http::httpserver::{Request, ResponseWriter, errorf};
use esm_protocol::influxutil;
use esm_protocol::protoparser::opentelemetry::firehose;
use esm_runtime::counter;
use esm_runtime::gofmt::Quoted;
use esm_runtime::metrics::Counter;

/// Declares the request counter, and the error counter if any, of a route.
macro_rules! route_metrics {
    ($prefix:literal, $requests:ident $(/ $errors:ident)?, $path:literal, $protocol:literal) => {
        counter!($requests, concat!($prefix, "_requests_total{path=\"", $path, "\", protocol=\"", $protocol, "\"}"));
        $(counter!($errors, concat!($prefix, "_request_errors_total{path=\"", $path, "\", protocol=\"", $protocol, "\"}"));)?
    };
}

route_metrics!("vmagent_http", WRITE / WRITE_ERRORS, "/api/v1/write", "promremotewrite");
route_metrics!("vmagent_http", VMIMPORT / VMIMPORT_ERRORS, "/api/v1/import", "vmimport");
route_metrics!("vmagent_http", CSVIMPORT / CSVIMPORT_ERRORS, "/api/v1/import/csv", "csvimport");
route_metrics!("vmagent_http", PROMIMPORT / PROMIMPORT_ERRORS, "/api/v1/import/prometheus", "prometheusimport");
route_metrics!("vmagent_http", NATIVE / NATIVE_ERRORS, "/api/v1/import/native", "nativeimport");
route_metrics!("vmagent_http", INFLUX_WRITE / INFLUX_WRITE_ERRORS, "/influx/write", "influx");
route_metrics!("vmagent_http", INFLUX_QUERY, "/influx/query", "influx");
route_metrics!("vmagent_http", INFLUX_HEALTH, "/influx/health", "influx");
route_metrics!("vmagent_http", INFLUX_PING, "/influx/ping", "influx");
route_metrics!("vmagent_http", DATADOG_V1 / DATADOG_V1_ERRORS, "/datadog/api/v1/series", "datadog");
route_metrics!("vmagent_http", DATADOG_V2 / DATADOG_V2_ERRORS, "/datadog/api/v2/series", "datadog");
route_metrics!("vmagent_http", SKETCHES / SKETCHES_ERRORS, "/datadog/api/beta/sketches", "datadog");
route_metrics!("vmagent_http", DATADOG_VALIDATE, "/datadog/api/v1/validate", "datadog");
route_metrics!("vmagent_http", DATADOG_CHECK_RUN, "/datadog/api/v1/check_run", "datadog");
route_metrics!("vmagent_http", DATADOG_INTAKE, "/datadog/intake", "datadog");
route_metrics!("vmagent_http", DATADOG_METADATA, "/datadog/api/v1/metadata", "datadog");
route_metrics!("vmagent_http", OPENTELEMETRY / OPENTELEMETRY_ERRORS, "/opentelemetry/v1/metrics", "opentelemetry");
route_metrics!("vmagent_http", ZABBIX / ZABBIX_ERRORS, "/zabbixconnector/api/v1/history", "zabbixconnector");
// These have another prefix in Go too.
route_metrics!("vm_http", NEWRELIC / NEWRELIC_ERRORS, "/newrelic/infra/v2/metrics/events/bulk", "newrelic");
route_metrics!("vm_http", NEWRELIC_INVENTORY, "/newrelic/inventory/deltas", "newrelic");
route_metrics!("vm_http", NEWRELIC_CHECK, "/newrelic", "newrelic");

/// Who the data belongs to.
#[derive(Clone, Copy)]
pub(super) enum Scope<'a> {
    /// The routes without tenants.
    SingleNode,
    /// The routes `/insert/<tenant>/...`; `None` stands for `multitenant`.
    Tenant(Option<&'a Token>),
}

impl<'a> Scope<'a> {
    fn token(self) -> Option<&'a Token> {
        match self {
            Scope::SingleNode => None,
            Scope::Tenant(at) => at,
        }
    }

    fn is_single_node(self) -> bool {
        matches!(self, Scope::SingleNode)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Route {
    PrometheusWrite,
    VmImport,
    CsvImport,
    NativeImport,
    InfluxWrite,
    InfluxQuery,
    InfluxHealth,
    InfluxPing,
    OpenTelemetry,
    Zabbix,
    NewRelicCheck,
    NewRelicInventory,
    NewRelicWrite,
    DatadogV1,
    DatadogV2,
    DatadogSketches,
    DatadogValidate,
    DatadogCheckRun,
    DatadogIntake,
    DatadogMetadata,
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

const STATUS_OK: &str = r#"{"status":"ok"}"#;

/// Some clients expect the InfluxDB version.
/// See <https://github.com/ntop/ntopng/issues/5449#issuecomment-1005347597>
fn add_influx_response_headers(w: &mut ResponseWriter) {
    w.set_header("X-Influxdb-Version", "1.8.0");
}

type Metric = LazyLock<Arc<Counter>>;
type Handler = fn(Option<&Token>, &mut Request) -> Result<()>;

/// Runs an ingestion handler. Returns whether it succeeded; otherwise the error has been sent.
fn ingest(
    w: &mut ResponseWriter,
    r: &mut Request,
    scope: Scope<'_>,
    (requests, errors): (&Metric, &Metric),
    handler: Handler,
) -> bool {
    requests.inc();
    if let Err(e) = handler(scope.token(), r) {
        errors.inc();
        errorf(w, r, &e);
        return false;
    }
    true
}

/// Serves `/api/v1/import/prometheus` and the paths below it. Pushgateway clients expect the status 200.
///
/// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/3636>
pub(super) fn serve_prometheus_import(w: &mut ResponseWriter, r: &mut Request, scope: Scope<'_>, is_pushgateway: bool) {
    if ingest(w, r, scope, (&PROMIMPORT, &PROMIMPORT_ERRORS), crate::prometheusimport::insert_handler) {
        w.write_header(if is_pushgateway { 200 } else { 204 });
    }
}

pub(super) fn serve(w: &mut ResponseWriter, r: &mut Request, scope: Scope<'_>, route: Route) {
    let no_content: (&(&Metric, &Metric), Handler) = match route {
        Route::PrometheusWrite => (&(&WRITE, &WRITE_ERRORS), crate::promremotewrite::insert_handler),
        Route::VmImport => (&(&VMIMPORT, &VMIMPORT_ERRORS), crate::vmimport::insert_handler),
        Route::CsvImport => (&(&CSVIMPORT, &CSVIMPORT_ERRORS), crate::csvimport::insert_handler),
        Route::NativeImport => (&(&NATIVE, &NATIVE_ERRORS), crate::native::insert_handler),
        Route::InfluxWrite => {
            if scope.is_single_node() {
                add_influx_response_headers(w);
            }
            (&(&INFLUX_WRITE, &INFLUX_WRITE_ERRORS), crate::influx::insert_handler)
        }
        _ => return serve_with_body(w, r, scope, route),
    };
    if ingest(w, r, scope, *no_content.0, no_content.1) {
        w.write_header(204);
    }
}

/// The routes which don't just respond with the status 204.
fn serve_with_body(w: &mut ResponseWriter, r: &mut Request, scope: Scope<'_>, route: Route) {
    match route {
        Route::InfluxQuery => {
            INFLUX_QUERY.inc();
            if scope.is_single_node() {
                add_influx_response_headers(w);
            }
            let mut body = String::new();
            influxutil::write_database_names(&mut body);
            w.set_header("Content-Type", influxutil::DATABASE_NAMES_CONTENT_TYPE);
            reply(w, &body);
        }
        Route::InfluxHealth => {
            INFLUX_HEALTH.inc();
            add_influx_response_headers(w);
            reply(w, influxutil::HEALTH_CHECK_RESPONSE);
        }
        Route::InfluxPing => {
            INFLUX_PING.inc();
            add_influx_response_headers(w);
            w.write_header(204);
        }
        Route::OpenTelemetry => {
            let metrics = (&OPENTELEMETRY, &OPENTELEMETRY_ERRORS);
            if ingest(w, r, scope, metrics, crate::opentelemetry::insert_handler) {
                firehose::write_success_response(w, r);
            }
        }
        Route::Zabbix => {
            ZABBIX.inc();
            match crate::zabbixconnector::insert_handler(scope.token(), r) {
                Ok(()) => w.write_header(200),
                Err(e) => {
                    ZABBIX_ERRORS.inc();
                    json(w, 400, &format!(r#"{{"error":{}}}"#, Quoted(&format!("{e:#}"))));
                }
            }
        }
        Route::NewRelicCheck => {
            NEWRELIC_CHECK.inc();
            json(w, 202, STATUS_OK);
        }
        Route::NewRelicInventory => {
            NEWRELIC_INVENTORY.inc();
            json(w, 202, r#"{"payload":{"version": 1, "state": {}, "reset": "false"}}"#);
        }
        Route::NewRelicWrite => {
            if ingest(w, r, scope, (&NEWRELIC, &NEWRELIC_ERRORS), crate::newrelic::insert_handler) {
                json(w, 202, STATUS_OK);
            }
        }
        Route::DatadogV1 => {
            if ingest(w, r, scope, (&DATADOG_V1, &DATADOG_V1_ERRORS), crate::datadogv1::insert_handler) {
                datadog_accepted(w, scope);
            }
        }
        Route::DatadogV2 => {
            // See https://docs.datadoghq.com/api/latest/metrics/#submit-metrics
            if ingest(w, r, scope, (&DATADOG_V2, &DATADOG_V2_ERRORS), crate::datadogv2::insert_handler) {
                datadog_accepted(w, scope);
            }
        }
        Route::DatadogSketches => {
            if ingest(w, r, scope, (&SKETCHES, &SKETCHES_ERRORS), crate::datadogsketches::insert_handler) {
                w.write_header(202);
            }
        }
        Route::DatadogValidate => {
            // See https://docs.datadoghq.com/api/latest/authentication/#validate-api-key
            DATADOG_VALIDATE.inc();
            json(w, 200, r#"{"valid":true}"#);
        }
        Route::DatadogCheckRun => {
            // See https://docs.datadoghq.com/api/latest/service-checks/#submit-a-service-check
            DATADOG_CHECK_RUN.inc();
            json(w, 202, STATUS_OK);
        }
        Route::DatadogIntake => {
            DATADOG_INTAKE.inc();
            json(w, 200, "{}");
        }
        Route::DatadogMetadata => {
            DATADOG_METADATA.inc();
            json(w, 200, "{}");
        }
        // These are handled by `serve`.
        Route::PrometheusWrite | Route::VmImport | Route::CsvImport | Route::NativeImport | Route::InfluxWrite => {}
    }
}

/// As in Go, the response to requests with a tenant has no explicit `Content-Type`.
fn datadog_accepted(w: &mut ResponseWriter, scope: Scope<'_>) {
    if scope.is_single_node() {
        return json(w, 202, STATUS_OK);
    }
    w.write_header(202);
    reply(w, STATUS_OK);
}
