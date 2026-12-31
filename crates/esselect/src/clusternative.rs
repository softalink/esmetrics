//! Port of `app/vmselect/clusternative`: serving other `vmselect` nodes at `-clusternativeListenAddr` as if this node were `vmstorage`.
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result};
use esm_promql::searchutil::Deadline;
use esm_rpc::esselectapi::{Api, BlockIterator, Context, Limits, Server};
use esm_runtime::querytracer::Tracer;
use esm_runtime::{cgroup, clock, flag};
use esm_storage::storage::index_db::TsdbStatus;
use esm_storage::storage::metricnamestats::StatsResult;
use esm_storage::storage::time::TimeRange;
use esm_storage::storage::{MetricRow, SearchQuery, TenantToken, metricsmetadata};

use crate::netstorage::{RawBlocks, StorageNodes};

flag!(MAX_TAG_KEYS: i64, "clusternative.maxTagKeys", 100_000,
    "The maximum number of tag keys returned per search at -clusternativeListenAddr");
flag!(MAX_TAG_VALUES: i64, "clusternative.maxTagValues", 100_000,
    "The maximum number of tag values returned per search at -clusternativeListenAddr");
flag!(MAX_TAG_VALUE_SUFFIXES_PER_SEARCH: i64, "clusternative.maxTagValueSuffixesPerSearch", 100_000,
    "The maximum number of tag value suffixes returned from /metrics/find at -clusternativeListenAddr");
flag!(MAX_CONCURRENT_REQUESTS: i64, "clusternative.maxConcurrentRequests", 2 * cgroup::available_cpus() as i64,
    "The maximum number of concurrent esselect requests \
     the server can process at -clusternativeListenAddr. Default value depends on the number of available CPU cores. It shouldn't be high, since a single request usually saturates a CPU core at the underlying esstorage nodes, \
     and many concurrently executed requests may require high amounts of memory. See also -clusternative.maxQueueDuration",
    hint = "2*cgroup.AvailableCPUs()");
flag!(MAX_QUEUE_DURATION: Duration, "clusternative.maxQueueDuration", Duration::from_secs(10),
    "The maximum time the incoming query to -clusternativeListenAddr waits for execution \
     when -clusternative.maxConcurrentRequests limit is reached");
flag!(DISABLE_RPC_COMPRESSION: bool, "clusternative.disableCompression", false,
    "Whether to disable compression of the data sent to esselect via -clusternativeListenAddr. \
     This reduces CPU usage at the cost of higher network bandwidth usage");

/// The time for resetting the usage statistics of metric names. The RPC server passes no context there, unlike Go.
const RESET_TIMEOUT: Duration = Duration::from_secs(60);

/// Partial responses are always denied, since the protocol has no way to mark them.
const DENY_PARTIAL_RESPONSE: bool = true;

/// Starts the server at the given address.
pub fn new_vmselect_server(addr: &str, nodes: Arc<StorageNodes>) -> Result<Server> {
    let max_concurrent_requests = usize::try_from(*MAX_CONCURRENT_REQUESTS.get())
        .context("-clusternative.maxConcurrentRequests cannot be negative")?;
    let limits = Limits {
        max_concurrent_requests,
        max_concurrent_requests_flag_name: "clusternative.maxConcurrentRequests",
        max_queue_duration: *MAX_QUEUE_DURATION.get(),
        max_queue_duration_flag_name: "clusternative.maxQueueDuration",
    };
    Server::new(addr, Box::new(NodesApi(nodes)), limits, *DISABLE_RPC_COMPRESSION.get())
}

/// Lets the other `vmselect` tell errors of the nodes behind this one from errors of `vmstorage`.
fn wrap<T>(result: Result<T>) -> Result<T> {
    result.context("vmselectClusterNative")
}

/// Zero `limit` means no limit.
fn cap(limit: usize, max: i64) -> usize {
    let max = usize::try_from(max).unwrap_or(0);
    if limit == 0 || limit > max { max } else { limit }
}

struct NodesApi(Arc<StorageNodes>);

struct Blocks(RawBlocks);

impl BlockIterator for Blocks {
    fn next_block(&mut self, _: &Context, dst: &mut Vec<u8>) -> Result<bool> {
        wrap(self.0.next(dst))
    }
}

