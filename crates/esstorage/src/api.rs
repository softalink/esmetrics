//! [`VMStorage`] as the APIs served to `vminsert` and `vmselect`.
use std::sync::Arc;

use anyhow::Result;
use esm_rpc::esinsertapi;
use esm_rpc::esselectapi::{self, Context};
use esm_runtime::querytracer::Tracer;
use esm_storage::storage::index_db::TsdbStatus;
use esm_storage::storage::metricnamestats::StatsResult;
use esm_storage::storage::time::TimeRange;
use esm_storage::storage::{MetricRow, MetricRowRef, SearchQuery, TenantToken, metricsmetadata};
use esm_storage::tenant::Tenant;

use crate::esstorage::{BlockIterator, VMStorage};

impl esinsertapi::Api for VMStorage {
    fn write_rows(&self, rows: &[MetricRowRef<'_>]) -> Result<()> {
        Ok(VMStorage::write_rows(self, rows)?)
    }

    fn write_metadata(&self, rows: &[metricsmetadata::Row]) -> Result<()> {
        Ok(VMStorage::write_metadata(self, rows)?)
    }

    fn is_read_only(&self) -> bool {
        VMStorage::is_read_only(self)
    }
}

/// The API for `vmselect`.
pub struct VmselectApi(pub Arc<VMStorage>);

fn to_tenant(tt: Option<&TenantToken>) -> Option<Tenant> {
    tt.map(|tt| Tenant::from(*tt))
}

impl esselectapi::BlockIterator for BlockIterator<'_> {
    fn next_block(&mut self, ctx: &Context, dst: &mut Vec<u8>) -> Result<bool> {
        BlockIterator::next_block(self, &|| ctx.check(), dst)
    }
}

impl esselectapi::Api for VmselectApi {
    fn init_search<'a>(
        &'a self,
        ctx: &Context,
        qt: &Tracer,
        sq: &SearchQuery,
    ) -> Result<Box<dyn esselectapi::BlockIterator + 'a>> {
        Ok(Box::new(self.0.init_search(&|| ctx.check(), qt, sq)?))
    }

    fn search_metric_names(&self, ctx: &Context, qt: &Tracer, sq: &SearchQuery) -> Result<Vec<Vec<u8>>> {
        self.0.search_metric_names(&|| ctx.check(), qt, sq)
    }

    fn label_values(
        &self,
        ctx: &Context,
        qt: &Tracer,
        sq: &SearchQuery,
        label_name: &[u8],
        max_label_values: usize,
    ) -> Result<Vec<Vec<u8>>> {
        self.0.label_values(&|| ctx.check(), qt, sq, label_name, max_label_values)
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
        let tenant = Tenant { account_id, project_id };
        self.0.tag_value_suffixes(&|| ctx.check(), qt, tenant, tr, tag_key, tag_value_prefix, delimiter, max_suffixes)
    }

    fn label_names(
        &self,
        ctx: &Context,
        qt: &Tracer,
        sq: &SearchQuery,
        max_label_names: usize,
    ) -> Result<Vec<Vec<u8>>> {
        self.0.label_names(&|| ctx.check(), qt, sq, max_label_names)
    }

    fn series_count(&self, ctx: &Context, _qt: &Tracer, account_id: u32, project_id: u32) -> Result<u64> {
        self.0.series_count(&|| ctx.check(), Tenant { account_id, project_id })
    }

    fn tsdb_status(
        &self,
        ctx: &Context,
        qt: &Tracer,
        sq: &SearchQuery,
        focus_label: &[u8],
        top_n: usize,
    ) -> Result<TsdbStatus> {
        self.0.tsdb_status(&|| ctx.check(), qt, sq, focus_label, top_n)
    }

    fn delete_series(&self, ctx: &Context, qt: &Tracer, sq: &SearchQuery) -> Result<usize> {
        self.0.delete_series(&|| ctx.check(), qt, sq)
    }

    fn register_metric_names(&self, _ctx: &Context, qt: &Tracer, mrs: &[MetricRow]) -> Result<()> {
        self.0.register_metric_names(qt, mrs);
        Ok(())
    }

    fn tenants(&self, ctx: &Context, qt: &Tracer, tr: TimeRange) -> Result<Vec<String>> {
        let _wg = self.0.enter();
        let tenants = self.0.s.search_tenants(&|| ctx.check(), qt, tr)?;
        Ok(tenants.iter().map(|t| format!("{}:{}", t.account_id, t.project_id)).collect())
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
        Ok(self.0.metric_names_usage_stats(to_tenant(tt), limit, u64::try_from(le).ok(), match_pattern))
    }

    fn reset_metric_names_usage_stats(&self, _qt: &Tracer) -> Result<()> {
        self.0.reset_metric_names_usage_stats();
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
        Ok(self.0.metadata_records(qt, to_tenant(tt), limit, metric_name))
    }
}
