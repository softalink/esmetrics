//! `federate.qtpl` with the handler of `/federate`.
use anyhow::{Context, Result};
use esm_http::httpserver::{Request, ResponseWriter};
use esm_promql::promql::{Series, SeriesSet};
use esm_promql::searchutil::get_deadline_for_query;
use esm_protocol::promrelabel::{sanitize_label_name, sanitize_metric_name};
use esm_runtime::flag;
use esm_runtime::gofmt::Quoted;
use esm_runtime::querytracer::Tracer;

use super::export::ignore_trivial_network_error;
use super::export_format::{append_escaped_label, append_prometheus_metric_name, append_prometheus_tags};
use super::json::{append_float, append_int};
use super::params::{get_common_params, get_deadline, get_max_lookback};
use super::scalable_writer::ScalableWriter;
use super::{DEFAULT_STEP, DurationUpdater, StartTime, series_limit, with_cancel};
use crate::metric::summary;
use crate::netstorage::NetStorage;
use crate::product::check_federated;

flag!(MAX_FEDERATE_SERIES: i64, "search.maxFederateSeries", 1_000_000,
    "The maximum number of unique time series the storage can return for a request to the /federate API. In cluster version the limit applies to each esstorage node separately. The effective limitation will be capped by the explicitly set corresponding value -search.maxUniqueTimeseries on esstorage or esmetrics side. This option allows limiting memory usage");

summary!(FEDERATE_DURATION, r#"vm_request_duration_seconds{path="/federate"}"#);

/// How metric and label names are written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EscapeScheme {
    None,
    Underscore,
    Utf8,
}

/// Best-effort format negotiation.
fn get_escape_scheme(r: &Request) -> EscapeScheme {
    // Modern Prometheus always sets allow-utf-8 for parsing UTF-8 names and labels.
    if r.header("Accept").contains("allow-utf-8") {
        return EscapeScheme::Utf8;
    }
    // Prometheus below v3 uses underscore escaping by default.
    if r.header("User-Agent").starts_with("Prometheus") { EscapeScheme::Underscore } else { EscapeScheme::None }
}

/// Handles `/federate`. See <https://prometheus.io/docs/prometheus/latest/federation/>
pub fn federate_handler(ns: &NetStorage, start: StartTime, w: &mut ResponseWriter, r: &mut Request) -> Result<()> {
    let _duration = DurationUpdater(&FEDERATE_DURATION, start);
    let mut cp = get_common_params(r, start, true)?;
    let deadline = get_deadline(r, start, get_deadline_for_query);
    let mut lookback_delta = get_max_lookback(r)?;
    if lookback_delta <= 0 {
        lookback_delta = DEFAULT_STEP;
    }
    if cp.is_default_time_range() {
        cp.start = cp.end - lookback_delta;
    }
    let max_series = series_limit(*MAX_FEDERATE_SERIES.get());
    let escape_scheme = get_escape_scheme(r);
    let qt = Tracer::default();
    with_cancel(r, &deadline, || {
        let sq = ns
            .search_query(&qt, &deadline, (cp.start, cp.end), &cp.filterss, max_series)
            .context("cannot obtain search query")?;
        let rss = ns
            .process_search_query(&qt, &sq, &deadline)
            .with_context(|| format!("cannot fetch data for {}", Quoted(&sq.to_string())))?;
        check_federated(ns.partial_response())?;
        w.set_header("Content-Type", "text/plain; charset=utf-8");
        let sw = ScalableWriter::new(w);
        let write = |rs: &mut Series, worker_id: usize| {
            Ok(sw.write(worker_id, |dst| append_federate_line(dst, rs, escape_scheme))?)
        };
        let result = Box::new(rss).run_parallel(&qt, &write).and_then(|()| Ok(sw.flush()?));
        ignore_trivial_network_error(result).context("error during sending data to remote client")
    })
}

/// `Federate`: the last sample of the series.
fn append_federate_line(dst: &mut Vec<u8>, rs: &Series, escape_scheme: EscapeScheme) {
    let (Some(&timestamp), Some(&value)) = (rs.timestamps.last(), rs.values.last()) else { return };
    if value.is_nan() {
        // This is most likely a staleness marker. Return nothing after it.
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/3185
        return;
    }
    let mn = &rs.metric_name;
    match escape_scheme {
        EscapeScheme::None => append_prometheus_metric_name(dst, mn),
        EscapeScheme::Underscore => {
            dst.extend_from_slice(sanitize_metric_name(&String::from_utf8_lossy(&mn.metric_group)).as_bytes());
            if !mn.tags.is_empty() {
                dst.push(b'{');
                append_prometheus_tags(dst, mn, |dst, name| {
                    dst.extend_from_slice(sanitize_label_name(&String::from_utf8_lossy(name)).as_bytes());
                });
                dst.push(b'}');
            }
        }
        EscapeScheme::Utf8 => {
            dst.push(b'{');
            append_escaped_label(dst, &mn.metric_group);
            if !mn.tags.is_empty() {
                dst.push(b',');
                append_prometheus_tags(dst, mn, append_escaped_label);
            }
            dst.push(b'}');
        }
    }
    dst.push(b' ');
    append_float(dst, value);
    dst.push(b' ');
    append_int(dst, timestamp);
    dst.push(b'\n');
}

#[cfg(test)]
#[path = "federate_tests.rs"]
mod tests;
