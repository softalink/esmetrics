//! The RPC functions of a storage node.
//!
//! The sizes in responses aren't trusted: nothing is allocated for them before the data has arrived.
use anyhow::{Context, Result, ensure};
use esm_http::handshake::{BufferedConn, Conn};
use esm_runtime::querytracer::Tracer;
use esm_storage::storage::index_db::{TopHeapEntry, TsdbStatus};
use esm_storage::storage::metricnamestats::{StatRecord, StatsResult};
use esm_storage::storage::time::TimeRange;
use esm_storage::storage::{MetricRow, TenantToken, metricsmetadata};

use super::context::{RequestContext, is_canceled};
use super::errors::new_remote_error;
use super::node::StorageNode;
use super::wire::{RequestWriter, read_bytes, read_bytes_to, read_uint64, send_cancel_request_marker};

/// The maximum size of an error message received from a node.
const MAX_ERROR_MESSAGE_SIZE: usize = 64 * 1024;
const MAX_LABEL_SIZE: usize = 16 * 1024 * 1024;
const MAX_METRIC_NAME_SIZE: usize = 64 * 1024;
/// The maximum size of a serialized `MetricBlock`.
const MAX_METRIC_BLOCK_SIZE: usize = 1024 * 1024;

/// Receives the blocks of a search from a node.
pub(super) trait BlockHandler {
    /// Called before the first block, and again if the request is repeated because of a broken connection.
    fn restart(&mut self) {}

    /// Processes a marshaled `MetricBlock`.
    fn process(&mut self, block: &[u8]) -> Result<()>;
}

/// Fails with the error of the node, if there is one instead of the response.
fn read_error(bc: &BufferedConn) -> Result<()> {
    let msg = read_bytes(bc, MAX_ERROR_MESSAGE_SIZE).context("cannot read error message")?;
    if msg.is_empty() { Ok(()) } else { Err(new_remote_error(&msg)) }
}

/// Reads strings until an empty one.
fn read_strings(bc: &BufferedConn, what: &str) -> Result<Vec<Vec<u8>>> {
    let mut strings = Vec::new();
    loop {
        let s = read_bytes(bc, MAX_LABEL_SIZE).with_context(|| format!("cannot read {what} #{}", strings.len()))?;
        if s.is_empty() {
            return Ok(strings);
        }
        strings.push(s);
    }
}

/// Reads items preceded by their number.
fn read_items<T>(bc: &BufferedConn, what: &str, mut read: impl FnMut() -> Result<T>) -> Result<Vec<T>> {
    let count = read_uint64(bc).with_context(|| format!("cannot read the number of {what}s"))?;
    let mut items = Vec::new();
    for i in 1..=count {
        items.push(read().with_context(|| format!("cannot read {what} #{i}"))?);
    }
    Ok(items)
}

fn read_top_heap_entries(bc: &BufferedConn) -> Result<Vec<TopHeapEntry>> {
    read_items(bc, "topHeapEntry", || {
        let name = read_bytes(bc, MAX_LABEL_SIZE).context("cannot read label name")?;
        Ok(TopHeapEntry { name, count: read_uint64(bc).context("cannot read label count")? })
    })
}

fn read_stat_records(bc: &BufferedConn) -> Result<Vec<StatRecord>> {
    read_items(bc, "MetricNamesStatsRecord", || {
        let metric_name = read_bytes(bc, MAX_LABEL_SIZE).context("cannot read record metricName")?;
        let last_request_ts = read_uint64(bc).context("cannot read record LastRequestTs")?;
        let requests_count = read_uint64(bc).context("cannot read record RequestCount")?;
        Ok(StatRecord { metric_name, requests_count, last_request_ts })
    })
}

fn read_tsdb_status(bc: &BufferedConn) -> Result<TsdbStatus> {
    let entries = |what: &str| read_top_heap_entries(bc).with_context(|| format!("cannot read {what}"));
    Ok(TsdbStatus {
        total_series: read_uint64(bc).context("cannot read totalSeries")?,
        total_label_value_pairs: read_uint64(bc).context("cannot read totalLabelValuePairs")?,
        series_count_by_metric_name: entries("seriesCountByMetricName")?,
        series_count_by_label_name: entries("seriesCountByLabelName")?,
        series_count_by_focus_label_value: entries("seriesCountByFocusLabelValue")?,
        series_count_by_label_value_pair: entries("seriesCountByLabelValuePair")?,
        label_value_count_by_label_name: entries("labelValueCountByLabelName")?,
        series_query_stats_by_metric_name: read_stat_records(bc).context("cannot read seriesQueryStatsByMetricName")?,
    })
}

