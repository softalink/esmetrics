//! Queries: the `vmselectapi.API` side of [`VMStorage`].
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use esm_runtime::gofmt::Quoted;
use esm_runtime::querytracer::Tracer;
use esm_storage::storage::index_db::TsdbStatus;
use esm_storage::storage::metricnamestats::StatsResult;
use esm_storage::storage::metricsmetadata;
use esm_storage::storage::partition::CancelCheck;
use esm_storage::storage::tag_filters::TagFilters;
use esm_storage::storage::time::TimeRange;
use esm_storage::storage::{MetricBlock, MetricRow, Search, SearchQuery, TenantToken};
use esm_storage::tenant::Tenant;

use super::{StorageHold, VMStorage, WgGuard};
use crate::flags::{MAX_TAG_KEYS, MAX_TAG_VALUE_SUFFIXES_PER_SEARCH, MAX_TAG_VALUES};

/// A search of the storage with the access to it. It dereferences to [`Search`].
pub struct SearchGuard<'a> {
    search: Search<'a>,
    vms: &'a Arc<VMStorage>,
    _wg: WgGuard<'a>,
}

impl<'a> Deref for SearchGuard<'a> {
    type Target = Search<'a>;

    fn deref(&self) -> &Self::Target {
        &self.search
    }
}

impl DerefMut for SearchGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.search
    }
}

impl SearchGuard<'_> {
    /// Drops the search, but keeps the storage open, so block references stay usable.
    pub fn into_hold(self) -> StorageHold {
        let Self { search, vms, _wg } = self;
        drop(search);
        // The hold takes over the registration of the guard.
        std::mem::forget(_wg);
        StorageHold(Arc::clone(vms))
    }
}

/// Iterates over the marshaled blocks found by [`VMStorage::init_search`].
pub struct BlockIterator<'a> {
    // The search must be dropped before the guard.
    search: Search<'a>,
    mb: MetricBlock,
    _wg: WgGuard<'a>,
}

impl BlockIterator<'_> {
    /// Returns the next block, whose data is marshaled already.
    pub(crate) fn next_metric_block(&mut self, ctx: CancelCheck<'_>) -> Result<Option<&MetricBlock>> {
        if !self.search.next_metric_block(ctx)? {
            return Ok(None);
        }
        self.mb.metric_name.clear();
        self.mb.metric_name.extend_from_slice(self.search.metric_name());
        self.search.block_ref().context("BUG: missing block")?.must_read_block(&mut self.mb.block);
        Ok(Some(&self.mb))
    }

    /// Replaces `dst` with the next marshaled `MetricBlock`. Returns false if there are no more.
    pub fn next_block(&mut self, ctx: CancelCheck<'_>, dst: &mut Vec<u8>) -> Result<bool> {
        let Some(mb) = self.next_metric_block(ctx)? else { return Ok(false) };
        dst.clear();
        mb.marshal(dst);
        Ok(true)
    }
}

/// The tenant of the query. It is ignored in the single-node server.
fn tenant_of(sq: &SearchQuery) -> Tenant {
    TenantToken { account_id: sq.account_id, project_id: sq.project_id }.into()
}

/// `flag` if `limit` is unset or exceeds it.
fn clamp_limit(limit: usize, flag: i64) -> usize {
    let flag = usize::try_from(flag).unwrap_or(0);
    if limit == 0 || limit > flag { flag } else { limit }
}

impl VMStorage {
    /// The limit on the number of series for a search with its own limit, which is 0 if unset.
    pub(crate) fn get_max_metrics(&self, search_query_limit: usize) -> usize {
        match (search_query_limit, self.max_unique_timeseries) {
            (0, _) => self.max_unique_timeseries_calculated,
            // The limit of the query cannot exceed -search.maxUniqueTimeseries.
            (limit, max) if max != 0 && limit > max => max,
            (limit, _) => limit,
        }
    }

    /// The limit for metadata requests.
    /// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/7857>.
    fn max_metrics_or_default(&self, sq: &SearchQuery) -> usize {
        match sq.max_metrics {
            0 => self.max_unique_timeseries_calculated,
            n => n,
        }
    }

