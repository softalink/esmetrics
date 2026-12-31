//! The handlers of the RPC calls.
use anyhow::{Context as _, Result, bail};
use esm_runtime::panicf;
use esm_storage::storage::index_db::{TopHeapEntry, TsdbStatus};
use esm_storage::storage::metricnamestats::StatRecord;
use esm_storage::storage::{MetricRow, TenantToken};

use super::rpc::RequestCtx;
use super::server::Shared;
use super::{BlockIterator, ContextError};

const MAX_METRIC_NAME_RAW_SIZE: usize = 1024 * 1024;
const MAX_METRIC_NAMES_PER_REQUEST: u64 = 1024 * 1024;
const MAX_LABEL_VALUE_SIZE: usize = 16 * 1024;

/// Takes a slot for the request, or sends the error to the client and returns.
macro_rules! limit_concurrency {
    ($server:ident, $ctx:ident) => {
        let _slot = match $server.begin_concurrent_request($ctx) {
            Ok(slot) => slot,
            Err(e) => return $ctx.write_error_message(&e),
        };
    };
}

/// Sends the error to the client, or the empty error message before the response.
macro_rules! respond {
    ($ctx:ident, $result:expr) => {
        match $result {
            Ok(v) => {
                $ctx.write_empty()?;
                v
            }
            Err(e) => return $ctx.write_error_message(&e),
        }
    };
}

pub(super) fn process_rpc(s: &Shared, ctx: &mut RequestCtx<'_>, rpc_name: &str) -> Result<()> {
    match rpc_name {
        "search_v7" => search(s, ctx),
        "searchMetricNames_v3" => search_metric_names(s, ctx),
        "labelValues_v5" => label_values(s, ctx),
        "tagValueSuffixes_v4" => tag_value_suffixes(s, ctx),
        "labelNames_v5" => label_names(s, ctx),
        "seriesCount_v4" => series_count(s, ctx),
        "tsdbStatus_v6" => tsdb_status(s, ctx),
        "deleteSeries_v5" => delete_series(s, ctx),
        "registerMetricNames_v3" => register_metric_names(s, ctx),
        "tenants_v1" => tenants(s, ctx),
        "metricNamesUsageStats_v1" => metric_names_usage_stats(s, ctx),
        "resetMetricNamesStats_v1" => reset_metric_names_stats(s, ctx),
        "searchMetadata_v1" => search_metadata(s, ctx),
        _ => bail!("unsupported rpcName: {rpc_name:?}"),
    }
}

fn register_metric_names(s: &Shared, ctx: &mut RequestCtx<'_>) -> Result<()> {
    s.metrics.register_metric_names.inc();
    let count = ctx.read_u64().context("cannot read metricsCount")?;
    if count > MAX_METRIC_NAMES_PER_REQUEST {
        bail!("too many metric names in a single request; got {count}; mustn't exceed {MAX_METRIC_NAMES_PER_REQUEST}");
    }
    let mut mrs = Vec::new();
    for _ in 0..count {
        let name = ctx.read_packet(MAX_METRIC_NAME_RAW_SIZE).context("cannot read metricNameRaw")?;
        let metric_name_raw = name.to_vec();
        let timestamp = ctx.read_u64().context("cannot read timestamp")? as i64;
        mrs.push(MetricRow { metric_name_raw, timestamp, value: 0.0 });
    }

    limit_concurrency!(s, ctx);
    ctx.with_request_context(|ctx, rctx| {
        respond!(ctx, s.api.register_metric_names(rctx, &ctx.qt, &mrs));
        Ok(())
    })
}

fn delete_series(s: &Shared, ctx: &mut RequestCtx<'_>) -> Result<()> {
    s.metrics.delete_series.inc();
    let sq = ctx.read_search_query()?;

    limit_concurrency!(s, ctx);
    ctx.with_request_context(|ctx, rctx| {
        let deleted = respond!(ctx, s.api.delete_series(rctx, &ctx.qt, &sq));
        ctx.write_u64(deleted as u64).with_context(|| format!("cannot send deletedCount={deleted}"))
    })
}

