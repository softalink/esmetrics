//! The requests to all the storage nodes, apart from the search for samples.
//!
//! A function which may return a partial response tells about it in its second result, unless `deny_partial_response` is set.
use std::sync::Arc;

use anyhow::{Context, Result};
use esm_runtime::counter;
use esm_runtime::gofmt::Quoted;
use esm_runtime::querytracer::Tracer;
use esm_storage::storage::index_db::TsdbStatus;
use esm_storage::storage::index_key::marshal_tag_value;
use esm_storage::storage::metricnamestats::StatsResult;
use esm_storage::storage::time::TimeRange;
use esm_storage::storage::{MetricRow, SearchQuery, TenantToken, metricsmetadata};
use xxhash_rust::xxh64::xxh64;

use super::context::RequestContext;
use super::node::StorageNode;
use super::nodes::StorageNodes;
use super::tenant_filters::{ACCOUNT_ID_LABEL, PROJECT_ID_LABEL, is_tenancy_label, resolve_tenants};
use super::tsdb_status::merge_tsdb_statuses;

counter!(PARTIAL_LABEL_NAMES, r#"vm_partial_results_total{action="labelNames", name="vmselect"}"#);
counter!(PARTIAL_LABEL_VALUES, r#"vm_partial_results_total{action="labelValues", name="vmselect"}"#);
counter!(PARTIAL_TAG_VALUE_SUFFIXES, r#"vm_partial_results_total{action="tagValueSuffixes", name="vmselect"}"#);
counter!(PARTIAL_TSDB_STATUS, r#"vm_partial_results_total{action="tsdbStatus", name="vmselect"}"#);
counter!(PARTIAL_SERIES_COUNT, r#"vm_partial_results_total{action="seriesCount", name="vmselect"}"#);
counter!(PARTIAL_SEARCH_METRIC_NAMES, r#"vm_partial_results_total{action="searchMetricNames", name="vmselect"}"#);
counter!(PARTIAL_METADATA, r#"vm_partial_results_total{action="metadata", name="vmselect"}"#);

const BEFORE_QUERY: &str = "starting the query processing";

/// Names or values, which may be invalid UTF-8.
type Strings = Vec<Vec<u8>>;

/// Runs `f` within a child of `qt`.
fn traced<T>(qt: &Tracer, message: std::fmt::Arguments<'_>, f: impl FnOnce(&Tracer) -> Result<T>) -> Result<T> {
    let qt = qt.new_child(message);
    let result = f(&qt);
    qt.done();
    result
}

/// `execSearchQuery`: calls `f` with the marshaled query for every tenant.
fn for_each_tenant<T>(
    qt: &Tracer,
    sq: &SearchQuery,
    f: impl Fn(&Tracer, &[u8], &TenantToken) -> Result<T>,
) -> Result<Vec<T>> {
    let run = |tt: &TenantToken| {
        let mut data = Vec::new();
        tt.marshal(&mut data);
        sq.marshal_without_tenant(&mut data);
        if !sq.is_multi_tenant {
            return f(qt, &data, tt);
        }
        traced(qt, format_args!("query for tenant: {tt}"), |qt| f(qt, &data, tt))
    };
    sq.tenant_tokens.iter().map(run).collect()
}

/// Sorts the strings like Prometheus does, and leaves up to `limit` of them. Zero means no limit.
fn sort_and_limit(qt: &Tracer, mut strings: Strings, limit: usize, what: &str) -> Strings {
    qt.printf(format_args!("get {} non-duplicated {what}", strings.len()));
    strings.sort_unstable();
    strings.dedup();
    qt.printf(format_args!("get {} unique {what} after de-duplication", strings.len()));
    if limit > 0 {
        strings.truncate(limit);
    }
    qt.printf(format_args!("sort {} {what}", strings.len()));
    strings
}

/// The marshaled labels with the tenant, which are appended to metric names in the results of multi-tenant queries.
pub(super) fn marshal_tenant_labels(dst: &mut Vec<u8>, tt: &TenantToken) {
    for (name, id) in [(ACCOUNT_ID_LABEL, tt.account_id), (PROJECT_ID_LABEL, tt.project_id)] {
        for s in [name.as_bytes(), id.to_string().as_bytes()] {
            marshal_tag_value(dst, s);
        }
    }
}

impl StorageNodes {
    /// Registers the series, whose values are ignored.
    pub fn register_metric_names(&self, ctx: &RequestContext, qt: &Tracer, rows: &[MetricRow]) -> Result<()> {
        traced(qt, format_args!("register metric names"), |qt| {
            // There is no need in using the same hash as for time series distribution in vminsert.
            let mut rows_per_node: Vec<Vec<MetricRow>> = self.nodes.iter().map(|_| Vec::new()).collect();
            for mr in rows {
                let i = xxh64(&mr.metric_name_raw, 0) % rows_per_node.len() as u64;
                rows_per_node[i as usize].push(mr.clone());
            }
            let request = self.request(ctx, qt, move |ctx, qt, i, node| {
                node.register_metric_names.count(|| node.register_metric_names(ctx, qt, &rows_per_node[i]))
            });
            request.collect_all(|()| {}).context("cannot register series on all the vmstorage nodes")
        })
    }

    /// Deletes the series matching `sq` and returns their number.
    pub fn delete_series(&self, ctx: &RequestContext, qt: &Tracer, sq: &SearchQuery) -> Result<u64> {
        traced(qt, format_args!("delete series: {sq}"), |qt| {
            let sq = resolve_tenants(sq).into_owned();
            let request = self.request(ctx, qt, move |ctx, qt, _, node| {
                for_each_tenant(qt, &sq, |qt, data, _| node.delete_series.count(|| node.delete_series(ctx, qt, data)))
            });
            let mut deleted = 0u64;
            request
                .collect_all(|counts| deleted = counts.into_iter().fold(deleted, u64::saturating_add))
                .context("cannot delete time series on all the vmstorage nodes")?;
            Ok(deleted)
        })
    }

    /// Returns the sorted label names of the series matching `sq`. Zero `limit` means no limit.
    pub fn label_names(
        &self,
        ctx: &RequestContext,
        qt: &Tracer,
        deny_partial_response: bool,
        sq: &SearchQuery,
        limit: usize,
    ) -> Result<(Strings, bool)> {
        traced(qt, format_args!("get labels: {sq}"), |qt| {
            ctx.check_before(BEFORE_QUERY)?;
            let sq = resolve_tenants(sq).into_owned();
            let is_multi_tenant = sq.is_multi_tenant;
            let request = self.request(ctx, qt, move |ctx, qt, _, node| {
                for_each_tenant(qt, &sq, |qt, data, _| {
                    let labels = node.label_names.count(|| node.label_names(ctx, qt, data, limit));
                    labels.with_context(|| format!("cannot get labels from vmstorage {}", node.addr()))
                })
            });
            let mut labels = Vec::new();
            let is_partial = request
                .collect(deny_partial_response, &PARTIAL_LABEL_NAMES, |v| labels.extend(v.into_iter().flatten()))
                .context("cannot fetch labels from vmstorage nodes")?;
            if is_multi_tenant {
                labels.extend([ACCOUNT_ID_LABEL.into(), PROJECT_ID_LABEL.into()]);
            }
            Ok((sort_and_limit(qt, labels, limit, "labels"), is_partial))
        })
    }

    /// Returns the sorted values of the label among the series matching `sq`. Zero `limit` means no limit.
    pub fn label_values(
        &self,
        ctx: &RequestContext,
        qt: &Tracer,
        deny_partial_response: bool,
        label_name: &[u8],
        sq: &SearchQuery,
        limit: usize,
    ) -> Result<(Strings, bool)> {
        let message = format_args!("get values for label {}: {sq}", String::from_utf8_lossy(label_name));
        traced(qt, message, |qt| {
            ctx.check_before(BEFORE_QUERY)?;
            let sq = resolve_tenants(sq).into_owned();
            if sq.is_multi_tenant && is_tenancy_label(label_name) {
                let is_project = label_name == PROJECT_ID_LABEL.as_bytes();
                let id = |t: &TenantToken| if is_project { t.project_id } else { t.account_id };
                let values = sq.tenant_tokens.iter().map(|t| id(t).to_string().into_bytes()).collect();
                return Ok((sort_and_limit(qt, values, limit, "label values"), false));
            }
            let label_name = label_name.to_vec();
            let request = self.request(ctx, qt, move |ctx, qt, _, node| {
                for_each_tenant(qt, &sq, |qt, data, _| {
                    let values = node.label_values.count(|| node.label_values(ctx, qt, &label_name, data, limit));
                    values.with_context(|| format!("cannot get label values from vmstorage {}", node.addr()))
                })
            });
            let mut values = Vec::new();
            let is_partial = request
                .collect(deny_partial_response, &PARTIAL_LABEL_VALUES, |v| values.extend(v.into_iter().flatten()))
                .context("cannot fetch label values from vmstorage nodes")?;
            Ok((sort_and_limit(qt, values, limit, "label values"), is_partial))
        })
    }

    /// Returns the sorted tenants with data on the time range, as `accountID:projectID`. The response is never partial.
    pub fn tenants(&self, ctx: &RequestContext, qt: &Tracer, tr: TimeRange) -> Result<Vec<String>> {
        traced(qt, format_args!("get tenants on timeRange={tr}"), |qt| {
            ctx.check_before(BEFORE_QUERY)?;
            let request = self.request(ctx, qt, move |ctx, qt, _, node| {
                let tenants = node.tenants.count(|| node.tenants(ctx, qt, tr));
                tenants.with_context(|| format!("cannot get tenants from vmstorage {}", node.addr()))
            });
            let mut tenants = Vec::new();
            request
                .collect(true, &PARTIAL_LABEL_VALUES, |v| tenants.extend(v))
                .context("cannot fetch tenants from vmstorage nodes")?;
            let tenants = sort_and_limit(qt, tenants, 0, "tenants");
            Ok(tenants.iter().map(|t| String::from_utf8_lossy(t).into_owned()).collect())
        })
    }

    /// Returns the metadata of all the nodes, which may have duplicates. No tenant means all the tenants, and zero `limit` no limit.
    pub fn metrics_metadata(
        &self,
        ctx: &RequestContext,
        qt: &Tracer,
        tt: Option<TenantToken>,
        deny_partial_response: bool,
        limit: usize,
        metric_name: &[u8],
    ) -> Result<(Vec<Arc<metricsmetadata::Row>>, bool)> {
        let quoted_name = String::from_utf8_lossy(metric_name);
        let message = format_args!("get metrics metadata: limit={limit}, metric_name={}", Quoted(&quoted_name));
        traced(qt, message, |qt| {
            ctx.check_before(BEFORE_QUERY)?;
            let metric_name = metric_name.to_vec();
            let request = self.request(ctx, qt, move |ctx, qt, _, node| {
                let call = || node.metrics_metadata(ctx, qt, tt.as_ref(), limit, &metric_name);
                let rows = node.metrics_metadata.count(call);
                rows.with_context(|| format!("cannot get metrics metadata from vmstorage {}", node.addr()))
            });
            let mut rows = Vec::new();
            let is_partial = request
                .collect(deny_partial_response, &PARTIAL_METADATA, |v| rows.extend(v.into_iter().map(Arc::new)))
                .context("cannot fetch metrics metadata from vmstorage nodes")?;
            Ok((rows, is_partial))
        })
    }

    /// Returns the suffixes of the tag values starting with the prefix, in arbitrary order.
    #[expect(clippy::too_many_arguments, reason = "the same arguments as in Go")]
    pub fn tag_value_suffixes(
        &self,
        ctx: &RequestContext,
        qt: &Tracer,
        tt: TenantToken,
        deny_partial_response: bool,
        tr: TimeRange,
        tag_key: &[u8],
        tag_value_prefix: &[u8],
        delimiter: u8,
        limit: usize,
    ) -> Result<(Strings, bool)> {
        let (key, prefix) = (String::from_utf8_lossy(tag_key), String::from_utf8_lossy(tag_value_prefix));
        let message = format_args!(
            "get tag value suffixes for tagKey={key}, tagValuePrefix={prefix}, maxSuffixes={limit}, timeRange={tr}"
        );
        traced(qt, message, |qt| {
            ctx.check_before(BEFORE_QUERY)?;
            let (tag_key, tag_value_prefix) = (tag_key.to_vec(), tag_value_prefix.to_vec());
            let what = format!(
                "cannot get tag value suffixes for timeRange={tr}, tagKey={}, tagValuePrefix={}, delimiter={}",
                Quoted(&key),
                Quoted(&prefix),
                char::from(delimiter)
            );
            let request = self.request(ctx, qt, move |ctx, qt, _, node: &StorageNode| {
                let call = || node.tag_value_suffixes(ctx, qt, &tt, tr, &tag_key, &tag_value_prefix, delimiter, limit);
                let suffixes = node.tag_value_suffixes.count(call);
                suffixes.with_context(|| format!("{what} from vmstorage {}", node.addr()))
            });
            let mut suffixes = Vec::new();
            let is_partial = request
                .collect(deny_partial_response, &PARTIAL_TAG_VALUE_SUFFIXES, |v| suffixes.extend(v))
                .context("cannot fetch tag value suffixes from vmstorage nodes")?;
            suffixes.sort_unstable();
            suffixes.dedup();
            Ok((suffixes, is_partial))
        })
    }

    /// Returns the TSDB status for the series matching `sq`.
    pub fn tsdb_status(
        &self,
        ctx: &RequestContext,
        qt: &Tracer,
        deny_partial_response: bool,
        sq: &SearchQuery,
        focus_label: &[u8],
        top_n: usize,
    ) -> Result<(TsdbStatus, bool)> {
        let quoted_label = String::from_utf8_lossy(focus_label);
        let message = format_args!("get tsdb stats: {sq}, focusLabel={}, topN={top_n}", Quoted(&quoted_label));
        traced(qt, message, |qt| {
            ctx.check_before(BEFORE_QUERY)?;
            let sq = resolve_tenants(sq).into_owned();
            let focus_label = focus_label.to_vec();
            let request = self.request(ctx, qt, move |ctx, qt, _, node| {
                for_each_tenant(qt, &sq, |qt, data, _| {
                    let status = node.tsdb_status.count(|| node.tsdb_status(ctx, qt, data, &focus_label, top_n));
                    status.with_context(|| format!("cannot obtain tsdb status from vmstorage {}", node.addr()))
                })
            });
            let mut statuses = Vec::new();
            let is_partial = request
                .collect(deny_partial_response, &PARTIAL_TSDB_STATUS, |v| statuses.extend(v))
                .context("cannot fetch tsdb status from vmstorage nodes")?;
            Ok((merge_tsdb_statuses(statuses, top_n), is_partial))
        })
    }

    /// Returns the sum of the numbers of series on the nodes, so replicated series are counted several times.
    pub fn series_count(
        &self,
        ctx: &RequestContext,
        qt: &Tracer,
        tt: TenantToken,
        deny_partial_response: bool,
    ) -> Result<(u64, bool)> {
        traced(qt, format_args!("get series count"), |qt| {
            ctx.check_before(BEFORE_QUERY)?;
            let request = self.request(ctx, qt, move |ctx, qt, _, node| {
                let n = node.series_count.count(|| node.series_count(ctx, qt, &tt));
                n.with_context(|| format!("cannot get series count from vmstorage {}", node.addr()))
            });
            let mut total = 0u64;
            let is_partial = request
                .collect(deny_partial_response, &PARTIAL_SERIES_COUNT, |n| total = total.wrapping_add(n))
                .context("cannot fetch series count from vmstorage nodes")?;
            Ok((total, is_partial))
        })
    }

    /// Returns the sorted marshaled metric names matching `sq`, which start with the tenant. The names in the results of multi-tenant
    /// queries have the labels of the tenant too.
    pub fn search_metric_names(
        &self,
        ctx: &RequestContext,
        qt: &Tracer,
        deny_partial_response: bool,
        sq: &SearchQuery,
    ) -> Result<(Strings, bool)> {
        traced(qt, format_args!("fetch metric names: {sq}"), |qt| {
            ctx.check_before("starting to search metric names")?;
            let sq = resolve_tenants(sq).into_owned();
            let request = self.request(ctx, qt, move |ctx, qt, _, node| {
                for_each_tenant(qt, &sq, |qt, data, tt| {
                    let mut names = node
                        .search_metric_names
                        .count(|| node.search_metric_names(ctx, qt, data))
                        .with_context(|| format!("cannot search metric names on vmstorage {}", node.addr()))?;
                    if sq.is_multi_tenant {
                        names.iter_mut().for_each(|name| marshal_tenant_labels(name, tt));
                    }
                    Ok(names)
                })
            });
            let mut names = Vec::new();
            let is_partial = request
                .collect(deny_partial_response, &PARTIAL_SEARCH_METRIC_NAMES, |v| names.extend(v.into_iter().flatten()))
                .context("cannot fetch metric names from vmstorage nodes")?;
            names.sort_unstable();
            names.dedup();
            qt.printf(format_args!("sort {} metric names", names.len()));
            Ok((names, is_partial))
        })
    }

    /// Returns the usage statistics of metric names, which the caller must limit. No tenant means all the tenants.
    pub fn metric_names_stats(
        &self,
        ctx: &RequestContext,
        qt: &Tracer,
        tt: Option<TenantToken>,
        limit: usize,
        le: i64,
        match_pattern: &str,
    ) -> Result<StatsResult> {
        let mut node_limit = limit;
        if le >= 0 {
            // Request unfiltered stats, so le and limit can be applied to counters aggregated across all the vmstorage nodes.
            node_limit = i32::MAX as usize;
            qt.printf(format_args!("`le` request param is set to non-default value: {le}, raising per node limit from {limit} to {node_limit}"));
        }
        let match_pattern = match_pattern.to_owned();
        let request = self.request(ctx, qt, move |ctx, qt, _, node| {
            node.metric_names_stats(ctx, qt, tt.as_ref(), node_limit, -1, &match_pattern)
        });
        let mut stats = StatsResult::default();
        request.collect_all(|node_stats| stats.merge(&node_stats))?;
        Ok(stats)
    }

    /// Resets the usage statistics of metric names. If it fails, the request must be repeated in order to reset all the nodes.
    pub fn reset_metric_names_stats(&self, ctx: &RequestContext, qt: &Tracer) -> Result<()> {
        self.request(ctx, qt, |ctx, qt, _, node| node.reset_metric_names_stats(ctx, qt)).collect_all(|()| {})
    }
}
