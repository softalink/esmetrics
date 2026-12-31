//! Port of `app/vmselect/netstorage`: reading series and metadata from the storage for queries.
//!
//! [`NetStorage`] implements the storage traits of `esm-promql` and `esm-graphite`. A search
//! collects references to the blocks of the matching series, which may spill to disk. Then
//! every worker unpacks one series at a time into its own buffers, so the memory needed for the
//! samples depends on the number of workers instead of the number of series.
use std::sync::Arc;

use anyhow::{Context, Result};
use esm_app_storage::VMStorage;
use esm_promql::product::{PartialResponse, QueryTenants};
use esm_promql::searchutil::Deadline;
use esm_promql::storage::TagFilter;
use esm_runtime::gofmt::Quoted;
use esm_runtime::querytracer::Tracer;
use esm_storage::storage::index_db::TsdbStatus;
use esm_storage::storage::metricnamestats::StatsResult;
use esm_storage::storage::metricsmetadata;
use esm_storage::storage::partition::CancelCheck;
use esm_storage::storage::time::TimeRange;
use esm_storage::storage::{MetricRow, SearchQuery, SearchTagFilter};
use esm_storage::tenant::Tenant;

mod block_decoder;
mod decode_timestamps;
mod export;
mod found_series;
mod graphite;
mod max_workers;
mod results;
mod search;
mod series_update;
mod sort_blocks;
mod tmp_blocks_file;
mod unpack;

pub use max_workers::max_workers;
pub use search::Results;
pub use tmp_blocks_file::init_tmp_blocks_dir;
pub(crate) use unpack::unmarshal_metric_name;

/// The error of a request which has to stop before it touches the storage.
fn check_deadline(deadline: &Deadline) -> Result<()> {
    match deadline.err() {
        Some(e) => Err(e.context("context error before starting the query processing")),
        None => Ok(()),
    }
}

/// `storage.NewSearchQuery`. Zero `max_metrics` means no limit.
pub fn new_search_query(
    _: &QueryTenants,
    start: i64,
    end: i64,
    tag_filterss: &[Vec<TagFilter>],
    max_metrics: usize,
) -> SearchQuery {
    let convert = |tf: &TagFilter| SearchTagFilter {
        key: tf.key.clone(),
        value: tf.value.clone(),
        is_negative: tf.is_negative,
        is_regexp: tf.is_regexp,
    };
    let tag_filterss = tag_filterss.iter().map(|tfs| tfs.iter().map(convert).collect()).collect();
    SearchQuery::new(Tenant {}, start, end, tag_filterss, max_metrics)
}

/// Read access to the storage with the limits and the query tracing of `vmselect`.
///
/// Label names and values in the results are bytes, since they may be invalid UTF-8.
pub struct NetStorage {
    vms: Arc<VMStorage>,
}

impl NetStorage {
    pub fn new(vms: Arc<VMStorage>) -> Self {
        Self { vms }
    }

