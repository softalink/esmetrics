//! Port of `app/vmselect/stats`: the usage statistics of metric names.
use std::io::Write as _;

use anyhow::{Context as _, Result};
use esm_http::httpserver::{Request, ResponseWriter};
use esm_promql::searchutil::get_deadline_for_status_request;
use esm_runtime::gofmt::Quoted;
use esm_runtime::querytracer::Tracer;
use esm_runtime::{flag, flagutil};
use esm_storage::storage::metricnamestats::StatsResult;
use esm_util::regexutil::syntax;

use crate::netstorage::NetStorage;
use crate::prometheus::{Args, StartTime, append_json_string, append_query_trace, atoi, with_cancel};

flag!(pub(crate) METRIC_NAMES_STATS_RESET_AUTH_KEY: flagutil::Password, "metricNamesStatsResetAuthKey", flagutil::Password::new("metricNamesStatsResetAuthKey"),
    "authKey for resetting metric names usage cache via /api/v1/admin/status/metric_names_stats/reset. It overrides -httpAuth.*. See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#track-ingested-metrics-usage");

/// The number of the returned records if `limit` isn't set.
const DEFAULT_LIMIT: usize = 1000;

/// Handles `/api/v1/status/metric_names_stats`.
pub fn metric_names_stats_handler(
    ns: &NetStorage,
    start: StartTime,
    qt: &Tracer,
    w: &mut ResponseWriter,
    r: &mut Request,
) -> Result<()> {
    let mut limit = DEFAULT_LIMIT;
    let s = r.form_value("limit");
    if !s.is_empty() {
        let n = atoi(s).with_context(|| format!("cannot parse `limit` arg {}", Quoted(s)))?;
        if let Ok(n @ 1..) = usize::try_from(n) {
            limit = n;
        }
    }
    // All the values are displayed by default.
    let mut le = -1;
    let s = r.form_value("le");
    if !s.is_empty() {
        le = atoi(s).with_context(|| format!("cannot parse `le` arg {}", Quoted(s)))?;
    }
    let match_pattern = r.form_value("match_pattern").to_owned();
    if !match_pattern.is_empty() {
        syntax::parse(&match_pattern, syntax::flags::PERL)
            .with_context(|| format!("match_pattern={} must be valid regex", Quoted(&match_pattern)))?;
    }
    let deadline = get_deadline_for_status_request(&Args::new(r), start.nanos);
    let stats = with_cancel(r, &deadline, || ns.metric_names_stats(qt, limit, le, &match_pattern, &deadline))?;
    let mut body = Vec::new();
    write_metric_names_stats_response(&mut body, &stats, qt);
    // As in Go, a failure to send the response isn't an error of the request.
    let _ = w.write_all(&body);
    Ok(())
}

/// Handles `/api/v1/admin/status/metric_names_stats/reset`.
pub fn reset_metric_names_stats_handler(ns: &NetStorage, start: StartTime, qt: &Tracer, r: &mut Request) -> Result<()> {
    let deadline = get_deadline_for_status_request(&Args::new(r), start.nanos);
    ns.reset_metric_names_stats(qt, &deadline)
}

/// `MetricNamesStatsResponse`
fn write_metric_names_stats_response(dst: &mut Vec<u8>, stats: &StatsResult, qt: &Tracer) {
    // Writing to a Vec cannot fail.
    let _ = write!(
        dst,
        r#"{{"status":"success","statsCollectedSince":{},"statsCollectedRecordsTotal":{},"trackerMemoryMaxSizeBytes":{},"trackerCurrentMemoryUsageBytes":{},"records":["#,
        stats.collected_since_ts, stats.total_records, stats.max_size_bytes, stats.current_size_bytes
    );
    for (i, r) in stats.records.iter().enumerate() {
        if i > 0 {
            dst.push(b',');
        }
        dst.extend_from_slice(br#"{"metricName":"#);
        append_json_string(dst, &r.metric_name);
        let _ = write!(
            dst,
            r#","queryRequestsCount":{},"lastQueryRequestTimestamp":{}}}"#,
            r.requests_count, r.last_request_ts
        );
    }
    dst.push(b']');
    qt.done();
    append_query_trace(dst, qt);
    dst.push(b'}');
}
