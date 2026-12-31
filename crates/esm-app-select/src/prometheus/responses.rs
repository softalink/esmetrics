//! The response templates of the Prometheus querying API (`*_response.qtpl`).
//!
//! The functions append to a buffer, which the writers of big responses flush from time to time.
use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use esm_http::httpserver::ResponseWriter;
use esm_promql::product::PartialResponse;
use esm_promql::promql::{QueryStats, Timeseries};
use esm_promql::storage::MetricName;
use esm_protocol::prompb::MetricType;
use esm_runtime::querytracer::Tracer;
use esm_storage::storage::index_db::{TopHeapEntry, TsdbStatus};
use esm_storage::storage::metricnamestats::StatRecord;
use esm_storage::storage::metricsmetadata;

use super::json::{
    append_int, append_json_string, append_metric_name_object, append_metric_row, append_query_trace, append_uint,
    append_values_with_timestamps,
};
use super::scalable_writer::{Writer, buffered};
use crate::netstorage::unmarshal_metric_name;
use crate::product::{BROKEN_NAME_PREFIX, success_prefix};

/// Writers send the buffer when it reaches this size.
const FLUSH_SIZE: usize = 48 * 1024;

/// The generated part of a response, which is sent in chunks.
pub(super) struct Response<'a> {
    pub(super) dst: Vec<u8>,
    bw: Writer<'a>,
}

impl<'a> Response<'a> {
    /// Starts a JSON response.
    pub(super) fn json(w: &'a mut ResponseWriter) -> Self {
        w.set_header("Content-Type", "application/json");
        Self { dst: Vec::new(), bw: buffered(w) }
    }

    /// Sends the buffer if it is big. The writer keeps the error, so [`Self::finish`] returns it.
    fn flush_if_big(&mut self) {
        if self.dst.len() >= FLUSH_SIZE {
            let _ = self.bw.write_shared(&self.dst);
            self.dst.clear();
        }
    }

    /// Sends the rest of the response.
    pub(super) fn finish(self) -> io::Result<()> {
        let _ = self.bw.write_shared(&self.dst);
        self.bw.flush_shared()
    }

    fn push(&mut self, s: &str) {
        self.dst.extend_from_slice(s.as_bytes());
    }

    /// Appends the items separated with commas.
    fn list<T>(&mut self, items: &[T], mut append: impl FnMut(&mut Vec<u8>, &T)) {
        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                self.dst.push(b',');
            }
            append(&mut self.dst, item);
            self.flush_if_big();
        }
    }
}

/// `LabelsResponse` and `LabelValuesResponse`. `what` describes the values for the trace.
pub(super) fn write_strings_response(
    rw: &mut Response,
    partial: &PartialResponse,
    values: &[Vec<u8>],
    what: &str,
    qt: &Tracer,
) {
    rw.push(success_prefix(partial));
    rw.push("[");
    rw.list(values, |dst, value| append_json_string(dst, value));
    rw.push("]");
    qt.printf(format_args!("generate response for {} {what}", values.len()));
    qt.done();
    append_query_trace(&mut rw.dst, qt);
    rw.push("}");
}

