//! `/admin/tenants`: the list of the tenants.
use std::io::Write;

use anyhow::{Context, Result};
use esm_http::httpserver::{Request, ResponseWriter};
use esm_http::httputil;
use esm_promql::searchutil::get_deadline_for_status_request;
use esm_runtime::querytracer::Tracer;
use esm_storage::storage::time::TimeRange;

use crate::metric::summary;
use crate::netstorage::NetStorage;
use crate::prometheus::{Args, StartTime, append_json_string, append_query_trace, with_cancel};

summary!(TENANTS_DURATION, r#"vm_request_duration_seconds{path="/admin/tenants"}"#);

/// Updates the summary when dropped.
struct DurationUpdater(StartTime);

impl Drop for DurationUpdater {
    fn drop(&mut self) {
        TENANTS_DURATION.update_duration(self.0.monotonic_nanos);
    }
}

/// Handles `/admin/tenants`. The time range is the current day by default.
pub(crate) fn tenants_handler(
    ns: &NetStorage,
    qt: &Tracer,
    start: StartTime,
    w: &mut ResponseWriter,
    r: &mut Request,
) -> Result<()> {
    let _duration = DurationUpdater(start);
    let deadline = get_deadline_for_status_request(&Args::new(r), start.nanos);
    let mut min_timestamp = httputil::get_time(r, "start", 0)?;
    let mut max_timestamp = httputil::get_time(r, "end", 0)?;
    if min_timestamp == 0 && max_timestamp == 0 {
        min_timestamp = start.nanos / 1_000_000;
        max_timestamp = min_timestamp;
    }
    let tr = TimeRange { min_timestamp, max_timestamp };
    let tenants = with_cancel(r, &deadline, || ns.tenants(qt, tr, &deadline))?;

    w.set_header("Content-Type", "application/json");
    let mut body = br#"{"status":"success","data":["#.to_vec();
    for (i, tenant) in tenants.iter().enumerate() {
        if i > 0 {
            body.push(b',');
        }
        append_json_string(&mut body, tenant.as_bytes());
    }
    body.push(b']');
    qt.printf(format_args!("generate response for {} tenants", tenants.len()));
    qt.done();
    append_query_trace(&mut body, qt);
    body.push(b'}');
    w.write_all(&body).context("canot flush label values to remote client")
}
