//! `api.go`: what the server asks of the storage.
use std::sync::Arc;

use anyhow::Result;
use esm_runtime::querytracer::Tracer;
use esm_storage::storage::index_db::TsdbStatus;
use esm_storage::storage::metricnamestats::StatsResult;
use esm_storage::storage::metricsmetadata;
use esm_storage::storage::time::TimeRange;
use esm_storage::storage::{MetricRow, SearchQuery, TenantToken};

use super::Context;

/// The API served to `vmselect`. Names and values are bytes, which needn't be valid UTF-8.
///
/// `ctx` is canceled if the client gives up or its timeout is over.
pub trait Api: Send + Sync {
    /// Starts a search for the series matching `sq`.
    fn init_search<'a>(&'a self, ctx: &Context, qt: &Tracer, sq: &SearchQuery) -> Result<Box<dyn BlockIterator + 'a>>;

    /// Returns the metric names matching `sq`.
    fn search_metric_names(&self, ctx: &Context, qt: &Tracer, sq: &SearchQuery) -> Result<Vec<Vec<u8>>>;

    /// Returns values of the label among the series matching `sq`.
    fn label_values(
        &self,
        ctx: &Context,
        qt: &Tracer,
        sq: &SearchQuery,
        label_name: &[u8],
        max_label_values: usize,
    ) -> Result<Vec<Vec<u8>>>;

    #[expect(clippy::too_many_arguments, reason = "the same arguments as in Go")]
    fn tag_value_suffixes(
        &self,
        ctx: &Context,
        qt: &Tracer,
        account_id: u32,
        project_id: u32,
        tr: TimeRange,
        tag_key: &[u8],
        tag_value_prefix: &[u8],
        delimiter: u8,
        max_suffixes: usize,
    ) -> Result<Vec<Vec<u8>>>;

    /// Returns label names of the series matching `sq`.
    fn label_names(&self, ctx: &Context, qt: &Tracer, sq: &SearchQuery, max_label_names: usize)
    -> Result<Vec<Vec<u8>>>;

    fn series_count(&self, ctx: &Context, qt: &Tracer, account_id: u32, project_id: u32) -> Result<u64>;

    fn tsdb_status(
        &self,
        ctx: &Context,
        qt: &Tracer,
        sq: &SearchQuery,
        focus_label: &[u8],
        top_n: usize,
    ) -> Result<TsdbStatus>;

    /// Deletes the series matching `sq` and returns their number.
    fn delete_series(&self, ctx: &Context, qt: &Tracer, sq: &SearchQuery) -> Result<usize>;

    fn register_metric_names(&self, ctx: &Context, qt: &Tracer, mrs: &[MetricRow]) -> Result<()>;

    /// Returns the tenants of the storage on `tr`, as `accountID:projectID`.
    fn tenants(&self, ctx: &Context, qt: &Tracer, tr: TimeRange) -> Result<Vec<String>>;

    /// A negative `le` means no filtering.
    fn metric_names_usage_stats(
        &self,
        ctx: &Context,
        qt: &Tracer,
        tt: Option<&TenantToken>,
        limit: usize,
        le: i64,
        match_pattern: &str,
    ) -> Result<StatsResult>;

    fn reset_metric_names_usage_stats(&self, qt: &Tracer) -> Result<()>;

    fn metadata_records(
        &self,
        ctx: &Context,
        qt: &Tracer,
        tt: Option<&TenantToken>,
        limit: usize,
        metric_name: &[u8],
    ) -> Result<Vec<Arc<metricsmetadata::Row>>>;
}

/// The blocks found by [`Api::init_search`]. Dropping it frees its resources.
pub trait BlockIterator {
    /// Replaces `dst` with the next marshaled `storage.MetricBlock`. Returns false after the last one.
    fn next_block(&mut self, ctx: &Context, dst: &mut Vec<u8>) -> Result<bool>;
}
