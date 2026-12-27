//! The metrics and responses shared by the routes.
use std::io::Write;

use vm_http::httpserver::{Request, ResponseWriter, errorf};
use vm_protocol::influxutil;
use vm_runtime::clock;
use vm_util::stringsutil::json_string;

use crate::common::At;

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

pub(crate) use {requests, route_metrics};

pub(crate) fn reply(w: &mut ResponseWriter, body: &str) {
    // A failure means the client has gone.
    let _ = w.write_all(body.as_bytes());
}

pub(crate) fn json(w: &mut ResponseWriter, status: u16, body: &str) {
    w.set_header("Content-Type", "application/json");
    w.write_header(status);
    reply(w, body);
}

/// Runs an ingestion handler; on success `ok` writes the response.
pub(crate) fn ingest(
    at: At,
    w: &mut ResponseWriter,
    r: &mut Request,
    requests: &vm_runtime::metrics::Counter,
    errors: &vm_runtime::metrics::Counter,
    handler: fn(At, &mut Request) -> anyhow::Result<()>,
    ok: impl FnOnce(&mut ResponseWriter, &Request),
) {
    requests.inc();
    match handler(at, r) {
        Ok(()) => ok(w, r),
        Err(e) => {
            errors.inc();
            errorf(w, r, &e);
        }
    }
}

pub(crate) fn no_content(w: &mut ResponseWriter, _: &Request) {
    w.write_header(204);
}

pub(crate) fn accepted(w: &mut ResponseWriter, _: &Request) {
    json(w, 202, r#"{"status":"ok"}"#);
}

pub(crate) fn firehose_success(w: &mut ResponseWriter, r: &Request) {
    let request_id = r.header("X-Amz-Firehose-Request-Id");
    if request_id.is_empty() {
        // This isn't an AWS Firehose request.
        w.write_header(200);
        return;
    }
    let body = format!(r#"{{"requestId":{},"timestamp":{}}}"#, json_string(request_id), clock::now_millis());
    w.set_header("Content-Type", "application/json");
    w.set_header("Content-Length", &body.len().to_string());
    reply(w, &body);
}

pub(crate) fn database_names(w: &mut ResponseWriter) {
    let mut body = String::new();
    influxutil::write_database_names(&mut body);
    w.set_header("Content-Type", influxutil::DATABASE_NAMES_CONTENT_TYPE);
    reply(w, &body);
}

pub(crate) fn add_influx_response_headers(w: &mut ResponseWriter) {
    // Some clients expect the InfluxDB version.
    // See https://github.com/ntop/ntopng/issues/5449#issuecomment-1005347597
    w.set_header("X-Influxdb-Version", "1.8.0");
}
