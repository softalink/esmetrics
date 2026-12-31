//! The storage as an [`Api`], and the server which `esm_app_storage::init` starts for
//! `-vmselectAddr`.
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use esm_app_storage::{StartVmselectServer, TenantBlockIterator, VMStorageWithTenantID, VmselectServerOptions};
use esm_runtime::querytracer::Tracer;
use esm_storage::storage::index_db::TsdbStatus;
use esm_storage::storage::metricnamestats::StatsResult;
use esm_storage::storage::metricsmetadata;
use esm_storage::storage::time::TimeRange;
use esm_storage::storage::{MetricRow, SearchQuery, TenantToken};

use crate::esselectapi::{Api, BlockIterator, Context, Limits, Server};

impl BlockIterator for TenantBlockIterator<'_> {
    fn next_block(&mut self, ctx: &Context, dst: &mut Vec<u8>) -> Result<bool> {
        TenantBlockIterator::next_block(self, &|| ctx.check(), dst)
    }
}

impl Api for VMStorageWithTenantID {
    fn init_search<'a>(&'a self, ctx: &Context, qt: &Tracer, sq: &SearchQuery) -> Result<Box<dyn BlockIterator + 'a>> {
        Ok(Box::new(VMStorageWithTenantID::init_search(self, &|| ctx.check(), qt, sq)?))
    }

    fn search_metric_names(&self, ctx: &Context, qt: &Tracer, sq: &SearchQuery) -> Result<Vec<Vec<u8>>> {
        VMStorageWithTenantID::search_metric_names(self, &|| ctx.check(), qt, sq)
    }

    fn label_values(
        &self,
        ctx: &Context,
        qt: &Tracer,
        sq: &SearchQuery,
        label_name: &[u8],
        max_label_values: usize,
    ) -> Result<Vec<Vec<u8>>> {
        VMStorageWithTenantID::label_values(self, &|| ctx.check(), qt, sq, label_name, max_label_values)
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
        VMStorageWithTenantID::tag_value_suffixes(
            self,
            &|| ctx.check(),
            qt,
            account_id,
            project_id,
            tr,
            tag_key,
            tag_value_prefix,
            delimiter,
            max_suffixes,
        )
    }

    fn label_names(
        &self,
        ctx: &Context,
        qt: &Tracer,
        sq: &SearchQuery,
        max_label_names: usize,
    ) -> Result<Vec<Vec<u8>>> {
        VMStorageWithTenantID::label_names(self, &|| ctx.check(), qt, sq, max_label_names)
    }

    fn series_count(&self, ctx: &Context, _qt: &Tracer, account_id: u32, project_id: u32) -> Result<u64> {
        VMStorageWithTenantID::series_count(self, &|| ctx.check(), account_id, project_id)
    }

    fn tsdb_status(
        &self,
        ctx: &Context,
        qt: &Tracer,
        sq: &SearchQuery,
        focus_label: &[u8],
        top_n: usize,
    ) -> Result<TsdbStatus> {
        VMStorageWithTenantID::tsdb_status(self, &|| ctx.check(), qt, sq, focus_label, top_n)
    }

    fn delete_series(&self, ctx: &Context, qt: &Tracer, sq: &SearchQuery) -> Result<usize> {
        VMStorageWithTenantID::delete_series(self, &|| ctx.check(), qt, sq)
    }

    fn register_metric_names(&self, _ctx: &Context, qt: &Tracer, mrs: &[MetricRow]) -> Result<()> {
        VMStorageWithTenantID::register_metric_names(self, qt, mrs);
        Ok(())
    }

    fn tenants(&self, _ctx: &Context, _qt: &Tracer, tr: TimeRange) -> Result<Vec<String>> {
        Ok(VMStorageWithTenantID::tenants(self, tr))
    }

    fn metric_names_usage_stats(
        &self,
        _ctx: &Context,
        _qt: &Tracer,
        tt: Option<&TenantToken>,
        limit: usize,
        le: i64,
        match_pattern: &str,
    ) -> Result<StatsResult> {
        let le = u64::try_from(le).ok();
        Ok(VMStorageWithTenantID::metric_names_usage_stats(self, tt, limit, le, match_pattern))
    }

    fn reset_metric_names_usage_stats(&self, _qt: &Tracer) -> Result<()> {
        VMStorageWithTenantID::reset_metric_names_usage_stats(self);
        Ok(())
    }

    fn metadata_records(
        &self,
        _ctx: &Context,
        qt: &Tracer,
        tt: Option<&TenantToken>,
        limit: usize,
        metric_name: &[u8],
    ) -> Result<Vec<Arc<metricsmetadata::Row>>> {
        Ok(VMStorageWithTenantID::metadata_records(self, qt, tt, limit, metric_name))
    }
}

/// The server starter for `esm_app_storage::InitOptions`, with the limits of
/// `-search.maxConcurrentRequests` and `-search.maxQueueDuration`.
pub fn start_vmselect_server(max_concurrent_requests: usize, max_queue_duration: Duration) -> StartVmselectServer {
    Box::new(move |opts: VmselectServerOptions| {
        let limits = Limits {
            max_concurrent_requests,
            max_concurrent_requests_flag_name: "search.maxConcurrentRequests",
            max_queue_duration,
            max_queue_duration_flag_name: "search.maxQueueDuration",
        };
        let server = Server::new(&opts.addr, Box::new(opts.api), limits, opts.disable_response_compression)?;
        Ok(Box::new(move || server.must_stop()) as Box<dyn FnOnce() + Send>)
    })
}