/// Sends the non-empty names and the end of response marker.
fn write_names(ctx: &RequestCtx<'_>, names: &[Vec<u8>], what: &str) -> Result<()> {
    // Empty names are skipped, since they would end the response.
    for name in names.iter().filter(|n| !n.is_empty()) {
        ctx.write_bytes(name).with_context(|| format!("cannot write {what} {:?}", String::from_utf8_lossy(name)))?;
    }
    ctx.write_bytes(b"").context("cannot send 'end of response' marker")
}

fn label_names(s: &Shared, ctx: &mut RequestCtx<'_>) -> Result<()> {
    s.metrics.label_names.inc();
    let sq = ctx.read_search_query()?;
    let max_label_names = ctx.read_limit().context("cannot read maxLabelNames")?;

    limit_concurrency!(s, ctx);
    ctx.with_request_context(|ctx, rctx| {
        let names = respond!(ctx, s.api.label_names(rctx, &ctx.qt, &sq, max_label_names));
        write_names(ctx, &names, "label name")
    })
}

fn label_values(s: &Shared, ctx: &mut RequestCtx<'_>) -> Result<()> {
    s.metrics.label_values.inc();
    let label_name = ctx.read_packet(MAX_LABEL_VALUE_SIZE).context("cannot read labelName")?.to_vec();
    let sq = ctx.read_search_query()?;
    let max_label_values = ctx.read_limit().context("cannot read maxLabelValues")?;

    limit_concurrency!(s, ctx);
    ctx.with_request_context(|ctx, rctx| {
        let values = respond!(ctx, s.api.label_values(rctx, &ctx.qt, &sq, &label_name, max_label_values));
        write_names(ctx, &values, "labelValue")
    })
}

fn tag_value_suffixes(s: &Shared, ctx: &mut RequestCtx<'_>) -> Result<()> {
    s.metrics.tag_value_suffixes.inc();
    let (account_id, project_id) = ctx.read_account_id_project_id()?;
    let tr = ctx.read_time_range()?;
    let tag_key = ctx.read_packet(MAX_LABEL_VALUE_SIZE).context("cannot read tagKey")?.to_vec();
    let prefix = ctx.read_packet(MAX_LABEL_VALUE_SIZE).context("cannot read tagValuePrefix")?.to_vec();
    let delimiter = ctx.read_byte().context("cannot read delimiter")?;
    let max_suffixes = ctx.read_limit().context("cannot read maxTagValueSuffixes")?;

    limit_concurrency!(s, ctx);
    ctx.with_request_context(|ctx, rctx| {
        let suffixes = respond!(
            ctx,
            s.api.tag_value_suffixes(
                rctx,
                &ctx.qt,
                account_id,
                project_id,
                tr,
                &tag_key,
                &prefix,
                delimiter,
                max_suffixes,
            )
        );
        // A suffix may be empty, so the count is sent instead of an end marker.
        ctx.write_u64(suffixes.len() as u64).context("cannot write suffixesCount")?;
        for (i, suffix) in suffixes.iter().enumerate() {
            ctx.write_bytes(suffix).with_context(|| format!("cannot write suffix #{}", i + 1))?;
        }
        Ok(())
    })
}

fn series_count(s: &Shared, ctx: &mut RequestCtx<'_>) -> Result<()> {
    s.metrics.series_count.inc();
    let (account_id, project_id) = ctx.read_account_id_project_id()?;

    limit_concurrency!(s, ctx);
    ctx.with_request_context(|ctx, rctx| {
        let n = respond!(ctx, s.api.series_count(rctx, &ctx.qt, account_id, project_id));
        ctx.write_u64(n).context("cannot write series count to vmselect")
    })
}

fn tsdb_status(s: &Shared, ctx: &mut RequestCtx<'_>) -> Result<()> {
    s.metrics.tsdb_status.inc();
    let sq = ctx.read_search_query()?;
    let focus_label = ctx.read_packet(MAX_LABEL_VALUE_SIZE).context("cannot read focusLabel")?.to_vec();
    let top_n = ctx.read_u32().context("cannot read topN")?;

    limit_concurrency!(s, ctx);
    ctx.with_request_context(|ctx, rctx| {
        let status = respond!(ctx, s.api.tsdb_status(rctx, &ctx.qt, &sq, &focus_label, top_n as usize));
        write_tsdb_status(ctx, &status)
    })
}