    fn setup_tfss(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        sq: &SearchQuery,
        tr: TimeRange,
        max_metrics: usize,
    ) -> Result<Vec<Arc<TagFilters>>> {
        let tenant = tenant_of(sq);
        let mut tfss = Vec::with_capacity(sq.tag_filterss.len());
        for tag_filters in &sq.tag_filterss {
            let mut tfs = TagFilters::new(tenant);
            for tf in tag_filters {
                if tf.key == b"__graphite__" {
                    let query = String::from_utf8_lossy(&tf.value);
                    let qt_child =
                        qt.new_child(format_args!("searching for series matching __graphite__={}", Quoted(&query)));
                    let paths = self.s.search_graphite_paths(ctx, &qt_child, tenant, tr, &tf.value, max_metrics);
                    let found = paths.as_ref().map_or(0, Vec::len);
                    qt_child.donef(format_args!("found {found} series"));
                    let paths = paths.with_context(|| {
                        format!("error when searching for Graphite paths for query {}", Quoted(&query))
                    })?;
                    if paths.len() >= max_metrics {
                        bail!(
                            "more than {max_metrics} time series match Graphite query {}; \
                             either narrow down the query or increase the corresponding -search.max* command-line flag value at vmselect nodes; \
                             see https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#resource-usage-limits",
                            Quoted(&query)
                        );
                    }
                    tfs.add_graphite_query(&tf.value, &paths, tf.is_negative);
                    continue;
                }
                tfs.add(&tf.key, &tf.value, tf.is_negative, tf.is_regexp)
                    .with_context(|| format!("cannot parse tag filter {tf}"))?;
            }
            tfss.push(Arc::new(tfs));
        }
        Ok(tfss)
    }

    /// Starts a search for the blocks of the series matching `sq`.
    pub fn init_search<'a>(&'a self, ctx: CancelCheck<'_>, qt: &Tracer, sq: &SearchQuery) -> Result<BlockIterator<'a>> {
        let wg = self.enter();
        let tr = sq.time_range();
        let max_metrics = self.get_max_metrics(sq.max_metrics);
        let tfss = self.setup_tfss(ctx, qt, sq, tr, max_metrics)?;
        if tfss.is_empty() {
            bail!("missing tag filters");
        }
        let search = Search::new(ctx, qt, &self.s, &tfss, tr, max_metrics)?;
        Ok(BlockIterator { search, mb: MetricBlock::default(), _wg: wg })
    }

