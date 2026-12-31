//! The routes of the queries, which the concurrency limiter covers.
use std::sync::Arc;

use anyhow::{Result, anyhow};
use esm_graphite::graphite::{self, GraphiteStorage};
use esm_http::httpserver::{
    Request, ResponseWriter, check_auth_flag, check_csrf, enable_cors, errorf, send_error, send_prometheus_error,
    with_status_code,
};
use esm_runtime::metrics::Counter;
use esm_runtime::querytracer::Tracer;

use super::counters as c;
use super::limiter::record_request_error;
use crate::netstorage::NetStorage;
use crate::product::DELETE_AUTH_KEY;
use crate::prometheus::{self, StartTime};
use crate::stats;

/// How the error of a route is sent.
#[derive(Clone, Copy)]
pub(super) enum ErrorFormat {
    Prometheus,
    Text,
}

/// Records and sends the error of a request.
pub(super) fn finish(
    w: &mut ResponseWriter,
    r: &mut Request,
    result: Result<()>,
    errors: &Counter,
    format: ErrorFormat,
) {
    let Err(err) = result else { return };
    record_request_error(r, &err, errors);
    match format {
        ErrorFormat::Prometheus => send_prometheus_error(w, r, &err),
        ErrorFormat::Text => send_error(w, &err),
    }
}

/// Handles the APIs of the Prometheus querying and of the exports. Returns false for other paths.
pub(super) fn handle_prometheus(
    ns: &Arc<NetStorage>,
    qt: &Tracer,
    start: StartTime,
    w: &mut ResponseWriter,
    r: &mut Request,
    path: &str,
) -> bool {
    use ErrorFormat::{Prometheus, Text};
    macro_rules! route {
        ($requests:ident, $errors:ident, $format:ident, $cors:literal, $call:expr) => {{
            c::$requests.inc();
            if $cors {
                enable_cors(w, r);
            }
            let result = $call;
            finish(w, r, result, &c::$errors, $format);
        }};
    }
    if let Some(label_name) = path.strip_prefix("/api/v1/label/").and_then(|s| s.strip_suffix("/values")) {
        route!(
            LABEL_VALUES_REQUESTS,
            LABEL_VALUES_ERRORS,
            Prometheus,
            true,
            prometheus::label_values_handler(ns, qt, start, label_name, w, r)
        );
        return true;
    }
    match path {
        "/api/v1/query" => {
            route!(QUERY_REQUESTS, QUERY_ERRORS, Prometheus, true, prometheus::query_handler(ns, qt, start, w, r))
        }
        "/api/v1/query_range" => route!(
            QUERY_RANGE_REQUESTS,
            QUERY_RANGE_ERRORS,
            Prometheus,
            true,
            prometheus::query_range_handler(ns, qt, start, w, r)
        ),
        "/api/v1/series" => {
            route!(SERIES_REQUESTS, SERIES_ERRORS, Prometheus, true, prometheus::series_handler(ns, qt, start, w, r))
        }
        "/api/v1/series/count" => route!(
            SERIES_COUNT_REQUESTS,
            SERIES_COUNT_ERRORS,
            Prometheus,
            true,
            prometheus::series_count_handler(ns, start, w, r)
        ),
        "/api/v1/labels" => {
            route!(LABELS_REQUESTS, LABELS_ERRORS, Prometheus, true, prometheus::labels_handler(ns, qt, start, w, r))
        }
        "/api/v1/status/tsdb" => route!(
            STATUS_TSDB_REQUESTS,
            STATUS_TSDB_ERRORS,
            Prometheus,
            true,
            prometheus::tsdb_status_handler(ns, qt, start, w, r)
        ),
        "/api/v1/export" => {
            route!(EXPORT_REQUESTS, EXPORT_ERRORS, Text, true, prometheus::export_handler(ns, start, w, r))
        }
        "/api/v1/export/csv" => {
            route!(EXPORT_CSV_REQUESTS, EXPORT_CSV_ERRORS, Text, true, prometheus::export_csv_handler(ns, start, w, r))
        }
        "/api/v1/export/native" => route!(
            EXPORT_NATIVE_REQUESTS,
            EXPORT_NATIVE_ERRORS,
            Text,
            true,
            prometheus::export_native_handler(ns, start, w, r)
        ),
        "/federate" => {
            route!(FEDERATE_REQUESTS, FEDERATE_ERRORS, Text, false, prometheus::federate_handler(ns, start, w, r))
        }
        "/api/v1/metadata" => route!(
            METADATA_REQUESTS,
            METADATA_ERRORS,
            Prometheus,
            false,
            prometheus::metadata_handler(ns, qt, start, w, r)
        ),
        "/api/v1/status/metric_names_stats" => route!(
            METRIC_NAMES_STATS_REQUESTS,
            METRIC_NAMES_STATS_ERRORS,
            Text,
            true,
            stats::metric_names_stats_handler(ns, start, qt, w, r)
        ),
        _ => return false,
    }
    true
}