fn write_tsdb_status(ctx: &RequestCtx<'_>, status: &TsdbStatus) -> Result<()> {
    ctx.write_u64(status.total_series).context("cannot write totalSeries to vmselect")?;
    ctx.write_u64(status.total_label_value_pairs).context("cannot write totalLabelValuePairs to vmselect")?;
    let lists = [
        ("seriesCountByMetricName", &status.series_count_by_metric_name),
        ("seriesCountByLabelName", &status.series_count_by_label_name),
        ("seriesCountByFocusLabelValue", &status.series_count_by_focus_label_value),
        ("seriesCountByLabelValuePair", &status.series_count_by_label_value_pair),
        ("labelValueCountByLabelName", &status.label_value_count_by_label_name),
    ];
    for (name, entries) in lists {
        write_top_heap_entries(ctx, entries).with_context(|| format!("cannot write {name} to vmselect"))?;
    }
    write_stat_records(ctx, &status.series_query_stats_by_metric_name).context("cannot write SeriesMetricNamesStats")
}

fn write_top_heap_entries(ctx: &RequestCtx<'_>, entries: &[TopHeapEntry]) -> Result<()> {
    ctx.write_u64(entries.len() as u64).context("cannot write topHeapEntries size")?;
    for e in entries {
        ctx.write_bytes(&e.name).context("cannot write topHeapEntry name")?;
        ctx.write_u64(e.count).context("cannot write topHeapEntry count")?;
    }
    Ok(())
}

fn write_stat_records(ctx: &RequestCtx<'_>, records: &[StatRecord]) -> Result<()> {
    ctx.write_u64(records.len() as u64).context("cannot write MetricNamesStatsRecord size")?;
    for r in records {
        ctx.write_bytes(&r.metric_name).context("cannot write MetricName record")?;
        ctx.write_u64(r.last_request_ts).context("cannot write record LastRequestTs")?;
        ctx.write_u64(r.requests_count).context("cannot write record RequestCount")?;
    }
    Ok(())
}

fn tenants(s: &Shared, ctx: &mut RequestCtx<'_>) -> Result<()> {
    s.metrics.tenants.inc();
    let tr = ctx.read_time_range()?;

    limit_concurrency!(s, ctx);
    ctx.with_request_context(|ctx, rctx| {
        let tenants = respond!(ctx, s.api.tenants(rctx, &ctx.qt, tr));
        for tenant in &tenants {
            if tenant.is_empty() {
                panicf!("BUG: unexpected empty tenant name");
            }
            ctx.write_bytes(tenant.as_bytes()).with_context(|| format!("cannot write tenant {tenant:?}"))?;
        }
        ctx.write_bytes(b"").context("cannot send 'end of response' marker")
    })
}

fn search_metric_names(s: &Shared, ctx: &mut RequestCtx<'_>) -> Result<()> {
    s.metrics.search_metric_names.inc();
    let sq = ctx.read_search_query()?;

    limit_concurrency!(s, ctx);
    ctx.with_request_context(|ctx, rctx| {
        let names = respond!(ctx, s.api.search_metric_names(rctx, &ctx.qt, &sq));
        ctx.write_u64(names.len() as u64).context("cannot send metricNamesCount")?;
        for (i, name) in names.iter().enumerate() {
            ctx.write_bytes(name).with_context(|| format!("cannot send metricName #{}", i + 1))?;
        }
        ctx.qt.printf(format_args!("sent {} series to vmselect", names.len()));
        Ok(())
    })
}

fn search(s: &Shared, ctx: &mut RequestCtx<'_>) -> Result<()> {
    s.metrics.search.inc();
    let sq = ctx.read_search_query()?;

    limit_concurrency!(s, ctx);
    ctx.with_request_context(|ctx, rctx| {
        let mut bi = respond!(ctx, s.api.init_search(rctx, &ctx.qt, &sq));
        send_blocks(s, ctx, rctx, &mut *bi)
    })
}