    /// Returns a search over the series matching `sq`, for the handlers of the single node.
    ///
    /// The number of the found series is [`Search::series_count`].
    pub fn get_search<'a>(
        self: &'a Arc<Self>,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        sq: &SearchQuery,
    ) -> Result<SearchGuard<'a>> {
        let wg = self.enter();
        let tr = sq.time_range();
        let max_metrics = self.get_max_metrics(sq.max_metrics);
        let tfss = self.setup_tfss(ctx, qt, sq, tr, max_metrics)?;
        // Go keeps the error of the series search in the `Search`, where its callers find it
        // once they have read no block.
        let search = Search::new(ctx, qt, &self.s, &tfss, tr, max_metrics).map_err(|e| match ctx() {
            Err(canceled) => canceled.context("context error during the query"),
            Ok(()) => e.context("search error after reading 0 data blocks"),
        })?;
        Ok(SearchGuard { search, vms: self, _wg: wg })
    }

    /// Returns the marshaled metric names matching `sq`, in arbitrary order.
    pub fn search_metric_names(&self, ctx: CancelCheck<'_>, qt: &Tracer, sq: &SearchQuery) -> Result<Vec<Vec<u8>>> {
        let _wg = self.enter();
        let tr = sq.time_range();
        let max_metrics = self.max_metrics_or_default(sq);
        let tfss = self.setup_tfss(ctx, qt, sq, tr, max_metrics)?;
        if tfss.is_empty() {
            bail!("missing tag filters");
        }
        self.s.search_metric_names(ctx, qt, &tfss, tr, max_metrics)
    }

    /// Returns values of the label among the series matching `sq`.
    pub fn label_values(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        sq: &SearchQuery,
        label_name: &[u8],
        max_label_values: usize,
    ) -> Result<Vec<Vec<u8>>> {
        let _wg = self.enter();
        let tr = sq.time_range();
        let max_label_values = clamp_limit(max_label_values, *MAX_TAG_VALUES.get());
        let max_metrics = self.max_metrics_or_default(sq);
        let tfss = self.setup_tfss(ctx, qt, sq, tr, max_metrics)?;
        self.s.search_label_values(ctx, qt, tenant_of(sq), label_name, &tfss, tr, max_label_values, max_metrics)
    }

    /// Returns tag value suffixes for Graphite's `/metrics/find`.
    #[expect(clippy::too_many_arguments, reason = "the same arguments as in Go")]
    pub fn tag_value_suffixes(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        tenant: Tenant,
        tr: TimeRange,
        tag_key: &[u8],
        tag_value_prefix: &[u8],
        delimiter: u8,
        max_suffixes: usize,
    ) -> Result<Vec<Vec<u8>>> {
        let _wg = self.enter();
        let max_suffixes = clamp_limit(max_suffixes, *MAX_TAG_VALUE_SUFFIXES_PER_SEARCH.get());
        let suffixes = self.s.search_tag_value_suffixes(
            ctx,
            qt,
            tenant,
            tr,
            tag_key,
            tag_value_prefix,
            delimiter,
            max_suffixes,
        )?;
        if suffixes.len() >= max_suffixes {
            return Err(anyhow!(
                "more than -search.maxTagValueSuffixesPerSearch={max_suffixes} suffixes returned; \
                 either narrow down the search or increase -search.maxTagValueSuffixesPerSearch command-line flag value"
            ));
        }
        Ok(suffixes)
    }

    /// Returns label names of the series matching `sq`.
    pub fn label_names(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        sq: &SearchQuery,
        max_label_names: usize,
    ) -> Result<Vec<Vec<u8>>> {
        let _wg = self.enter();
        let tr = sq.time_range();
        let max_label_names = clamp_limit(max_label_names, *MAX_TAG_KEYS.get());
        let max_metrics = self.max_metrics_or_default(sq);
        let tfss = self.setup_tfss(ctx, qt, sq, tr, max_metrics)?;
        self.s.search_label_names(ctx, qt, tenant_of(sq), &tfss, tr, max_label_names, max_metrics)
    }

    pub fn series_count(&self, ctx: CancelCheck<'_>, tenant: Tenant) -> Result<u64> {
        let _wg = self.enter();
        self.s.get_series_count(ctx, tenant)
    }

    /// Returns the TSDB status for the series matching `sq` on the day of its start.
    pub fn tsdb_status(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        sq: &SearchQuery,
        focus_label: &[u8],
        top_n: usize,
    ) -> Result<TsdbStatus> {
        let _wg = self.enter();
        let tr = sq.time_range();
        let max_metrics = self.max_metrics_or_default(sq);
        let tfss = self.setup_tfss(ctx, qt, sq, tr, max_metrics)?;
        let date = sq.min_timestamp as u64 / (24 * 3600 * 1000);
        self.s.get_tsdb_status(ctx, qt, tenant_of(sq), &tfss, date, focus_label, top_n, max_metrics)
    }

    /// Deletes the series matching `sq` and returns their number.
    pub fn delete_series(&self, ctx: CancelCheck<'_>, qt: &Tracer, sq: &SearchQuery) -> Result<usize> {
        let _wg = self.enter();
        let tr = sq.time_range();
        let max_metrics = self.max_metrics_or_default(sq);
        let tfss = self.setup_tfss(ctx, qt, sq, tr, max_metrics)?;
        if tfss.is_empty() {
            bail!("missing tag filters");
        }
        self.s.delete_series(ctx, qt, &tfss, max_metrics)
    }

    /// Registers the metric names in the index; values are ignored.
    pub fn register_metric_names(&self, qt: &Tracer, mrs: &[MetricRow]) {
        let _wg = self.enter();
        self.s.register_metric_names(qt, mrs);
    }

    /// Returns usage statistics of metric names of all the tenants if `tenant` is `None`. `le` of `None` means no filtering.
    pub fn metric_names_usage_stats(
        &self,
        tenant: Option<Tenant>,
        limit: usize,
        le: Option<u64>,
        match_pattern: &str,
    ) -> StatsResult {
        let _wg = self.enter();
        self.s.get_metric_names_stats(tenant, limit, le, match_pattern)
    }

    pub fn reset_metric_names_usage_stats(&self) {
        let _wg = self.enter();
        self.s.reset_metric_names_stats();
    }

    /// Returns the metadata of all the tenants if `tenant` is `None`.
    pub fn metadata_records(
        &self,
        qt: &Tracer,
        tenant: Option<Tenant>,
        limit: usize,
        metric_name: &[u8],
    ) -> Vec<Arc<metricsmetadata::Row>> {
        let _wg = self.enter();
        self.s.get_metadata_rows(qt, tenant, limit, metric_name)
    }
}
