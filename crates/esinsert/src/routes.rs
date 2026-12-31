//! The HTTP routes of `main.go`. Their paths have the form `/insert/<tenant>/<suffix>`.
use std::sync::{Arc, LazyLock};

use anyhow::Context;
use esm_http::auth::Token;
use esm_http::httpserver::{self, Request, ResponseWriter, errorf, parse_path_and_headers, parse_tenant_path};
use esm_protocol::influxutil;
use esm_protocol::protoparser::opentelemetry::firehose;
use esm_protocol::protoparser::protoparserutil::handle_vm_proto_server_handshake;
use esm_runtime::gofmt::Quoted;
use esm_runtime::metrics::{Histogram, get_or_create_histogram};
use esm_runtime::{clock, counter};

use crate::common::At;
use crate::flags::ENABLE_MULTITENANCY_VIA_HEADERS;
use crate::responses::*;

static REQUEST_DURATION: LazyLock<Arc<Histogram>> =
    LazyLock::new(|| get_or_create_histogram("vminsert_request_duration_seconds"));
esm_runtime::inventory::submit! {
    esm_runtime::metrics::Init(|| { LazyLock::force(&REQUEST_DURATION); })
}

route_metrics!(PROM_WRITE, PROM_WRITE_ERRORS, "/insert/{}/prometheus/", "promremotewrite");
route_metrics!(VMIMPORT, VMIMPORT_ERRORS, "/insert/{}/prometheus/api/v1/import", "vmimport");
route_metrics!(CSVIMPORT, CSVIMPORT_ERRORS, "/insert/{}/prometheus/api/v1/import/csv", "csvimport");
route_metrics!(PROMIMPORT, PROMIMPORT_ERRORS, "/insert/{}/prometheus/api/v1/import/prometheus", "prometheusimport");
route_metrics!(NATIVE, NATIVE_ERRORS, "/insert/{}/prometheus/api/v1/import/native", "nativeimport");
route_metrics!(INFLUX_WRITE, INFLUX_WRITE_ERRORS, "/insert/{}/influx/write", "influx");
requests!(INFLUX_QUERY, "/insert/{}/influx/query", "influx");
requests!(INFLUX_HEALTH, "/insert/{}/influx/health", "influx");
requests!(INFLUX_PING, "/insert/{}/influx/ping", "influx");
route_metrics!(OPENTELEMETRY, OPENTELEMETRY_ERRORS, "/insert/{}/opentelemetry/v1/metrics", "opentelemetry");
route_metrics!(NEWRELIC, NEWRELIC_ERRORS, "/insert/{}/newrelic/infra/v2/metrics/events/bulk", "newrelic");
requests!(NEWRELIC_INVENTORY, "/insert/{}/newrelic/inventory/deltas", "newrelic");
requests!(NEWRELIC_CHECK, "/insert/{}/newrelic", "newrelic");
route_metrics!(DATADOG_V1, DATADOG_V1_ERRORS, "/insert/{}/datadog/api/v1/series", "datadog");
route_metrics!(DATADOG_V2, DATADOG_V2_ERRORS, "/insert/{}/datadog/api/v2/series", "datadog");
route_metrics!(DATADOG_SKETCHES, DATADOG_SKETCHES_ERRORS, "/insert/{}/datadog/api/beta/sketches", "datadog");
route_metrics!(ZABBIX, ZABBIX_ERRORS, "/insert/{}/zabbixconnector/api/v1/history", "zabbixconnector");
requests!(DATADOG_VALIDATE, "/insert/{}/datadog/api/v1/validate", "datadog");
requests!(DATADOG_CHECK_RUN, "/insert/{}/datadog/api/v1/check_run", "datadog");
requests!(DATADOG_INTAKE, "/insert/{}/datadog/intake", "datadog");
requests!(DATADOG_METADATA, "/insert/{}/datadog/api/v1/metadata", "datadog");

const INDEX: &str = "esinsert - a component of EsMetrics cluster<br/>
\t\t\t<a href=\"https://docs.victoriametrics.com/victoriametrics/cluster-victoriametrics/\">docs</a><br>
";

/// Handles an HTTP request. Returns false if the path is unknown.
pub fn request_handler(w: &mut ResponseWriter, r: &mut Request) -> bool {
    let start = clock::monotonic_nanos();
    let handled = handle(w, r);
    REQUEST_DURATION.update_duration(start);
    handled
}

fn parse_path(r: &Request) -> anyhow::Result<httpserver::Path> {
    if *ENABLE_MULTITENANCY_VIA_HEADERS.get() {
        parse_path_and_headers(r.path(), &r.headers)
    } else {
        parse_tenant_path(r.path())
    }
}

fn handle(w: &mut ResponseWriter, r: &mut Request) -> bool {
    if r.path() == "/" {
        if r.method != "GET" {
            return false;
        }
        w.set_header("Content-Type", "text/html; charset=utf-8");
        reply(w, INDEX);
        return true;
    }
    let path = match parse_path(r).with_context(|| format!("cannot parse path {}", Quoted(r.path()))) {
        Ok(path) => path,
        Err(e) => {
            errorf(w, r, &e);
            return true;
        }
    };
    if path.prefix != "insert" {
        // This is not our link.
        return false;
    }
    match Token::new_possible_multitenant(&path.auth_token).context("auth error") {
        Ok(at) => route(at, w, r, &path.suffix),
        Err(e) => {
            errorf(w, r, &e);
            true
        }
    }
}

