//! What the Graphite APIs need from `app/vmselect/netstorage` on top of [`QueryStorage`].

use anyhow::Result;
use esm_promql::product::{PartialResponse, QueryTenants};
use esm_promql::promql::{QueryStorage, SearchQuery};
use esm_promql::searchutil::Deadline;
use esm_promql::storage::MetricName;
use esm_runtime::querytracer::Tracer;

/// A series to register with a sample timestamp (`storage.MetricRow`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MetricNameRow {
    /// `(name, value)` pairs; the metric name has the name `__name__`.
    pub labels: Vec<(String, String)>,
    pub timestamp: i64,
}

/// Every method is the netstorage function of the same name, with its sorting, filtering,
/// error texts and query tracing. The `deadline` stands in for Go's request context.
///
/// Render queries pass the graphite path as a filter with the key `__graphite__`, which the
/// storage resolves.
pub trait GraphiteStorage: QueryStorage {
    /// The tenants whose data the storage returns. Queries must be made with them.
    fn tenants(&self) -> QueryTenants;

    /// Set if some data was missing in the results of the methods.
    fn partial(&self) -> &PartialResponse;

    /// `netstorage.LabelValues`: sorted. Zero `max_label_values` means no limit.
    fn label_values(
        &self,
        qt: &Tracer,
        label_name: &str,
        sq: &SearchQuery,
        max_label_values: usize,
        deadline: &Deadline,
    ) -> Result<Vec<String>>;

    /// `netstorage.GraphiteTags`: the sorted label names with `__name__` replaced by `name`,
    /// filtered by the regexp `filter` anchored at the start, if it isn't empty.
    fn graphite_tags(&self, qt: &Tracer, filter: &str, limit: usize, deadline: &Deadline) -> Result<Vec<String>>;

    /// `netstorage.GraphiteTagValues`: the values of the tag (`name` is the metric name),
    /// filtered like [`graphite_tags`](Self::graphite_tags).
    fn graphite_tag_values(
        &self,
        qt: &Tracer,
        tag_name: &str,
        filter: &str,
        limit: usize,
        deadline: &Deadline,
    ) -> Result<Vec<String>>;

    /// `netstorage.TagValueSuffixes` over `[min_timestamp, max_timestamp]`. Zero
    /// `max_suffixes` means the storage limit.
    #[allow(clippy::too_many_arguments)]
    fn tag_value_suffixes(
        &self,
        qt: &Tracer,
        min_timestamp: i64,
        max_timestamp: i64,
        tag_key: &str,
        tag_value_prefix: &str,
        delimiter: u8,
        max_suffixes: usize,
        deadline: &Deadline,
    ) -> Result<Vec<String>>;

    /// `netstorage.SearchMetricNames`
    fn search_metric_names(&self, qt: &Tracer, sq: &SearchQuery, deadline: &Deadline) -> Result<Vec<MetricName>>;

    /// `netstorage.DeleteSeries`: returns the number of deleted series.
    fn delete_series(&self, qt: &Tracer, sq: &SearchQuery, deadline: &Deadline) -> Result<usize>;

    /// `vmstorage.VMSelectAPI.RegisterMetricNames`
    fn register_metric_names(&self, qt: &Tracer, rows: &[MetricNameRow], deadline: &Deadline) -> Result<()>;
}