impl Api for NodesApi {
    fn init_search<'a>(&'a self, ctx: &Context, qt: &Tracer, sq: &SearchQuery) -> Result<Box<dyn BlockIterator + 'a>> {
        Ok(Box::new(Blocks(wrap(self.0.raw_blocks(&ctx.into(), qt, sq))?)))
    }

    fn search_metric_names(&self, ctx: &Context, qt: &Tracer, sq: &SearchQuery) -> Result<Vec<Vec<u8>>> {
        Ok(wrap(self.0.search_metric_names(&ctx.into(), qt, DENY_PARTIAL_RESPONSE, sq))?.0)
    }

    fn label_values(
        &self,
        ctx: &Context,
        qt: &Tracer,
        sq: &SearchQuery,
        label_name: &[u8],
        max_label_values: usize,
    ) -> Result<Vec<Vec<u8>>> {
        let limit = cap(max_label_values, *MAX_TAG_VALUES.get());
        Ok(wrap(self.0.label_values(&ctx.into(), qt, DENY_PARTIAL_RESPONSE, label_name, sq, limit))?.0)
    }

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
    ) -> Result<Vec<Vec<u8>>> {
        let limit = cap(max_suffixes, *MAX_TAG_VALUE_SUFFIXES_PER_SEARCH.get());
        let tt = TenantToken { account_id, project_id };
        let deny = DENY_PARTIAL_RESPONSE;
        let suffixes =
            self.0.tag_value_suffixes(&ctx.into(), qt, tt, deny, tr, tag_key, tag_value_prefix, delimiter, limit);
        Ok(wrap(suffixes)?.0)
    }

    fn label_names(
        &self,
        ctx: &Context,
        qt: &Tracer,
        sq: &SearchQuery,
        max_label_names: usize,
    ) -> Result<Vec<Vec<u8>>> {
        let limit = cap(max_label_names, *MAX_TAG_KEYS.get());
        Ok(wrap(self.0.label_names(&ctx.into(), qt, DENY_PARTIAL_RESPONSE, sq, limit))?.0)
    }

    fn series_count(&self, ctx: &Context, qt: &Tracer, account_id: u32, project_id: u32) -> Result<u64> {
        let tt = TenantToken { account_id, project_id };
        Ok(wrap(self.0.series_count(&ctx.into(), qt, tt, DENY_PARTIAL_RESPONSE))?.0)
    }

    fn tsdb_status(
        &self,
        ctx: &Context,
        qt: &Tracer,
        sq: &SearchQuery,
        focus_label: &[u8],
        top_n: usize,
    ) -> Result<TsdbStatus> {
        Ok(wrap(self.0.tsdb_status(&ctx.into(), qt, DENY_PARTIAL_RESPONSE, sq, focus_label, top_n))?.0)
    }

    fn delete_series(&self, ctx: &Context, qt: &Tracer, sq: &SearchQuery) -> Result<usize> {
        let deleted = wrap(self.0.delete_series(&ctx.into(), qt, sq))?;
        Ok(usize::try_from(deleted).unwrap_or(usize::MAX))
    }

    fn register_metric_names(&self, ctx: &Context, qt: &Tracer, mrs: &[MetricRow]) -> Result<()> {
        wrap(self.0.register_metric_names(&ctx.into(), qt, mrs))
    }

    fn tenants(&self, ctx: &Context, qt: &Tracer, tr: TimeRange) -> Result<Vec<String>> {
        wrap(self.0.tenants(&ctx.into(), qt, tr))
    }

    fn metric_names_usage_stats(
        &self,
        ctx: &Context,
        qt: &Tracer,
        tt: Option<&TenantToken>,
        limit: usize,
        le: i64,
        match_pattern: &str,
    ) -> Result<StatsResult> {
        wrap(self.0.metric_names_stats(&ctx.into(), qt, tt.copied(), limit, le, match_pattern))
    }

    fn reset_metric_names_usage_stats(&self, qt: &Tracer) -> Result<()> {
        let deadline = Deadline::new(clock::now_nanos(), RESET_TIMEOUT, "");
        wrap(self.0.reset_metric_names_stats(&(&deadline).into(), qt))
    }

    fn metadata_records(
        &self,
        ctx: &Context,
        qt: &Tracer,
        tt: Option<&TenantToken>,
        limit: usize,
        metric_name: &[u8],
    ) -> Result<Vec<Arc<metricsmetadata::Row>>> {
        let rows = self.0.metrics_metadata(&ctx.into(), qt, tt.copied(), DENY_PARTIAL_RESPONSE, limit, metric_name);
        Ok(wrap(rows)?.0)
    }
}
