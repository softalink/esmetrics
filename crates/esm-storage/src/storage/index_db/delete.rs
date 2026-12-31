//! Deletion of series.
use std::sync::Arc;

use anyhow::{Result, bail};
use esm_runtime::panicf;
use esm_runtime::querytracer::Tracer;
use esm_util::uint64set::Set;

use super::IndexDb;
use super::filters::{Filters, Span};
use crate::storage::index_key::NS_PREFIX_DELETED_METRIC_ID;
use crate::storage::partition::{CancelCheck, PartitionIndex};
use crate::storage::tag_filters::TagFilters;
use crate::tenant::Tenant;

impl IndexDb {
    /// Marks the series matching `tfss` as deleted and returns their ids.
    pub fn delete_series(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        tfss: &[Arc<TagFilters>],
        max_metrics: usize,
    ) -> Result<Arc<Set>> {
        let qt = Span::new(qt, format_args!("delete series: filters={}, maxMetrics={max_metrics}", Filters(tfss)));
        let metric_ids = self
            .search_metric_ids(ctx, &qt, tfss, self.tr, max_metrics)
            .map_err(|e| self.wrap_error("delete series", e))?;
        self.save_deleted_metric_ids(&metric_ids);
        Ok(metric_ids)
    }

    /// Persists the deleted metric ids by creating a separate entry for each of them in the global index.
    ///
    /// The order of actions is important to exclude the possibility of the inconsistent state when the deleted
    /// ids remain available in caches after unclean shutdown.
    /// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/1347>.
    ///
    /// Only the cache for metric ids by tag filters is reset:
    ///
    /// - The storage-wide caches by metric name and by metric id aren't reset, since a series can be deleted in one
    ///   index but still be used in another one. They must be used only after filtering out deleted metric ids.
    /// - Caches used during data ingestion for deciding whether a metric id needs to be added to the index aren't
    ///   reset, since index records must not be created for deleted metric ids.
    /// - The cache with loop counts is used at the stage when it doesn't matter whether a metric id is deleted or not.
    pub(super) fn save_deleted_metric_ids(&self, metric_ids: &Set) {
        if metric_ids.is_empty() {
            // Nothing to delete
            return;
        }

        self.update_deleted_metric_ids(metric_ids);
        self.tag_filters_to_metric_ids_cache.reset();

        // Store the metric ids as deleted.
        self.add_items(|items| {
            metric_ids.for_each(|part| {
                for metric_id in part {
                    items.buf.push(NS_PREFIX_DELETED_METRIC_ID);
                    items.buf.extend_from_slice(&metric_id.to_be_bytes());
                    items.next();
                }
                true
            });
        });
    }

    /// Atomically adds deleted metric ids to the in-memory set.
    pub(in crate::storage) fn update_deleted_metric_ids(&self, metric_ids: &Set) {
        let _guard = self.deleted_metric_ids_update_lock.lock();
        let mut dmis = (*self.deleted_metric_ids()).clone();
        dmis.union(metric_ids);
        *self.deleted_metric_ids.write() = Arc::new(dmis);
    }

    pub(super) fn must_load_deleted_metric_ids(&self) {
        let dmis = self
            .load_deleted_metric_ids()
            .unwrap_or_else(|e| panicf!("FATAL: cannot load deleted metricIDs for indexDB {:?}: {e:#}", self.name));
        *self.deleted_metric_ids.write() = Arc::new(dmis);
    }

    fn load_deleted_metric_ids(&self) -> Result<Set> {
        // The entries of all the tenants have the same prefix, so any tenant can be used here.
        let mut is = self.index_search(Tenant::default());
        let ts = &mut is.b.ts;
        let mut dmis = Set::default();
        ts.seek(&[NS_PREFIX_DELETED_METRIC_ID]);
        while ts.next_item()? {
            let Some(metric_id) = ts.item().strip_prefix(&[NS_PREFIX_DELETED_METRIC_ID]) else { break };
            let Ok(metric_id) = metric_id.try_into() else {
                bail!("unexpected item len; got {} bytes; want 8 bytes", metric_id.len());
            };
            dmis.add(u64::from_be_bytes(metric_id));
        }
        Ok(dmis)
    }
}