fn read_metadata_row(bc: &BufferedConn) -> Result<metricsmetadata::Row> {
    let data = read_bytes(bc, MAX_LABEL_SIZE)?;
    let (row, tail) = metricsmetadata::Row::unmarshal(&data)?;
    ensure!(tail.is_empty(), "non-empty tail after unmarshaling Row: (len={})", tail.len());
    Ok(row)
}

/// `data` holds a marshaled `SearchQuery` in these functions.
impl StorageNode {
    pub(super) fn register_metric_names(&self, ctx: &RequestContext, qt: &Tracer, rows: &[MetricRow]) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        self.call(ctx, qt, "registerMetricNames_v3", |bc| {
            let request = RequestWriter::default().uint64(rows.len() as u64);
            rows.iter().fold(request, |w, mr| w.bytes(&mr.metric_name_raw).uint64(mr.timestamp as u64)).send(bc)?;
            read_error(bc)
        })
    }

    /// Returns the number of the deleted series.
    pub(super) fn delete_series(&self, ctx: &RequestContext, qt: &Tracer, data: &[u8]) -> Result<u64> {
        self.call(ctx, qt, "deleteSeries_v5", |bc| {
            RequestWriter::default().bytes(data).send(bc)?;
            read_error(bc)?;
            read_uint64(bc).context("cannot read deletedCount value")
        })
    }

    pub(super) fn label_names(
        &self,
        ctx: &RequestContext,
        qt: &Tracer,
        data: &[u8],
        limit: usize,
    ) -> Result<Vec<Vec<u8>>> {
        self.call(ctx, qt, "labelNames_v5", |bc| {
            RequestWriter::default().bytes(data).limit(limit).send(bc)?;
            read_error(bc)?;
            read_strings(bc, "label")
        })
    }

    pub(super) fn label_values(
        &self,
        ctx: &RequestContext,
        qt: &Tracer,
        label_name: &[u8],
        data: &[u8],
        limit: usize,
    ) -> Result<Vec<Vec<u8>>> {
        self.call(ctx, qt, "labelValues_v5", |bc| {
            RequestWriter::default().bytes(label_name).bytes(data).limit(limit).send(bc)?;
            read_error(bc)?;
            read_strings(bc, "labelValue")
        })
    }

    pub(super) fn tenants(&self, ctx: &RequestContext, qt: &Tracer, tr: TimeRange) -> Result<Vec<Vec<u8>>> {
        self.call(ctx, qt, "tenants_v1", |bc| {
            RequestWriter::default().time_range(tr).send(bc)?;
            read_error(bc)?;
            read_strings(bc, "tenant")
        })
    }

    #[expect(clippy::too_many_arguments, reason = "the same arguments as in Go")]
    pub(super) fn tag_value_suffixes(
        &self,
        ctx: &RequestContext,
        qt: &Tracer,
        tt: &TenantToken,
        tr: TimeRange,
        tag_key: &[u8],
        tag_value_prefix: &[u8],
        delimiter: u8,
        limit: usize,
    ) -> Result<Vec<Vec<u8>>> {
        self.call(ctx, qt, "tagValueSuffixes_v4", |bc| {
            let request = RequestWriter::default().tenant(tt).time_range(tr).bytes(tag_key).bytes(tag_value_prefix);
            request.byte(delimiter).limit(limit).send(bc)?;
            read_error(bc)?;
            // The response may contain an empty suffix, so it starts with the number of the suffixes.
            read_items(bc, "tag value suffix", || read_bytes(bc, MAX_LABEL_SIZE))
        })
    }

    pub(super) fn tsdb_status(
        &self,
        ctx: &RequestContext,
        qt: &Tracer,
        data: &[u8],
        focus_label: &[u8],
        top_n: usize,
    ) -> Result<TsdbStatus> {
        self.call(ctx, qt, "tsdbStatus_v6", |bc| {
            let top_n = u32::try_from(top_n).unwrap_or(u32::MAX);
            RequestWriter::default().bytes(data).bytes(focus_label).uint32(top_n).send(bc)?;
            read_error(bc)?;
            read_tsdb_status(bc)
        })
    }

    pub(super) fn series_count(&self, ctx: &RequestContext, qt: &Tracer, tt: &TenantToken) -> Result<u64> {
        self.call(ctx, qt, "seriesCount_v4", |bc| {
            RequestWriter::default().tenant(tt).send(bc)?;
            read_error(bc)?;
            read_uint64(bc).context("cannot read series count")
        })
    }

    pub(super) fn search_metric_names(&self, ctx: &RequestContext, qt: &Tracer, data: &[u8]) -> Result<Vec<Vec<u8>>> {
        self.call(ctx, qt, "searchMetricNames_v3", |bc| {
            RequestWriter::default().bytes(data).send(bc)?;
            read_error(bc)?;
            read_items(bc, "metricName", || read_bytes(bc, MAX_METRIC_NAME_SIZE))
        })
    }

    /// A negative `le` means no filtering.
    pub(super) fn metric_names_stats(
        &self,
        ctx: &RequestContext,
        qt: &Tracer,
        tt: Option<&TenantToken>,
        limit: usize,
        le: i64,
        match_pattern: &str,
    ) -> Result<StatsResult> {
        self.call(ctx, qt, "metricNamesUsageStats_v1", |bc| {
            let request = RequestWriter::default().optional_tenant(tt).limit(limit).int64(le);
            request.bytes(match_pattern.as_bytes()).send(bc)?;
            read_error(bc)?;
            Ok(StatsResult {
                collected_since_ts: read_uint64(bc).context("cannot read collected")?,
                total_records: read_uint64(bc).context("cannot read TotalRecords")?,
                current_size_bytes: read_uint64(bc).context("cannot read CurrentSizeBytes")?,
                max_size_bytes: read_uint64(bc).context("cannot read MaxSizeBytes")?,
                records: read_stat_records(bc).context("cannot read MetricNamesStatsRecord records")?,
            })
        })
    }

    pub(super) fn reset_metric_names_stats(&self, ctx: &RequestContext, qt: &Tracer) -> Result<()> {
        // The node closes the connection on errors.
        self.call(ctx, qt, "resetMetricNamesStats_v1", |bc| bc.flush().context("cannot flush buffer"))
    }

    pub(super) fn metrics_metadata(
        &self,
        ctx: &RequestContext,
        qt: &Tracer,
        tt: Option<&TenantToken>,
        limit: usize,
        metric_name: &[u8],
    ) -> Result<Vec<metricsmetadata::Row>> {
        self.call(ctx, qt, "searchMetadata_v1", |bc| {
            RequestWriter::default().optional_tenant(tt).limit(limit).bytes(metric_name).send(bc)?;
            read_error(bc)?;
            read_items(bc, "metadata record", || read_metadata_row(bc)).context("cannot read metadata rows")
        })
    }

    /// Passes the found blocks to `handler`.
    pub(super) fn search(
        &self,
        ctx: &RequestContext,
        qt: &Tracer,
        data: &[u8],
        handler: &mut dyn BlockHandler,
    ) -> Result<()> {
        self.call(ctx, qt, "search_v7", |bc| {
            handler.restart();
            RequestWriter::default().bytes(data).send(bc)?;
            read_error(bc)?;
            self.read_blocks(ctx, bc, handler)
        })
    }

    fn read_blocks(&self, ctx: &RequestContext, bc: &BufferedConn, handler: &mut dyn BlockHandler) -> Result<()> {
        let mut block = Vec::new();
        let mut blocks_read = 0;
        let mut is_cancel_sent = false;
        loop {
            if let Some(err) = ctx.err() {
                if !is_canceled(&err) {
                    return Err(err);
                }
                if !is_cancel_sent {
                    // The node stops the search then. The rest of the response is skipped, so the connection can be reused.
                    send_cancel_request_marker(bc)?;
                    is_cancel_sent = true;
                }
            }
            read_bytes_to(bc, &mut block, MAX_METRIC_BLOCK_SIZE)
                .with_context(|| format!("cannot read MetricBlock #{blocks_read}"))?;
            if block.is_empty() {
                return ctx.check();
            }
            blocks_read += 1;
            self.metric_blocks_read.inc();
            if !is_cancel_sent {
                handler.process(&block).with_context(|| format!("cannot process Raw MetricBlock #{blocks_read}"))?;
            }
        }
    }
}