/// Handles the Graphite APIs. Returns false for other paths.
pub(super) fn handle_graphite(
    ns: &Arc<NetStorage>,
    start: StartTime,
    w: &mut ResponseWriter,
    r: &mut Request,
    path: &str,
) -> bool {
    if let Some((handler, cors, requests, errors)) = super::graphite::route(path) {
        requests.inc();
        if cors {
            enable_cors(w, r);
        }
        super::graphite::serve(ns, start, w, r, handler, errors);
        return true;
    }
    let storage = || -> Arc<dyn GraphiteStorage> { ns.clone() };
    match path {
        "/tags/tagSeries" | "/tags/tagMultiSeries" => {
            let (requests, errors) = match path {
                "/tags/tagSeries" => (&c::GRAPHITE_TAGS_TAG_SERIES_REQUESTS, &c::GRAPHITE_TAGS_TAG_SERIES_ERRORS),
                _ => (&c::GRAPHITE_TAGS_TAG_MULTI_SERIES_REQUESTS, &c::GRAPHITE_TAGS_TAG_MULTI_SERIES_ERRORS),
            };
            requests.inc();
            errors.inc();
            let err = anyhow!(
                "graphite tag registration has been disabled and is planned to be removed in future. \
                 See: https://github.com/VictoriaMetrics/VictoriaMetrics/issues/10544"
            );
            errorf(w, r, &with_status_code(err, 501));
        }
        "/tags/delSeries" => {
            if check_auth_flag(w, r, DELETE_AUTH_KEY.get()) && check_csrf(w, r) {
                c::GRAPHITE_TAGS_DEL_SERIES_REQUESTS.inc();
                let handler = graphite::tags_del_series_handler;
                super::graphite::serve(ns, start, w, r, handler, &c::GRAPHITE_TAGS_DEL_SERIES_ERRORS);
            }
        }
        "/render" => {
            c::GRAPHITE_RENDER_REQUESTS.inc();
            let storage = storage();
            let result = super::graphite::run(r, start, |deadline, r| {
                graphite::render_handler(&storage, deadline, start.nanos, w, r)
            });
            if let Err(err) = result {
                record_request_error(r, &err, &c::GRAPHITE_RENDER_ERRORS);
                let err = err.context(format!("error in {}", esm_runtime::gofmt::Quoted(r.path())));
                send_error(w, &err);
            }
        }
        _ => {
            // `/tags/<tag_name>`; the other paths under `/tags/` are handled above.
            let Some(tag_name) = path.strip_prefix("/tags/") else { return false };
            c::GRAPHITE_TAG_VALUES_REQUESTS.inc();
            let storage = storage();
            let result = super::graphite::run(r, start, |deadline, r| {
                graphite::tag_values_handler(&storage, deadline, start.nanos, tag_name, w, r)
            });
            finish(w, r, result, &c::GRAPHITE_TAG_VALUES_ERRORS, ErrorFormat::Text);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use esm_promql::promql::CanceledError;

    use super::*;

    /// Go sends the error of a canceled request, although it neither counts nor logs it.
    #[test]
    fn sends_the_errors_of_canceled_requests() {
        let errors = Counter::default();
        let send = |w: &mut ResponseWriter, format| {
            let result = Err(anyhow::Error::new(CanceledError).context("foo"));
            finish(w, &mut Request::new("GET", "/").unwrap(), result, &errors, format);
            (w.status(), String::from_utf8(w.body().to_vec()).unwrap())
        };
        let json = r#"{"status":"error","errorType":"422","error":"foo: context canceled"}"#;
        assert_eq!(send(&mut ResponseWriter::recorder(), ErrorFormat::Prometheus), (422, json.to_owned()));
        let text = "foo: context canceled\n".to_owned();
        assert_eq!(send(&mut ResponseWriter::recorder(), ErrorFormat::Text), (400, text));

        // The connection is broken if a part of the response has been sent.
        let mut w = ResponseWriter::recorder();
        w.write_all(b"partial").unwrap();
        let (status, body) = send(&mut w, ErrorFormat::Text);
        assert!(status == 200 && body.starts_with("partial\nfoo: context canceled\n"), "{status} {body}");
        assert!(w.is_aborted());
        assert_eq!(errors.get(), 0);
    }
}