/// `MetadataResponse`
pub(super) fn write_metadata_response(
    rw: &mut Response,
    partial: &PartialResponse,
    rows: &[Arc<metricsmetadata::Row>],
    qt: &Tracer,
) {
    rw.push(success_prefix(partial));
    rw.push(" {");
    rw.list(rows, |dst, row| {
        append_json_string(dst, &row.metric_family_name);
        dst.extend_from_slice(br#": [{"type":"#);
        append_json_string(dst, MetricType(row.metric_type).to_string().as_bytes());
        dst.push(b',');
        if !row.unit.is_empty() {
            dst.extend_from_slice(br#""unit":"#);
            append_json_string(dst, &row.unit);
            dst.push(b',');
        }
        dst.extend_from_slice(br#""help":"#);
        append_json_string(dst, &row.help);
        dst.extend_from_slice(b"}]");
    });
    rw.push("}");
    append_query_trace(&mut rw.dst, qt);
    rw.push("}");
}

/// `SeriesCountResponse`
pub(super) fn write_series_count_response(rw: &mut Response, partial: &PartialResponse, n: u64) {
    rw.push(success_prefix(partial));
    rw.push("[");
    append_int(&mut rw.dst, n as i64);
    rw.push("]}");
}

/// `SeriesResponse`. `metric_names` are marshaled.
pub(super) fn write_series_response(
    rw: &mut Response,
    partial: &PartialResponse,
    metric_names: &[Vec<u8>],
    qt: &Tracer,
    qt_done: impl FnOnce(),
) {
    rw.push(success_prefix(partial));
    rw.push("[");
    let mut mn = MetricName::default();
    rw.list(metric_names, |dst, name| match unmarshal_metric_name(&mut mn, name) {
        Ok(()) => append_metric_name_object(dst, &mn),
        Err(e) => append_json_string(dst, format!("{BROKEN_NAME_PREFIX}{e:#}").as_bytes()),
    });
    rw.push("]");
    qt.printf(format_args!("generate response: series={}", metric_names.len()));
    qt_done();
    append_query_trace(&mut rw.dst, qt);
    rw.push("}");
}

fn append_query_stats(rw: &mut Response, qs: &QueryStats) {
    let duration = qs.execution_duration.lock().map_or(0, |d| d.as_millis() as i64);
    // seriesFetched is a string because of historical reasons: vmalert relies on it.
    rw.push(r#"},"stats":{"seriesFetched": ""#);
    append_int(&mut rw.dst, qs.series_fetched.load(Ordering::Relaxed));
    rw.push(r#"","executionTimeMsec":"#);
    append_int(&mut rw.dst, duration);
    rw.push("}");
}

/// `QueryRangeResponse`
pub(super) fn write_query_range_response(
    rw: &mut Response,
    partial: &PartialResponse,
    series: &[Timeseries],
    qt: &Tracer,
    qt_done: impl FnOnce(),
    qs: &QueryStats,
) {
    rw.push(success_prefix(partial));
    rw.push(r#"{"resultType":"matrix","result":["#);
    rw.list(series, |dst, ts| {
        dst.extend_from_slice(br#"{"metric":"#);
        append_metric_name_object(dst, &ts.metric_name);
        dst.extend_from_slice(br#","values":"#);
        append_values_with_timestamps(dst, &ts.values, &ts.timestamps);
        dst.push(b'}');
    });
    rw.push("]");
    append_query_stats(rw, qs);
    let points: usize = series.iter().map(|ts| ts.values.len()).sum();
    qt.printf(format_args!("generate /api/v1/query_range response for series={}, points={points}", series.len()));
    qt_done();
    append_query_trace(&mut rw.dst, qt);
    rw.push("}");
}

/// `QueryResponse`. Every series has at least one point.
pub(super) fn write_query_response(
    rw: &mut Response,
    partial: &PartialResponse,
    series: &[Timeseries],
    qt: &Tracer,
    qt_done: impl FnOnce(),
    qs: &QueryStats,
) {
    rw.push(success_prefix(partial));
    rw.push(r#"{"resultType":"vector","result":["#);
    rw.list(series, |dst, ts| {
        dst.extend_from_slice(br#"{"metric":"#);
        append_metric_name_object(dst, &ts.metric_name);
        dst.extend_from_slice(br#","value":"#);
        append_metric_row(dst, ts.timestamps[0], ts.values[0]);
        dst.push(b'}');
    });
    rw.push("]");
    append_query_stats(rw, qs);
    qt.printf(format_args!("generate /api/v1/query response for series={}", series.len()));
    qt_done();
    append_query_trace(&mut rw.dst, qt);
    rw.push("}");
}

/// `TSDBStatusResponse`
pub(super) fn write_tsdb_status_response(
    rw: &mut Response,
    partial: &PartialResponse,
    status: &TsdbStatus,
    qt: &Tracer,
) {
    rw.push(success_prefix(partial));
    rw.push(r#"{"totalSeries":"#);
    append_uint(&mut rw.dst, status.total_series);
    rw.push(r#","totalLabelValuePairs":"#);
    append_uint(&mut rw.dst, status.total_label_value_pairs);
    rw.push(r#","seriesCountByMetricName":"#);
    let query_stats = &status.series_query_stats_by_metric_name;
    let query_stats = query_stats.iter().map(|r| (r.metric_name.as_slice(), r)).collect();
    append_entries(rw, &status.series_count_by_metric_name, &query_stats);
    for (name, entries) in [
        ("seriesCountByLabelName", &status.series_count_by_label_name),
        ("seriesCountByFocusLabelValue", &status.series_count_by_focus_label_value),
        ("seriesCountByLabelValuePair", &status.series_count_by_label_value_pair),
        ("labelValueCountByLabelName", &status.label_value_count_by_label_name),
    ] {
        rw.push(",\"");
        rw.push(name);
        rw.push("\":");
        append_entries(rw, entries, &HashMap::new());
    }
    rw.push("}");
    qt.done();
    append_query_trace(&mut rw.dst, qt);
    rw.push("}");
}

/// `tsdbStatusEntries` and `tsdbStatusMetricNameEntries`
fn append_entries(rw: &mut Response, entries: &[TopHeapEntry], query_stats: &HashMap<&[u8], &StatRecord>) {
    rw.push("[");
    rw.list(entries, |dst, e| {
        dst.extend_from_slice(br#"{"name":"#);
        append_json_string(dst, &e.name);
        dst.extend_from_slice(br#","value":"#);
        append_int(dst, e.count as i64);
        if let Some(stats) = query_stats.get(e.name.as_slice()) {
            dst.extend_from_slice(br#","requestsCount":"#);
            append_int(dst, stats.requests_count as i64);
            dst.extend_from_slice(br#","lastRequestTimestamp":"#);
            append_int(dst, stats.last_request_ts as i64);
        }
        dst.push(b'}');
    });
    rw.push("]");
}
