//! Port of `app/vmselect/netstorage` of the cluster version: reading series and metadata from all the storage nodes.
//!
//! [`StorageNodes`] sends the requests. [`NetStorage`] is what the handlers of an HTTP request use: it knows the tenant of the request and
//! whether partial responses are denied, and it records whether some data was missing. It has the same methods as the one of
//! `esm-app-select`, whose files are compiled here as far as they don't depend on where the data comes from.
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use esm_http::auth::Token;
use esm_promql::product::{PartialResponse, QueryTenants, Tenant as SeriesTenant};
use esm_promql::searchutil::Deadline;
use esm_promql::storage::TagFilter;
use esm_runtime::querytracer::Tracer;
use esm_storage::storage::index_db::TsdbStatus;
use esm_storage::storage::metricnamestats::StatsResult;
use esm_storage::storage::time::TimeRange;
use esm_storage::storage::{MetricRow, SearchQuery, SearchTagFilter, TenantToken, metricsmetadata};
use esm_storage::tenant::Tenant;

mod api;
mod calls;
mod collect;
mod context;
mod errors;
mod flags;
mod node;
mod nodes;
mod search;
mod shard;
mod stream;
mod tenant_cache;
mod tenant_filters;
mod threads;
mod tsdb_status;
mod unpack;
mod wire;

#[path = "../../../esm-app-select/src/netstorage/decode_timestamps.rs"]
mod decode_timestamps;
#[path = "../../../esm-app-select/src/netstorage/found_series.rs"]
mod found_series;
#[path = "../../../esm-app-select/src/netstorage/graphite.rs"]
mod graphite;
#[path = "../../../esm-app-select/src/netstorage/max_workers.rs"]
mod max_workers;
#[path = "../../../esm-app-select/src/netstorage/results.rs"]
mod results;
#[path = "../../../esm-app-select/src/netstorage/series_update.rs"]
mod series_update;
#[path = "../../../esm-app-select/src/netstorage/sort_blocks.rs"]
mod sort_blocks;
#[path = "../../../esm-app-select/src/netstorage/tmp_blocks_file.rs"]
mod tmp_blocks_file;

pub use context::RequestContext;
pub use nodes::StorageNodes;
pub use search::Results;
pub use stream::BlockFn;
pub(crate) use stream::RawBlocks;
pub use tmp_blocks_file::init_tmp_blocks_dir;
pub(crate) use unpack::unmarshal_metric_name;

fn check_deadline(deadline: &Deadline) -> Result<()> {
    RequestContext::from(deadline).check_before("starting the query processing")
}

/// Creates a query for the data of `tenants`. Zero `max_metrics` stands for the limit of the storage nodes.
fn new_search_query(
    tenants: &QueryTenants,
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
    let token = |t: &SeriesTenant| TenantToken { account_id: t.account_id, project_id: t.project_id };
    match tenants {
        // As in Go, only the token has the tenant. The ids are for received queries, and here they would show up in error texts.
        QueryTenants::Single(tenant) => SearchQuery {
            account_id: 0,
            project_id: 0,
            ..SearchQuery::new(token(tenant).into(), start, end, tag_filterss, max_metrics)
        },
        QueryTenants::Multi(tenants) => {
            SearchQuery::new_multi_tenant(tenants.iter().map(token).collect(), start, end, tag_filterss, max_metrics)
        }
    }
}

/// Access to the data of a tenant, or of all the tenants, for a single request.
///
/// Label names and values in the results are bytes, since they may be invalid UTF-8.
pub struct NetStorage {
    nodes: Arc<StorageNodes>,
    /// `None` stands for all the tenants.
    tenant: Option<TenantToken>,
    deny_partial_response: bool,
    partial: PartialResponse,
}

impl NetStorage {
    pub fn new(nodes: Arc<StorageNodes>, at: Option<Token>, deny_partial_response: bool) -> Self {
        let tenant = at.map(|at| TenantToken { account_id: at.account_id, project_id: at.project_id });
        Self { nodes, tenant, deny_partial_response, partial: PartialResponse::default() }
    }

    /// Runs `f` within a child of `qt` with the given message.
    fn traced<T>(
        qt: &Tracer,
        _: &Deadline,
        message: std::fmt::Arguments<'_>,
        f: impl FnOnce(&Tracer, ()) -> Result<T>,
    ) -> Result<T> {
        let qt = qt.new_child(message);
        let result = f(&qt, ());
        qt.done();
        result
    }

    /// Remembers whether the response is partial.
    fn record<T>(&self, (value, is_partial): (T, bool)) -> T {
        if is_partial {
            self.partial.set();
        }
        value
    }

