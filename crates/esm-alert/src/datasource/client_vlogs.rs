//! The stats queries of VictoriaLogs.
use std::io::Read;

use anyhow::Result;
use esm_gotemplate::time::{RFC3339, Time};
use esm_http::client::Request;

use super::QueryResult;
use super::client::{Client, go_duration, step};
use super::client_prom::{parse_instant_response, parse_range_response};
use super::flags::DISABLE_PATH_APPEND;

/// There may be several stats results in a query, such as
/// `_time:5m | stats quantile(0.5, duration) p50, quantile(0.9, duration) p90`, so their names are kept in a label.
fn rename_name_label(mut result: QueryResult) -> QueryResult {
    for m in &mut result.data {
        if let Some(l) = m.labels.iter_mut().find(|l| l.name == "__name__") {
            "stats_result".clone_into(&mut l.name);
        }
    }
    result
}

pub(super) fn parse_vlogs_instant_response(body: &mut dyn Read) -> Result<QueryResult> {
    parse_instant_response(body).map(rename_name_label)
}

pub(super) fn parse_vlogs_range_response(body: &mut dyn Read) -> Result<QueryResult> {
    parse_range_response(body).map(rename_name_label)
}

impl Client {
    // VictoriaLogs has no prefix for its type, so `append_type_prefix` is ignored.

    pub(super) fn set_vlogs_instant_req_params(&self, r: &mut Request, query: &str, timestamp: Time) {
        if !DISABLE_PATH_APPEND.get() {
            r.url.path.push_str("/select/logsql/stats_query");
        }
        let mut q = r.url.query();
        // The time of the results.
        q.set("time", &timestamp.format(RFC3339));
        if self.apply_interval_as_time_filter && !self.evaluation_interval.is_zero() {
            q.set("start", &(timestamp - go_duration(self.evaluation_interval)).format(RFC3339));
            q.set("end", &timestamp.format(RFC3339));
        }
        self.set_req_params(r, q, query);
    }

    pub(super) fn set_vlogs_range_req_params(&self, r: &mut Request, query: &str, start: Time, end: Time) {
        if !DISABLE_PATH_APPEND.get() {
            r.url.path.push_str("/select/logsql/stats_query_range");
        }
        let mut q = r.url.query();
        q.add("start", &start.format(RFC3339));
        q.add("end", &end.format(RFC3339));
        if !self.evaluation_interval.is_zero() {
            q.set("step", &step(self.evaluation_interval));
        }
        self.set_req_params(r, q, query);
    }
}