fn route(at: At, w: &mut ResponseWriter, r: &mut Request, suffix: &str) -> bool {
    if suffix.starts_with("prometheus/api/v1/import/prometheus") {
        // Pushgateway clients expect 200.
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/3636
        let status = if suffix.starts_with("prometheus/api/v1/import/prometheus/metrics/job/") { 200 } else { 204 };
        let handler = crate::prometheusimport::insert_handler;
        ingest(at, w, r, &PROMIMPORT, &PROMIMPORT_ERRORS, handler, |w, _| w.write_header(status));
        return true;
    }
    let suffix = match suffix.strip_suffix('/') {
        // The legacy DataDog agent adds a slash.
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/pull/2670
        Some(trimmed) if suffix.starts_with("datadog/") => trimmed,
        _ => suffix,
    };
    match suffix {
        "prometheus/" | "prometheus" | "prometheus/api/v1/write" | "prometheus/api/v1/push" => {
            let version = r.query().get("get_vm_proto_version").to_owned();
            if let Some(body) = handle_vm_proto_server_handshake(&version) {
                reply(w, body);
                return true;
            }
            ingest(at, w, r, &PROM_WRITE, &PROM_WRITE_ERRORS, crate::promremotewrite::insert_handler, no_content);
        }
        "prometheus/api/v1/import" => {
            ingest(at, w, r, &VMIMPORT, &VMIMPORT_ERRORS, crate::vmimport::insert_handler, no_content);
        }
        "prometheus/api/v1/import/csv" => {
            ingest(at, w, r, &CSVIMPORT, &CSVIMPORT_ERRORS, crate::csvimport::insert_handler, no_content);
        }
        "prometheus/api/v1/import/native" => {
            // Unlike in Go, the storage nodes have the data when vmctl gets the response, so it can be flushed and queried after a migration.
            let handler = |at: At, r: &mut Request| {
                let result = crate::native::insert_handler(at, r);
                crate::netstorage::flush_to_storage_nodes();
                result
            };
            ingest(at, w, r, &NATIVE, &NATIVE_ERRORS, handler, no_content);
        }
        "influx/write" | "influx/api/v2/write" => {
            add_influx_response_headers(w);
            let handler = crate::influx::insert_handler_for_http;
            ingest(at, w, r, &INFLUX_WRITE, &INFLUX_WRITE_ERRORS, handler, no_content);
        }
        "influx/query" => {
            INFLUX_QUERY.inc();
            add_influx_response_headers(w);
            database_names(w);
        }
        "influx/health" => {
            INFLUX_HEALTH.inc();
            add_influx_response_headers(w);
            reply(w, influxutil::HEALTH_CHECK_RESPONSE);
        }
        "influx/ping" => {
            INFLUX_PING.inc();
            add_influx_response_headers(w);
            w.write_header(204);
        }
        "opentelemetry/api/v1/push" | "opentelemetry/v1/metrics" => {
            let handler = crate::opentelemetry::insert_handler;
            ingest(at, w, r, &OPENTELEMETRY, &OPENTELEMETRY_ERRORS, handler, firehose::write_success_response);
        }
        "zabbixconnector/api/v1/history" => {
            ZABBIX.inc();
            match crate::zabbixconnector::insert_handler(at, r) {
                Ok(()) => w.write_header(200),
                Err(e) => {
                    ZABBIX_ERRORS.inc();
                    json(w, 400, &format!(r#"{{"error":{}}}"#, Quoted(&format!("{e:#}"))));
                }
            }
        }
        "newrelic" => {
            NEWRELIC_CHECK.inc();
            accepted(w, r);
        }
        "newrelic/inventory/deltas" => {
            NEWRELIC_INVENTORY.inc();
            json(w, 202, r#"{"payload":{"version": 1, "state": {}, "reset": "false"}}"#);
        }
        "newrelic/infra/v2/metrics/events/bulk" => {
            ingest(at, w, r, &NEWRELIC, &NEWRELIC_ERRORS, crate::newrelic::insert_handler, accepted);
        }
        _ => return datadog_route(at, w, r, suffix),
    }
    true
}

fn datadog_route(at: At, w: &mut ResponseWriter, r: &mut Request, suffix: &str) -> bool {
    match suffix {
        "datadog/api/v1/series" => {
            ingest(at, w, r, &DATADOG_V1, &DATADOG_V1_ERRORS, crate::datadogv1::insert_handler, accepted);
        }
        "datadog/api/v2/series" => {
            // See https://docs.datadoghq.com/api/latest/metrics/#submit-metrics
            ingest(at, w, r, &DATADOG_V2, &DATADOG_V2_ERRORS, crate::datadogv2::insert_handler, accepted);
        }
        "datadog/api/beta/sketches" => {
            let handler = crate::datadogsketches::insert_handler;
            ingest(at, w, r, &DATADOG_SKETCHES, &DATADOG_SKETCHES_ERRORS, handler, |w, _| w.write_header(202));
        }
        "datadog/api/v1/validate" => {
            // See https://docs.datadoghq.com/api/latest/authentication/#validate-api-key
            DATADOG_VALIDATE.inc();
            json(w, 200, r#"{"valid":true}"#);
        }
        "datadog/api/v1/check_run" => {
            // See https://docs.datadoghq.com/api/latest/service-checks/#submit-a-service-check
            DATADOG_CHECK_RUN.inc();
            accepted(w, r);
        }
        "datadog/intake" => {
            DATADOG_INTAKE.inc();
            json(w, 200, "{}");
        }
        "datadog/api/v1/metadata" => {
            DATADOG_METADATA.inc();
            json(w, 200, "{}");
        }
        // Go has a case for `/-/reload` too, which no suffix can match, since the leading slashes are cut off.
        _ => return false,
    }
    true
}
