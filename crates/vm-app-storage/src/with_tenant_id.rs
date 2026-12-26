//! `vmstorage_with_tenant_id.go`: the storage as served to a cluster `vmselect`.
use std::sync::Arc;

use anyhow::Result;
use vm_runtime::fatalf;
use vm_runtime::querytracer::Tracer;
use vm_storage::storage::index_db::TsdbStatus;
use vm_storage::storage::metricnamestats::StatsResult;
use vm_storage::storage::metricsmetadata;
use vm_storage::storage::partition::CancelCheck;
use vm_storage::storage::time::TimeRange;
use vm_storage::storage::{MetricRow, SearchQuery, TenantToken};

use crate::flags::{ACCOUNT_ID, PROJECT_ID};
use crate::vmstorage::{BlockIterator, VMStorage};

/// A wrapper of [`VMStorage`] for requests with a tenant, which must be `-accountID:-projectID`.
///
/// Requests for other tenants give empty results. Metric names and blocks in the results carry
/// the tenant, as in the cluster.
#[derive(Clone)]
pub struct VMStorageWithTenantID {
    vms: Arc<VMStorage>,
    tenant: TenantToken,
}

impl VMStorageWithTenantID {
    /// Wraps `vms` with the tenant from the flags.
    pub fn new(vms: Arc<VMStorage>) -> Self {
        let to_u32 = |name: &str, id: u64| {
            u32::try_from(id)
                .unwrap_or_else(|_| fatalf!("-{} must be in the range [0, {}], got {}", name, u32::MAX, id))
        };
        let account_id = to_u32("accountID", *ACCOUNT_ID.get());
        let project_id = to_u32("projectID", *PROJECT_ID.get());
        Self { vms, tenant: TenantToken { account_id, project_id } }
    }

    fn has_valid_tenant_id(&self, sq: &SearchQuery) -> bool {
        sq.is_multi_tenant || self.is_valid_tenant_id(sq.account_id, sq.project_id)
    }

    /// `None` is a multitenant request.
    fn is_valid_tenant_token(&self, tt: Option<&TenantToken>) -> bool {
        tt.is_none_or(|tt| *tt == self.tenant)
    }

    fn is_valid_tenant_id(&self, account_id: u32, project_id: u32) -> bool {
        self.tenant == TenantToken { account_id, project_id }
    }

    pub fn init_search(&self, ctx: CancelCheck<'_>, qt: &Tracer, sq: &SearchQuery) -> Result<BlockIterator<'_>> {
        if !self.has_valid_tenant_id(sq) {
            return Ok(BlockIterator::empty());
        }
        let mut bi = self.vms.init_search(ctx, qt, sq)?;
        bi.set_tenant(self.tenant);
        Ok(bi)
    }

    pub fn search_metric_names(&self, ctx: CancelCheck<'_>, qt: &Tracer, sq: &SearchQuery) -> Result<Vec<Vec<u8>>> {
        if !self.has_valid_tenant_id(sq) {
            return Ok(Vec::new());
        }
        let mut names = self.vms.search_metric_names(ctx, qt, sq)?;
        let mut tenant = Vec::with_capacity(8);
        self.tenant.marshal(&mut tenant);
        for name in &mut names {
            name.splice(0..0, tenant.iter().copied());
        }
        Ok(names)
    }

    pub fn label_values(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        sq: &SearchQuery,
        label_name: &[u8],
        max_label_values: usize,
    ) -> Result<Vec<Vec<u8>>> {
        if !self.has_valid_tenant_id(sq) {
            return Ok(Vec::new());
        }
        self.vms.label_values(ctx, qt, sq, label_name, max_label_values)
    }

    #[expect(clippy::too_many_arguments, reason = "the same arguments as in Go")]
    pub fn tag_value_suffixes(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        account_id: u32,
        project_id: u32,
        tr: TimeRange,
        tag_key: &[u8],
        tag_value_prefix: &[u8],
        delimiter: u8,
        max_suffixes: usize,
    ) -> Result<Vec<Vec<u8>>> {
        if !self.is_valid_tenant_id(account_id, project_id) {
            return Ok(Vec::new());
        }
        self.vms.tag_value_suffixes(ctx, qt, tr, tag_key, tag_value_prefix, delimiter, max_suffixes)
    }

    pub fn label_names(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        sq: &SearchQuery,
        max_label_names: usize,
    ) -> Result<Vec<Vec<u8>>> {
        if !self.has_valid_tenant_id(sq) {
            return Ok(Vec::new());
        }
        self.vms.label_names(ctx, qt, sq, max_label_names)
    }

    /// The count may be inflated, see Go's `SeriesCount`.
    pub fn series_count(&self, ctx: CancelCheck<'_>, account_id: u32, project_id: u32) -> Result<u64> {
        if !self.is_valid_tenant_id(account_id, project_id) {
            return Ok(0);
        }
        self.vms.series_count(ctx)
    }

    pub fn tenants(&self, _tr: TimeRange) -> Vec<String> {
        vec![format!("{}:{}", self.tenant.account_id, self.tenant.project_id)]
    }

    pub fn tsdb_status(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        sq: &SearchQuery,
        focus_label: &[u8],
        top_n: usize,
    ) -> Result<TsdbStatus> {
        if !self.has_valid_tenant_id(sq) {
            return Ok(TsdbStatus::default());
        }
        self.vms.tsdb_status(ctx, qt, sq, focus_label, top_n)
    }

    pub fn delete_series(&self, ctx: CancelCheck<'_>, qt: &Tracer, sq: &SearchQuery) -> Result<usize> {
        if !self.has_valid_tenant_id(sq) {
            return Ok(0);
        }
        self.vms.delete_series(ctx, qt, sq)
    }

    pub fn register_metric_names(&self, qt: &Tracer, mrs: &[MetricRow]) {
        self.vms.register_metric_names(qt, mrs);
    }

    pub fn metric_names_usage_stats(
        &self,
        tt: Option<&TenantToken>,
        limit: usize,
        le: Option<u64>,
        match_pattern: &str,
    ) -> StatsResult {
        if !self.is_valid_tenant_token(tt) {
            return StatsResult::default();
        }
        self.vms.metric_names_usage_stats(limit, le, match_pattern)
    }

    pub fn reset_metric_names_usage_stats(&self) {
        self.vms.reset_metric_names_usage_stats();
    }

    pub fn metadata_records(
        &self,
        qt: &Tracer,
        tt: Option<&TenantToken>,
        limit: usize,
        metric_name: &[u8],
    ) -> Vec<Arc<metricsmetadata::Row>> {
        if !self.is_valid_tenant_token(tt) {
            return Vec::new();
        }
        self.vms.metadata_records(qt, limit, metric_name)
    }
}
