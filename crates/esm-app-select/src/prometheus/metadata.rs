//! The handlers of the APIs for labels, series and statuses.
use std::io::Write;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use esm_http::httpserver::{Request, ResponseWriter, invalid_param_error};
use esm_http::httputil;
use esm_promql::product::Tenant;
use esm_promql::querystats;
use esm_promql::searchutil::{get_deadline_for_delete, get_deadline_for_labels_api, get_deadline_for_status_request};
use esm_runtime::gofmt::Quoted;
use esm_runtime::querytracer::Tracer;
use esm_runtime::{flag, infof};
use esm_util::fasttime;

use super::gotime::parse_date;
use super::params::{get_common_params, get_common_params_for_labels_api, get_deadline, get_limit, get_top_n};
use super::responses::{
    Response, write_metadata_response, write_series_count_response, write_series_response, write_strings_response,
    write_tsdb_status_response,
};
use super::{DurationUpdater, StartTime, series_limit, with_cancel};
use crate::metric::summary;
use crate::netstorage::NetStorage;
use crate::product::reset_caches_after_delete;

flag!(MAX_TSDB_STATUS_SERIES: i64, "search.maxTSDBStatusSeries", 10_000_000,
    "The maximum number of unique time series the storage can process when applying filters to a request to the /api/v1/status/tsdb API. In cluster version the limit applies to each esstorage node separately. This option allows limiting memory usage");
flag!(MAX_SERIES_LIMIT: i64, "search.maxSeries", 30_000,
    "The maximum number of unique time series the storage can return for a request to the /api/v1/series API. In cluster version the limit applies to each esstorage node separately. This option allows limiting memory usage");
flag!(MAX_DELETE_SERIES: i64, "search.maxDeleteSeries", 1_000_000,
    "The maximum number of unique time series the storage can delete for a request to the /api/v1/admin/tsdb/delete_series API. In cluster version the limit applies to each esstorage node separately. This option allows limiting memory usage");
flag!(MAX_TSDB_STATUS_TOP_N_SERIES: i64, "search.maxTSDBStatusTopNSeries", 1000,
    "The maximum value of 'topN' argument that can be passed to /api/v1/status/tsdb API. This option allows limiting memory usage. See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#tsdb-stats");
flag!(MAX_LABELS_API_SERIES: i64, "search.maxLabelsAPISeries", 1_000_000,
    "The maximum number of unique time series the storage can scan when a request to the /api/v1/labels or /api/v1/label/<labelName>/values API requires a series lookup. In cluster version the limit applies to each esstorage node separately. This option allows limiting memory usage and CPU usage. See also -search.maxLabelsAPIDuration, -search.maxTagKeys, -search.maxTagValues and -search.ignoreExtraFiltersAtLabelsAPI");