    /// `GetTenantTokensFromFilters`: finds the tenants with data on the time range which match the filters by tenant. Returns them with
    /// the other filters.
    fn find_tenants(
        &self,
        qt: &Tracer,
        deadline: &Deadline,
        (min_timestamp, max_timestamp): (i64, i64),
        tag_filterss: &[Vec<TagFilter>],
        may_cache: bool,
    ) -> Result<(QueryTenants, Vec<Vec<TagFilter>>)> {
        let tr = TimeRange { min_timestamp, max_timestamp };
        let tenants =
            self.nodes.tenants_cached(&deadline.into(), qt, tr, may_cache).context("cannot obtain tenants")?;
        let (tenants, tag_filterss) = tenant_filters::select_tenants(tenants, tag_filterss)?;
        let to_tenant = |t: &TenantToken| SeriesTenant { account_id: t.account_id, project_id: t.project_id };
        Ok((QueryTenants::Multi(tenants.iter().map(to_tenant).collect()), tag_filterss))
    }

    /// `getSearchQuery`
    pub(crate) fn search_query(
        &self,
        qt: &Tracer,
        deadline: &Deadline,
        (start, end): (i64, i64),
        tag_filterss: &[Vec<TagFilter>],
        max_metrics: usize,
    ) -> Result<SearchQuery> {
        if self.tenant.is_some() {
            return Ok(new_search_query(&self.graphite_tenants(), start, end, tag_filterss, max_metrics));
        }
        let (tenants, tag_filterss) =
            self.find_tenants(qt, deadline, (start, end), tag_filterss, true).context("cannot obtain tenant tokens")?;
        Ok(new_search_query(&tenants, start, end, &tag_filterss, max_metrics))
    }

    /// `populateAuthTokens`: returns the tenants for a query with the given extra filters, and the rest of the filters.
    pub(crate) fn query_tenants(
        &self,
        qt: &Tracer,
        deadline: &Deadline,
        time_range: (i64, i64),
        tag_filterss: Vec<Vec<TagFilter>>,
        may_cache: bool,
    ) -> Result<(QueryTenants, Vec<Vec<TagFilter>>)> {
        if self.tenant.is_some() {
            return Ok((self.graphite_tenants(), tag_filterss));
        }
        self.find_tenants(qt, deadline, time_range, &tag_filterss, may_cache)
            .context("cannot obtain tenant tokens for the given search query")
            .context("cannot populate auth tokens")
    }

    /// Fails if the request to the API needs a single tenant, but has several ones.
    pub(crate) fn check_single_tenant(&self, path: &str) -> Result<()> {
        if self.tenant.is_none() {
            bail!("multi-tenant request to {path} is not supported");
        }
        Ok(())
    }

    /// The tenant of the APIs without multi-tenant requests. The router rejects such requests to the Graphite APIs.
    fn graphite_tenant(&self) -> Tenant {
        self.tenant.unwrap_or_default().into()
    }

    /// There are no tenants if the request is for all of them, so nothing would be found without the check of the router.
    fn graphite_tenants(&self) -> QueryTenants {
        match self.tenant {
            Some(TenantToken { account_id, project_id }) => {
                QueryTenants::Single(SeriesTenant { account_id, project_id })
            }
            None => QueryTenants::Multi(Arc::new([])),
        }
    }

    /// Whether some data was missing in the results of the methods.
    pub(crate) fn partial_response(&self) -> &PartialResponse {
        &self.partial
    }

    /// Searches for the series matching `sq`. The deadline also applies to processing the result.
    pub fn process_search_query(&self, qt: &Tracer, sq: &SearchQuery, deadline: &Deadline) -> Result<Results> {
        self.fetch(qt, sq, deadline, &self.partial, "")
    }

    /// Like [`Self::process_search_query`], but partial responses are always denied, since users usually expect that the exported data
    /// is full.
    pub(crate) fn process_export_query(&self, qt: &Tracer, sq: &SearchQuery, deadline: &Deadline) -> Result<Results> {
        Ok(self.nodes.process_search_query(qt, true, sq, deadline, "")?.0)
    }

    /// `ProcessSearchQueryWithMergeLabel` for a query with its own flag for partial results.
    fn fetch(
        &self,
        qt: &Tracer,
        sq: &SearchQuery,
        deadline: &Deadline,
        partial: &PartialResponse,
        merge_label: &str,
    ) -> Result<Results> {
        let (results, is_partial) =
            self.nodes.process_search_query(qt, self.deny_partial_response, sq, deadline, merge_label)?;
        if is_partial {
            partial.set();
        }
        Ok(results)
    }

    /// The maximum number of workers of [`Self::export_blocks`].
    pub fn max_export_workers() -> usize {
        StorageNodes::max_export_workers()
    }

    /// Calls `f` for every block of the series matching `sq` from up to [`Self::max_export_workers`] threads.
    pub fn export_blocks(&self, qt: &Tracer, sq: &SearchQuery, deadline: &Deadline, f: &BlockFn) -> Result<()> {
        self.nodes.export_blocks(&deadline.into(), qt, sq, f)
    }

    /// Registers the names of the rows, whose values are ignored.
    fn register_rows(&self, qt: &Tracer, rows: &[MetricRow], deadline: &Deadline) -> Result<()> {
        self.nodes.register_metric_names(&deadline.into(), qt, rows).context("cannot register paths")
    }

    /// Deletes the series matching `sq` and returns their number.
    pub fn delete_series(&self, qt: &Tracer, sq: &SearchQuery, deadline: &Deadline) -> Result<usize> {
        let deleted = self.nodes.delete_series(&deadline.into(), qt, sq)?;
        Ok(usize::try_from(deleted).unwrap_or(usize::MAX))
    }

