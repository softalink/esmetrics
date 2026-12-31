//! Search for metric names by metric ids in multiple indexes.
use std::sync::Arc;

use super::index_db::{IndexDb, IndexDbEnv};
use crate::tenant::Tenant;

/// Searches for the metric name of a metric id in indexes of partitions and in legacy indexes.
///
/// Most of the searches in the index are performed only once per API call, while the name of a metric is searched for
/// many times per API call, for example, for each block of data. That's why this type holds the snapshot of indexes.
/// This guarantees that they aren't rotated in the middle of the API call, and avoids the overhead on
/// obtaining the snapshot on every search.
pub struct MetricNameSearch<I> {
    env: Arc<IndexDbEnv>,
    /// References to the indexes in the order of searching.
    idbs: Vec<I>,
    use_sparse_cache: bool,
}

impl<I: AsRef<IndexDb>> MetricNameSearch<I> {
    /// `idbs` must contain the indexes of partitions for the needed time range, then the current legacy index
    /// and then the previous legacy index. The references must keep the indexes open.
    ///
    /// If `use_sparse_cache` isn't set, then the found names are cached.
    pub fn new(env: Arc<IndexDbEnv>, idbs: Vec<I>, use_sparse_cache: bool) -> Self {
        Self { env, idbs, use_sparse_cache }
    }

    /// Appends the marshaled name for the given `metric_id` to `dst`. Returns false if it is missing.
    ///
    /// The metric id isn't deleted if the name is missing, because it is not known which index it belongs to.
    /// See [`IndexDb::search_metric_names`] and [`IndexDb::search_tsids`] for cases when this does happen.
    pub fn search(&self, dst: &mut Vec<u8>, tenant: Tenant, date: u64, metric_id: u64) -> bool {
        if !self.use_sparse_cache && self.env.get_metric_name_by_metric_id_from_cache(dst, metric_id) {
            return true;
        }
        let n = dst.len();
        // There is a single index most of the time, since a typical time range fits within a single month.
        let is_found = self
            .idbs
            .iter()
            .any(|idb| idb.as_ref().search_metric_name(dst, tenant, date, metric_id, self.use_sparse_cache));
        if is_found && !self.use_sparse_cache {
            self.env.put_metric_name_by_metric_id_to_cache(metric_id, &dst[n..]);
        }
        is_found
    }
}

#[cfg(test)]
mod tests;