summary!(DELETE_DURATION, r#"vm_request_duration_seconds{path="/api/v1/admin/tsdb/delete_series"}"#);
summary!(LABEL_VALUES_DURATION, r#"vm_request_duration_seconds{path="/api/v1/label/{}/values"}"#);
summary!(TSDB_STATUS_DURATION, r#"vm_request_duration_seconds{path="/api/v1/status/tsdb"}"#);
summary!(LABELS_DURATION, r#"vm_request_duration_seconds{path="/api/v1/labels"}"#);
summary!(SERIES_COUNT_DURATION, r#"vm_request_duration_seconds{path="/api/v1/series/count"}"#);
summary!(SERIES_DURATION, r#"vm_request_duration_seconds{path="/api/v1/series"}"#);

/// Handles `/api/v1/admin/tsdb/delete_series`. The caller must check the authorization.
///
/// See <https://prometheus.io/docs/prometheus/latest/querying/api/#delete-series>
pub fn delete_handler(ns: &NetStorage, start: StartTime, r: &mut Request) -> Result<()> {
    let _duration = DurationUpdater(&DELETE_DURATION, start);
    let cp = get_common_params(r, start, true)?;
    let deadline = get_deadline(r, start, get_deadline_for_delete);
    if !cp.is_default_time_range() {
        bail!(
            "delete API does not support specific time ranges using start and end args, the series can only be deleted completely"
        );
    }
    let qt = Tracer::default();
    let limit = series_limit(*MAX_DELETE_SERIES.get());
    let (sq, deleted_count) = with_cancel(r, &deadline, || {
        let sq = ns.search_query(&qt, &deadline, (cp.start, cp.end), &cp.filterss, limit)?;
        let deleted_count = ns.delete_series(&qt, &sq, &deadline).context("cannot delete time series")?;
        anyhow::Ok((sq, deleted_count))
    })?;
    if deleted_count > 0 {
        reset_caches_after_delete();
    }
    let filters: Vec<String> = sq.filters_strings().iter().map(|s| Quoted(s).to_string()).collect();
    infof!(
        "/api/v1/admin/tsdb/delete_series has been called for [{}]. Deleted {} series.",
        filters.join(" "),
        deleted_count
    );
    Ok(())
}

/// Handles `/api/v1/label/<label_name>/values`.
///
/// See <https://prometheus.io/docs/prometheus/latest/querying/api/#querying-label-values>
pub fn label_values_handler(
    ns: &NetStorage,
    qt: &Tracer,
    start: StartTime,
    label_name: &str,
    w: &mut ResponseWriter,
    r: &mut Request,
) -> Result<()> {
    let _duration = DurationUpdater(&LABEL_VALUES_DURATION, start);
    let cp = get_common_params_for_labels_api(r, start, false).map_err(invalid_param_error)?;
    let deadline = get_deadline(r, start, get_deadline_for_labels_api);
    let limit = get_limit(r)?;
    let max_series = series_limit(*MAX_LABELS_API_SERIES.get());
    // The label name may be encoded according to
    // https://github.com/prometheus/proposals/blob/main/proposals/0028-utf8.md
    let unescaped = unescape_prometheus_label_name(label_name);
    let label_name = unescaped.as_deref().unwrap_or(label_name);
    let values = with_cancel(r, &deadline, || {
        let sq = ns.search_query(qt, &deadline, (cp.start, cp.end), &cp.filterss, max_series)?;
        ns.label_values(qt, label_name, &sq, limit, &deadline)
            .with_context(|| format!("cannot obtain values for label {}", Quoted(label_name)))
    })?;
    let mut rw = Response::json(w);
    write_strings_response(&mut rw, ns.partial_response(), &values, "label values", qt);
    rw.finish().context("cannot flush label values to remote client")
}

/// Handles `/api/v1/labels`.
///
/// See <https://prometheus.io/docs/prometheus/latest/querying/api/#getting-label-names>
pub fn labels_handler(
    ns: &NetStorage,
    qt: &Tracer,
    start: StartTime,
    w: &mut ResponseWriter,
    r: &mut Request,
) -> Result<()> {
    let _duration = DurationUpdater(&LABELS_DURATION, start);
    let cp = get_common_params_for_labels_api(r, start, false).map_err(invalid_param_error)?;
    let deadline = get_deadline(r, start, get_deadline_for_labels_api);
    let limit = get_limit(r)?;
    let max_series = series_limit(*MAX_LABELS_API_SERIES.get());
    let labels = with_cancel(r, &deadline, || {
        let sq = ns.search_query(qt, &deadline, (cp.start, cp.end), &cp.filterss, max_series)?;
        ns.label_names(qt, &sq, limit, &deadline).context("cannot obtain labels")
    })?;
    let mut rw = Response::json(w);
    write_strings_response(&mut rw, ns.partial_response(), &labels, "labels", qt);
    rw.finish().context("cannot send labels response to remote client")
}

/// Handles `/api/v1/series`.
///
/// See <https://prometheus.io/docs/prometheus/latest/querying/api/#finding-series-by-label-matchers>
pub fn series_handler(
    ns: &NetStorage,
    qt: &Tracer,
    start: StartTime,
    w: &mut ResponseWriter,
    r: &mut Request,
) -> Result<()> {
    let _duration = DurationUpdater(&SERIES_DURATION, start);
    // The default start isn't the minimum time as in Prometheus, since this leads to scanning all the data.
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/91
    let cp = get_common_params_for_labels_api(r, start, true).map_err(invalid_param_error)?;
    let deadline = get_deadline(r, start, get_deadline_for_labels_api);
    let limit = get_limit(r)?;
    let max_series = series_limit(*MAX_SERIES_LIMIT.get());
    let mut names = with_cancel(r, &deadline, || {
        let sq = ns.search_query(qt, &deadline, (cp.start, cp.end), &cp.filterss, max_series)?;
        ns.search_metric_names(qt, &sq, &deadline)
            .with_context(|| format!("cannot fetch time series for {}", Quoted(&sq.to_string())))
    })?;
    if limit > 0 {
        names.truncate(limit);
    }
    let mut rw = Response::json(w);
    let qt_done = || qt.donef(format_args!("start={}, end={}", cp.start, cp.end));
    write_series_response(&mut rw, ns.partial_response(), &names, qt, qt_done);
    Ok(rw.finish()?)
}

/// Handles `/api/v1/series/count`.
pub fn series_count_handler(ns: &NetStorage, start: StartTime, w: &mut ResponseWriter, r: &mut Request) -> Result<()> {
    let _duration = DurationUpdater(&SERIES_COUNT_DURATION, start);
    ns.check_single_tenant("/api/v1/series/count")?;
    let deadline = get_deadline(r, start, get_deadline_for_status_request);
    let n = with_cancel(r, &deadline, || ns.series_count(&Tracer::default(), &deadline))
        .context("cannot obtain series count")?;
    let mut rw = Response::json(w);
    write_series_count_response(&mut rw, ns.partial_response(), n);
    rw.finish().context("cannot send series count response to remote client")
}

/// Handles `/api/v1/metadata`.
///
/// See <https://prometheus.io/docs/prometheus/latest/querying/api/#querying-metric-metadata>
pub fn metadata_handler(
    ns: &NetStorage,
    qt: &Tracer,
    start: StartTime,
    w: &mut ResponseWriter,
    r: &mut Request,
) -> Result<()> {
    let deadline = get_deadline(r, start, get_deadline_for_labels_api);
    let limit = get_limit(r)?;
    let metric_name = r.form_value("metric");
    let metadata = ns.metrics_metadata(qt, limit, metric_name, &deadline).context("cannot get metadata")?;
    qt.done();
    let mut rw = Response::json(w);
    write_metadata_response(&mut rw, ns.partial_response(), &metadata, qt);
    rw.finish().context("cannot send metadata response to remote client")
}

/// Returns the day of the `date` arg.
fn get_date(r: &mut Request) -> Result<u64> {
    match r.form_value("date") {
        "" => Ok(fasttime::unix_date()),
        "0" => Ok(0),
        s => {
            let date = parse_date(s).with_context(|| format!("cannot parse `date` arg {}", Quoted(s)));
            // Data older than 1970 cannot be stored.
            Ok(date.map_err(invalid_param_error)?.max(0) as u64)
        }
    }
}

/// Handles `/api/v1/status/tsdb`. It accepts `match[]` filters in order to narrow down the search.
///
/// See <https://prometheus.io/docs/prometheus/latest/querying/api/#tsdb-stats>
pub fn tsdb_status_handler(
    ns: &NetStorage,
    qt: &Tracer,
    start: StartTime,
    w: &mut ResponseWriter,
    r: &mut Request,
) -> Result<()> {
    const MSECS_PER_DAY: i64 = 24 * 3600 * 1000;
    let _duration = DurationUpdater(&TSDB_STATUS_DURATION, start);
    let cp = get_common_params(r, start, false).map_err(invalid_param_error)?;
    let deadline = get_deadline(r, start, get_deadline_for_status_request);
    let date = get_date(r)? as i64;
    let focus_label = r.form_value("focusLabel").to_owned();
    let top_n = get_top_n(r)?.map_or(10, |n| n.max(1).min(*MAX_TSDB_STATUS_TOP_N_SERIES.get()));
    let (from, to) = (date * MSECS_PER_DAY, (date + 1) * MSECS_PER_DAY - 1);
    let max_series = series_limit(*MAX_TSDB_STATUS_SERIES.get());
    let status = with_cancel(r, &deadline, || {
        let sq = ns.search_query(qt, &deadline, (from, to), &cp.filterss, max_series)?;
        ns.tsdb_status(qt, &sq, &focus_label, series_limit(top_n), &deadline).context("cannot obtain tsdb stats")
    })?;
    let mut rw = Response::json(w);
    write_tsdb_status_response(&mut rw, ns.partial_response(), &status, qt);
    rw.finish().context("cannot send tsdb status response to remote client")
}

/// Handles `/api/v1/status/top_queries` for the queries of the tenant, or for all of them.
pub fn query_stats_handler(w: &mut ResponseWriter, r: &mut Request, tenant: Option<Tenant>) -> Result<()> {
    let top_n = get_top_n(r)?.unwrap_or(20);
    let max_lifetime = httputil::get_duration(r, "maxLifetime", 10 * 60 * 1000)
        .context("cannot parse `maxLifetime` arg")
        .map_err(invalid_param_error)?;
    w.set_header("Content-Type", "application/json");
    let mut body = String::new();
    let max_lifetime = Duration::from_millis(max_lifetime.unsigned_abs());
    querystats::write_json_query_stats(&mut body, series_limit(top_n), max_lifetime, tenant);
    w.write_all(body.as_bytes()).context("cannot send query stats response to client")
}

/// Decodes the name of a label starting with `U__`. Returns `None` for other and invalid names.
///
/// Adapted from <https://github.com/prometheus/common/blob/adea6285c1c7447fcb7bfdeb6abfc6eff893e0a7/model/metric.go#L483>
fn unescape_prometheus_label_name(name: &str) -> Option<String> {
    /// The maximum number of hex digits of a unicode char.
    const MAX_HEX_DIGITS: usize = 6;
    let mut rest = name.strip_prefix("U__")?;
    let mut unescaped = String::with_capacity(rest.len());
    while let Some((literal, tail)) = rest.split_once('_') {
        unescaped.push_str(literal);
        let (code, tail) = tail.split_once('_')?;
        rest = tail;
        if code.is_empty() {
            // A double underscore is a single underscore.
            unescaped.push('_');
            continue;
        }
        if code.len() > MAX_HEX_DIGITS || !code.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        unescaped.push(char::from_u32(u32::from_str_radix(code, 16).ok()?)?);
    }
    unescaped.push_str(rest);
    Some(unescaped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unescapes_label_names() {
        let f = |name: &str, expected: Option<&str>| {
            assert_eq!(unescape_prometheus_label_name(name).as_deref(), expected, "{name}");
        };
        f("foo", None);
        f("U__", Some(""));
        f("U__foo", Some("foo"));
        f("U__foo_2e_bar", Some("foo.bar"));
        f("U__foo__bar", Some("foo_bar"));
        f("U___1F600_x", Some("\u{1f600}x"));
        // Invalid names are used as is.
        f("U__foo_", None);
        f("U__foo_2e", None);
        f("U__foo_2x_", None);
        f("U__foo_D800_", None);
        f("U__foo_0000001_", None);
    }

    #[test]
    fn parses_date_arg() {
        let f = |url: &str| get_date(&mut Request::new("GET", url).unwrap());
        assert_eq!(f("/?date=0").unwrap(), 0);
        assert_eq!(f("/?date=2024-01-01").unwrap(), 19_723);
        assert_eq!(f("/").unwrap(), fasttime::unix_date());
        let err = format!("{:#}", f("/?date=x").unwrap_err());
        assert_eq!(err, r#"cannot parse `date` arg "x": parsing time "x" as "2006-01-02": cannot parse "x" as "2006""#);
    }
}