    /// Returns the sorted label names of the series matching `sq`. Zero `limit` means no limit.
    pub fn label_names(
        &self,
        qt: &Tracer,
        sq: &SearchQuery,
        limit: usize,
        deadline: &Deadline,
    ) -> Result<Vec<Vec<u8>>> {
        self.nodes.label_names(&deadline.into(), qt, self.deny_partial_response, sq, limit).map(|r| self.record(r))
    }

    /// Returns the sorted values of the label among the series matching `sq`. Zero `limit` means no limit.
    pub fn label_values(
        &self,
        qt: &Tracer,
        label_name: &str,
        sq: &SearchQuery,
        limit: usize,
        deadline: &Deadline,
    ) -> Result<Vec<Vec<u8>>> {
        let deny = self.deny_partial_response;
        let result = self.nodes.label_values(&deadline.into(), qt, deny, label_name.as_bytes(), sq, limit);
        result.map(|r| self.record(r))
    }

    /// Returns the metadata sorted by the metric family name, a single row for every name. Zero `limit` means no limit.
    pub fn metrics_metadata(
        &self,
        qt: &Tracer,
        limit: usize,
        metric_name: &str,
        deadline: &Deadline,
    ) -> Result<Vec<Arc<metricsmetadata::Row>>> {
        let (deny, metric_name) = (self.deny_partial_response, metric_name.as_bytes());
        let result = self.nodes.metrics_metadata(&deadline.into(), qt, self.tenant, deny, limit, metric_name)?;
        let mut metadata = self.record(result);
        metadata.sort_by(|a, b| a.metric_family_name.cmp(&b.metric_family_name));
        metadata.dedup_by(|a, b| a.metric_family_name == b.metric_family_name);
        if limit > 0 {
            metadata.truncate(limit);
        }
        Ok(metadata)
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
        limit: usize,
        deadline: &Deadline,
    ) -> Result<Vec<Vec<u8>>> {
        let Some(tt) = self.tenant else { bail!("multi-tenant search for tag value suffixes is not supported") };
        let (key, prefix) = (tag_key.as_bytes(), tag_value_prefix.as_bytes());
        let deny = self.deny_partial_response;
        self.nodes
            .tag_value_suffixes(&deadline.into(), qt, tt, deny, tr, key, prefix, delimiter, limit)
            .map(|r| self.record(r))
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
        let deny = self.deny_partial_response;
        let result = self.nodes.tsdb_status(&deadline.into(), qt, deny, sq, focus_label.as_bytes(), top_n);
        result.map(|r| self.record(r))
    }

    /// Returns the number of unique series.
    pub fn series_count(&self, qt: &Tracer, deadline: &Deadline) -> Result<u64> {
        let Some(tt) = self.tenant else { bail!("multi-tenant search for the number of series is not supported") };
        self.nodes.series_count(&deadline.into(), qt, tt, self.deny_partial_response).map(|r| self.record(r))
    }

    /// Returns the marshaled metric names matching `sq`, without the tenant. The names in the results of multi-tenant queries have it
    /// as labels.
    pub fn search_metric_names(&self, qt: &Tracer, sq: &SearchQuery, deadline: &Deadline) -> Result<Vec<Vec<u8>>> {
        let result = self.nodes.search_metric_names(&deadline.into(), qt, self.deny_partial_response, sq)?;
        let cut_tenant = |mut name: Vec<u8>| {
            let tenant_len = name.len() - unpack::split_tenant(&name)?.1.len();
            name.drain(..tenant_len);
            Ok(name)
        };
        self.record(result).into_iter().map(cut_tenant).collect()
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
        let mut stats = self.nodes.metric_names_stats(&deadline.into(), qt, self.tenant, limit, le, match_pattern)?;
        if let Ok(le) = u64::try_from(le) {
            stats.records.retain(|r| r.requests_count <= le);
        }
        stats.sort();
        stats.records.truncate(limit);
        Ok(stats)
    }

    /// Resets the usage statistics of metric names of all the tenants.
    pub fn reset_metric_names_stats(&self, qt: &Tracer, deadline: &Deadline) -> Result<()> {
        self.nodes.reset_metric_names_stats(&deadline.into(), qt)
    }

    /// Returns the tenants with data on the time range.
    pub(crate) fn tenants(&self, qt: &Tracer, tr: TimeRange, deadline: &Deadline) -> Result<Vec<String>> {
        self.nodes.tenants(&deadline.into(), qt, tr)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_of_a_tenant_has_the_text_of_go() {
        let tenant = SeriesTenant { account_id: 12, project_id: 34 };
        let sq = new_search_query(&QueryTenants::Single(tenant), 0, 1000, &[], 10);
        assert_eq!(sq.tenant_tokens, [TenantToken { account_id: 12, project_id: 34 }]);
        let want = "accountID=0, projectID=0, filters=[], timeRange=[1970-01-01T00:00:00Z..1970-01-01T00:00:01Z]";
        assert_eq!(sq.to_string(), want);
    }
}