    /// Runs `f` within a child of `qt` with the given message.
    fn traced<T>(
        qt: &Tracer,
        deadline: &Deadline,
        message: std::fmt::Arguments<'_>,
        f: impl FnOnce(&Tracer, CancelCheck<'_>) -> Result<T>,
    ) -> Result<T> {
        let qt = qt.new_child(message);
        let result = f(&qt, &|| deadline.err().map_or(Ok(()), Err));
        qt.done();
        result
    }

    /// Creates the query of a request. Zero `max_metrics` means no limit.
    pub(crate) fn search_query(
        &self,
        _: &Tracer,
        _: &Deadline,
        (start, end): (i64, i64),
        tag_filterss: &[Vec<TagFilter>],
        max_metrics: usize,
    ) -> Result<SearchQuery> {
        Ok(new_search_query(&QueryTenants {}, start, end, tag_filterss, max_metrics))
    }

    /// Returns the tenants for a query with the given extra filters, and the rest of the filters.
    pub(crate) fn query_tenants(
        &self,
        _: &Tracer,
        _: &Deadline,
        _: (i64, i64),
        tag_filterss: Vec<Vec<TagFilter>>,
        _may_cache: bool,
    ) -> Result<(QueryTenants, Vec<Vec<TagFilter>>)> {
        Ok((QueryTenants {}, tag_filterss))
    }

    /// Fails if the request to the API needs a single tenant, but has several ones.
    pub(crate) fn check_single_tenant(&self, _path: &str) -> Result<()> {
        Ok(())
    }

    /// The tenant of the Graphite APIs.
    fn graphite_tenant(&self) -> Tenant {
        Tenant {}
    }

    fn graphite_tenants(&self) -> QueryTenants {
        QueryTenants {}
    }

    /// Whether some data was missing in the results of the methods.
    pub(crate) fn partial_response(&self) -> &PartialResponse {
        &PartialResponse {}
    }

    /// Searches for the series matching `sq`. The deadline also applies to processing the result.
    pub fn process_search_query(&self, qt: &Tracer, sq: &SearchQuery, deadline: &Deadline) -> Result<Results> {
        search::process_search_query(&self.vms, qt, sq, deadline, "")
    }

    /// Like [`Self::process_search_query`], but the result is never incomplete.
    pub(crate) fn process_export_query(&self, qt: &Tracer, sq: &SearchQuery, deadline: &Deadline) -> Result<Results> {
        self.process_search_query(qt, sq, deadline)
    }

    /// `ProcessSearchQueryWithMergeLabel` for a query with its own flag for incomplete results.
    fn fetch(
        &self,
        qt: &Tracer,
        sq: &SearchQuery,
        deadline: &Deadline,
        _: &PartialResponse,
        merge_label: &str,
    ) -> Result<Results> {
        search::process_search_query(&self.vms, qt, sq, deadline, merge_label)
    }

    /// Registers the names of the rows, whose values are ignored.
    fn register_rows(&self, qt: &Tracer, rows: &[MetricRow], deadline: &Deadline) -> Result<()> {
        if let Some(e) = deadline.err() {
            return Err(e);
        }
        self.vms.register_metric_names(qt, rows);
        Ok(())
    }

    /// Deletes the series matching `sq` and returns their number.
    pub fn delete_series(&self, qt: &Tracer, sq: &SearchQuery, deadline: &Deadline) -> Result<usize> {
        Self::traced(qt, deadline, format_args!("delete series: {sq}"), |qt, ctx| self.vms.delete_series(ctx, qt, sq))
    }

    /// Returns the sorted label names of the series matching `sq`. Zero `max_label_names` means the default limit.
    pub fn label_names(
        &self,
        qt: &Tracer,
        sq: &SearchQuery,
        max_label_names: usize,
        deadline: &Deadline,
    ) -> Result<Vec<Vec<u8>>> {
        Self::traced(qt, deadline, format_args!("get labels: {sq}"), |qt, ctx| {
            check_deadline(deadline)?;
            let mut labels = self
                .vms
                .label_names(ctx, qt, sq, max_label_names)
                .context("error during labels search on time range")?;
            // Sort labels like Prometheus does.
            labels.sort_unstable();
            qt.printf(format_args!("sort {} labels", labels.len()));
            Ok(labels)
        })
    }

    /// Returns the sorted values of the label among the series matching `sq`. Zero
    /// `max_label_values` means the default limit.
    pub fn label_values(
        &self,
        qt: &Tracer,
        label_name: &str,
        sq: &SearchQuery,
        max_label_values: usize,
        deadline: &Deadline,
    ) -> Result<Vec<Vec<u8>>> {
        Self::traced(qt, deadline, format_args!("get values for label {label_name}: {sq}"), |qt, ctx| {
            check_deadline(deadline)?;
            let mut values =
                self.vms.label_values(ctx, qt, sq, label_name.as_bytes(), max_label_values).with_context(|| {
                    format!("error during label values search on time range for labelName={}", Quoted(label_name))
                })?;
            // Sort label values like Prometheus does.
            values.sort_unstable();
            qt.printf(format_args!("sort {} label values", values.len()));
            Ok(values)
        })
    }

    /// Returns the metadata sorted by the metric family name. Zero `limit` means no limit.
    pub fn metrics_metadata(
        &self,
        qt: &Tracer,
        limit: usize,
        metric_name: &str,
        deadline: &Deadline,
    ) -> Result<Vec<Arc<metricsmetadata::Row>>> {
        let message = format_args!("get metrics metadata: limit={limit}, metric_name={}", Quoted(metric_name));
        Self::traced(qt, deadline, message, |qt, _| {
            let mut metadata = self.vms.metadata_records(qt, None, limit, metric_name.as_bytes());
            metadata.sort_by(|a, b| a.metric_family_name.cmp(&b.metric_family_name));
            if limit > 0 {
                metadata.truncate(limit);
            }
            Ok(metadata)
        })
    }

    /// Returns the suffixes of the tag values starting with the given prefix.
    #[expect(clippy::too_many_arguments, reason = "the same arguments as in Go")]
    pub fn tag_value_suffixes(
        &self,
        qt: &Tracer,
        tr: TimeRange,
        tag_key: &str,
        tag_value_prefix: &str,
        delimiter: u8,
        max_suffixes: usize,
        deadline: &Deadline,
    ) -> Result<Vec<Vec<u8>>> {
        let message = format_args!(
            "get tag value suffixes for tagKey={tag_key}, tagValuePrefix={tag_value_prefix}, maxSuffixes={max_suffixes}, timeRange={tr}"
        );
        Self::traced(qt, deadline, message, |qt, ctx| {
            check_deadline(deadline)?;
            let (key, prefix) = (tag_key.as_bytes(), tag_value_prefix.as_bytes());
            self.vms.tag_value_suffixes(ctx, qt, Tenant {}, tr, key, prefix, delimiter, max_suffixes).with_context(|| {
                format!(
                    "error during search for suffixes for tagKey={}, tagValuePrefix={}, delimiter={} on time range {tr}",
                    Quoted(tag_key),
                    Quoted(tag_value_prefix),
                    char::from(delimiter)
                )
            })
        })
    }

    /// Returns the TSDB status for the series matching `sq`.
    pub fn tsdb_status(
        &self,
        qt: &Tracer,
        sq: &SearchQuery,
        focus_label: &str,
        top_n: usize,
        deadline: &Deadline,
    ) -> Result<TsdbStatus> {
        let message = format_args!("get tsdb stats: {sq}, focusLabel={}, topN={top_n}", Quoted(focus_label));
        Self::traced(qt, deadline, message, |qt, ctx| {
            check_deadline(deadline)?;
            self.vms.tsdb_status(ctx, qt, sq, focus_label.as_bytes(), top_n).context("error during tsdb status request")
        })
    }

    /// Returns the number of unique series.
    pub fn series_count(&self, qt: &Tracer, deadline: &Deadline) -> Result<u64> {
        Self::traced(qt, deadline, format_args!("get series count"), |_, ctx| {
            check_deadline(deadline)?;
            self.vms.series_count(ctx, Tenant {}).context("error during series count request")
        })
    }

    /// Returns the sorted marshaled metric names matching `sq`.
    pub fn search_metric_names(&self, qt: &Tracer, sq: &SearchQuery, deadline: &Deadline) -> Result<Vec<Vec<u8>>> {
        Self::traced(qt, deadline, format_args!("fetch metric names: {sq}"), |qt, ctx| {
            if let Some(e) = deadline.err() {
                return Err(e.context("context error before starting to search metric names"));
            }
            let mut names = self.vms.search_metric_names(ctx, qt, sq).context("cannot find metric names")?;
            names.sort_unstable();
            qt.printf(format_args!("sort {} metric names", names.len()));
            Ok(names)
        })
    }

    /// Returns usage statistics of metric names. A negative `le` means no filtering.
    pub fn metric_names_stats(
        &self,
        qt: &Tracer,
        limit: usize,
        le: i64,
        match_pattern: &str,
        deadline: &Deadline,
    ) -> Result<StatsResult> {
        let message = format_args!(
            "get metric names usage statistics with limit: {limit}, less or equal to: {le}, match pattern={}",
            Quoted(match_pattern)
        );
        Self::traced(qt, deadline, message, |_, _| {
            Ok(self.vms.metric_names_usage_stats(None, limit, u64::try_from(le).ok(), match_pattern))
        })
    }

    /// Resets the usage statistics of metric names.
    pub fn reset_metric_names_stats(&self, qt: &Tracer, deadline: &Deadline) -> Result<()> {
        Self::traced(qt, deadline, format_args!("reset metric names usage stats"), |_, _| {
            self.vms.reset_metric_names_usage_stats();
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests;