fn send_blocks(s: &Shared, ctx: &mut RequestCtx<'_>, rctx: &super::Context, bi: &mut dyn BlockIterator) -> Result<()> {
    let mut blocks_read = 0;
    let mut block = std::mem::take(&mut ctx.data_buf);
    let result = loop {
        match bi.next_block(rctx, &mut block) {
            Ok(true) => {}
            Ok(false) => break Ok(()),
            Err(e) => break Err(e),
        }
        blocks_read += 1;
        s.metrics.blocks_read.inc();
        ctx.write_bytes(&block).context("cannot send MetricBlock")?;
    };
    ctx.data_buf = block;
    match rctx.err() {
        Some(ContextError::Canceled) => {
            ctx.qt.printf(format_args!("request canceled by client after {blocks_read} blocks sent to vmselect"));
        }
        Some(e) => return Err(e.into()),
        None => {
            result?;
            ctx.qt.printf(format_args!("sent {blocks_read} blocks to vmselect"));
        }
    }
    ctx.write_bytes(b"").context("cannot send 'end of response' marker")
}

/// Reads the optional tenant of a request.
fn read_tenant(ctx: &RequestCtx<'_>) -> Result<Option<TenantToken>> {
    if !ctx.read_bool().context("cannot read hasTenant")? {
        return Ok(None);
    }
    let (account_id, project_id) = ctx.read_account_id_project_id()?;
    Ok(Some(TenantToken { account_id, project_id }))
}

fn metric_names_usage_stats(s: &Shared, ctx: &mut RequestCtx<'_>) -> Result<()> {
    let tt = read_tenant(ctx)?;
    let limit = ctx.read_limit().context("cannot read limit")?;
    let le = ctx.read_i64().context("cannot read le")?;
    let pattern = ctx.read_packet(256).context("cannot read matchPattern")?;
    let pattern = String::from_utf8_lossy(pattern).into_owned();

    limit_concurrency!(s, ctx);
    ctx.with_request_context(|ctx, rctx| {
        let stats = respond!(ctx, s.api.metric_names_usage_stats(rctx, &ctx.qt, tt.as_ref(), limit, le, &pattern));
        ctx.write_u64(stats.collected_since_ts).context("cannot write CollectedSinceTs")?;
        ctx.write_u64(stats.total_records).context("cannot write TotalRecords")?;
        ctx.write_u64(stats.current_size_bytes).context("cannot write CurrentSizeBytes")?;
        ctx.write_u64(stats.max_size_bytes).context("cannot write MaxSizeBytes")?;
        write_stat_records(ctx, &stats.records).context("cannot write Records")
    })
}

fn reset_metric_names_stats(s: &Shared, ctx: &mut RequestCtx<'_>) -> Result<()> {
    limit_concurrency!(s, ctx);
    // The connection isn't monitored, since the operation is fast.
    s.api.reset_metric_names_usage_stats(&ctx.qt).context("cannot reset state of the metric names usage tracker")
}

fn search_metadata(s: &Shared, ctx: &mut RequestCtx<'_>) -> Result<()> {
    s.metrics.search_metadata.inc();
    let tt = read_tenant(ctx)?;
    let limit = ctx.read_limit().context("cannot read limit")?;
    let metric_name = ctx.read_packet(1024).context("cannot read metric name")?.to_vec();

    limit_concurrency!(s, ctx);
    ctx.with_request_context(|ctx, rctx| {
        let rows = respond!(ctx, s.api.metadata_records(rctx, &ctx.qt, tt.as_ref(), limit, &metric_name));
        ctx.write_u64(rows.len() as u64).context("cannot write metadata rows count")?;
        for row in &rows {
            ctx.data_buf.clear();
            row.marshal_to(&mut ctx.data_buf).context("cannot write metadata rows")?;
            ctx.write_bytes(&ctx.data_buf).context("cannot write metadata rows")?;
        }
        Ok(())
    })
}
