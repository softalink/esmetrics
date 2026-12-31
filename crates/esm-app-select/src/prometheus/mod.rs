//! Port of `app/vmselect/prometheus`: the handlers of the Prometheus querying API and of the
//! export APIs.
//!
//! A handler either sends the whole response or returns an error, which the caller must send with
//! `send_prometheus_error` or `send_error`. If the client disconnects, the query stops with an
//! error for which [`is_canceled`] is true.
use esm_promql::searchutil::RequestArgs;
use esm_runtime::clock;

mod cancel;
mod errors;
mod expand_with_exprs;
mod export;
mod export_format;
mod federate;
mod gotime;
mod json;
mod metadata;
mod params;
mod query;
mod responses;
mod scalable_writer;

pub use cancel::with_cancel;
pub use errors::is_canceled;
pub use expand_with_exprs::{expand_with_exprs, prettify_query};
pub use export::{export_csv_handler, export_handler, export_native_handler};
pub use federate::federate_handler;
pub(crate) use json::{append_json_string, append_query_trace};
pub use metadata::{
    delete_handler, label_values_handler, labels_handler, metadata_handler, query_stats_handler, series_count_handler,
    series_handler, tsdb_status_handler,
};
pub(crate) use params::{Args, atoi};
pub use query::{query_handler, query_range_handler};

/// The time when the processing of a request has started.
#[derive(Clone, Copy, Debug)]
pub struct StartTime {
    /// The unix time.
    pub nanos: i64,
    /// For measuring durations.
    pub monotonic_nanos: i64,
}

impl StartTime {
    pub fn now() -> Self {
        Self { nanos: clock::now_nanos(), monotonic_nanos: clock::monotonic_nanos() }
    }

    fn millis(self) -> i64 {
        self.nanos / 1_000_000
    }
}

/// The default step used if not set.
const DEFAULT_STEP: i64 = 5 * 60 * 1000;

/// Updates the duration summary of a path when dropped.
struct DurationUpdater(&'static esm_runtime::metrics::Summary, StartTime);

impl Drop for DurationUpdater {
    fn drop(&mut self) {
        self.0.update_duration(self.1.monotonic_nanos);
    }
}

/// `storage.NewSearchQuery` takes limits as `int`. Negative ones make no sense.
fn series_limit(flag: i64) -> usize {
    usize::try_from(flag).unwrap_or(0)
}

/// The deadline of a request by its args.
type DeadlineFn = fn(&dyn RequestArgs, i64) -> esm_promql::searchutil::Deadline;
