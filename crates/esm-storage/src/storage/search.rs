//! Search for blocks of time series data.
use std::sync::Arc;

use anyhow::{Context, Result, anyhow};
use esm_runtime::clock;
use esm_runtime::querytracer::Tracer;

use super::block_ref::BlockRef;
use super::index_db::{Filters, Span};
use super::index_key::unmarshal_tag_value;
use super::metric_name_search::MetricNameSearch;
use super::partition::CancelCheck;
use super::table_search::TableSearch;
use super::tag_filters::TagFilters;
use super::time::{MSEC_PER_DAY, TimeRange};
use super::tsdb::{IndexRef, Storage};
use super::tsid::Tsid;
use crate::tenant::Tenant;

/// The number of blocks between checks for cancellation.
const BLOCKS_PER_CANCEL_CHECK: u32 = 1 << 12;

/// A search for time series blocks.
///
/// It must be dropped before closing the storage.
pub struct Search<'a> {
    storage: &'a Storage,
    tfss: Vec<Arc<TagFilters>>,
    tr: TimeRange,
    tsids_count: usize,
    /// Blocks older than this are outside the configured retention.
    retention_deadline: i64,
    ts: TableSearch,
    metric_names: MetricNameSearch<IndexRef>,
    /// The number of [`Self::next_metric_block`] iterations.
    iterations: u32,
    /// The metric id for `metric_name`.
    metric_id: Option<u64>,
    metric_name: Vec<u8>,
    metric_group: Vec<u8>,
    /// The first error returned from [`Self::next_metric_block`].
    err: Option<String>,
}

fn wrap_error(e: anyhow::Error, tfss: &[Arc<TagFilters>], tr: TimeRange) -> anyhow::Error {
    e.context(format!("error when searching for tagFilters={} on the time range {tr}", Filters(tfss)))
}

impl<'a> Search<'a> {
    /// Starts the search for the series matching any of `tfss` on the given time range.
    ///
    /// Returns an error if the number of the series exceeds `max_metrics`.
    pub fn new(
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        storage: &'a Storage,
        tfss: &[Arc<TagFilters>],
        tr: TimeRange,
        max_metrics: usize,
    ) -> Result<Self> {
        let qt = Span::new(
            qt,
            format_args!("init series search: filters={}, timeRange={tr}, maxMetrics={max_metrics}", Filters(tfss)),
        );
        let retention_deadline = clock::now_secs() as i64 * 1000 - storage.retention_msecs();
        let metric_names = storage.metric_name_search(tr, false);
        let tsids =
            Arc::new(storage.search_tsids(ctx, &qt, tfss, tr, max_metrics).map_err(|e| wrap_error(e, tfss, tr))?);
        qt.printf(format_args!("search for parts with data for {} series", tsids.len()));
        let ts = TableSearch::new(storage.table(), &tsids, tr).map_err(|e| wrap_error(e, tfss, tr))?;
        Ok(Self {
            storage,
            tfss: tfss.to_vec(),
            tr,
            tsids_count: tsids.len(),
            retention_deadline,
            ts,
            metric_names,
            iterations: 0,
            metric_id: None,
            metric_name: Vec::new(),
            metric_group: Vec::new(),
            err: None,
        })
    }

    /// Returns the upper bound on the number of found time series.
    pub fn series_count(&self) -> usize {
        self.tsids_count
    }

    /// Proceeds to the next block. Returns false if there are no more blocks. Errors are permanent.
    pub fn next_metric_block(&mut self, ctx: CancelCheck<'_>) -> Result<bool> {
        if let Some(e) = &self.err {
            return Err(anyhow!("{e}"));
        }
        self.next_block(ctx).map_err(|e| {
            let e = wrap_error(e, &self.tfss, self.tr);
            self.err = Some(format!("{e:#}"));
            e
        })
    }

    fn next_block(&mut self, ctx: CancelCheck<'_>) -> Result<bool> {
        while self.ts.next_block()? {
            if self.iterations.is_multiple_of(BLOCKS_PER_CANCEL_CHECK) {
                ctx()?;
            }
            self.iterations = self.iterations.wrapping_add(1);
            let Some(br) = self.ts.block_ref() else { break };
            let bh = br.header();
            let Tsid { tenant, metric_id, .. } = bh.tsid;
            if self.metric_id == Some(metric_id) {
                return Ok(true);
            }
            if bh.max_timestamp < self.retention_deadline {
                // Skip the block, since it contains only data outside the configured retention.
                continue;
            }
            // Use any date within the block. If there is a sample with such date,
            // then there must be an index records for that date.
            let date = (bh.min_timestamp / MSEC_PER_DAY) as u64;
            self.metric_id = None;
            self.metric_name.clear();
            if !self.metric_names.search(&mut self.metric_name, tenant, date, metric_id) {
                // Skip missing metric name. It should be automatically fixed.
                continue;
            }
            if let Some(tracker) = self.storage.metrics_tracker() {
                // The marshaled name starts with the tenant and the metric group.
                self.metric_group.clear();
                Tenant::split_name(&self.metric_name)
                    .and_then(|(_, tail)| unmarshal_tag_value(&mut self.metric_group, tail))
                    .context("cannot unmarshal metricGroup from MetricBlockRef.MetricName")?;
                let (account_id, project_id) = tenant.ids();
                tracker.register_query_request(account_id, project_id, &self.metric_group);
            }
            self.metric_id = Some(metric_id);
            return Ok(true);
        }
        Ok(false)
    }

    /// Returns the marshaled metric name for the current block.
    pub fn metric_name(&self) -> &[u8] {
        &self.metric_name
    }

    /// Returns the current block after [`Self::next_metric_block`] returned true.
    pub fn block_ref(&self) -> Option<&BlockRef> {
        self.ts.block_ref()
    }
}

#[cfg(test)]
pub(super) mod tests;
