//! Read-only indexes created before per-partition indexes were introduced.
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use esm_fs::fs;
use esm_runtime::{clock, fatalf, infof, panicf};

use super::index_db::{IndexDb, IndexDbEnv, IndexDbMetrics};
use super::partition::PartitionIndex;
use super::time::{MSEC_PER_DAY, TimeRange};
use crate::tenant::Tenant;

/// A legacy index. It is closed when the last reference is dropped.
pub struct LegacyIndexDb {
    idb: IndexDb,
    /// Whether to delete the index after it is closed.
    must_drop: AtomicBool,
}

impl LegacyIndexDb {
    /// Opens legacy index from the given path.
    ///
    /// The last segment of the path should contain unique hex value, which is used as the index id.
    pub fn must_open(path: &Path, env: Arc<IndexDbEnv>) -> Arc<Self> {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let id = u64::from_str_radix(&name, 16)
            .unwrap_or_else(|e| panicf!("FATAL: cannot parse indexdb path {path:?}: {e}"));
        let tr = TimeRange {
            min_timestamp: 0,
            // Legacy indexDBs can store entries up to now+2d at most, since
            // pre-v1.133.0 versions accepted timestamps up to 2d in the future
            // (timezone shifts) while -futureRetention is not supported by them.
            max_timestamp: clock::now_millis() + 2 * MSEC_PER_DAY,
        };
        let idb = IndexDb::must_open(id, tr, &name, path, env, true);
        Arc::new(Self { idb, must_drop: AtomicBool::new(false) })
    }

    pub fn idb(&self) -> &IndexDb {
        &self.idb
    }

    /// Deletes the index from disk as soon as nobody uses it.
    pub fn schedule_to_drop(&self) {
        self.must_drop.store(true, Ordering::Relaxed);
    }

    /// Closes the index. There must be no other references to it.
    pub fn must_close(self: Arc<Self>) {
        let refs = Arc::strong_count(&self);
        if refs != 1 {
            fatalf!("BUG: {:?} unexpected legacy indexDB refCount: {refs}", self.idb.name());
        }
    }

    /// Adds the metrics of the index to `m`.
    pub fn update_metrics(self: &Arc<Self>, m: &mut IndexDbMetrics) {
        self.idb.update_metrics(m);
        m.index_db_ref_count += Arc::strong_count(self) as u64;
    }
}

impl AsRef<IndexDb> for LegacyIndexDb {
    fn as_ref(&self) -> &IndexDb {
        &self.idb
    }
}

impl Drop for LegacyIndexDb {
    fn drop(&mut self) {
        self.idb.must_close();
        if !self.must_drop.load(Ordering::Relaxed) {
            return;
        }
        let path = self.idb.path();
        infof!("dropping indexDB {path:?}");
        fs::must_remove_dir(path);
        infof!("indexDB {path:?} has been dropped");
    }
}

impl IndexDb {
    /// Returns false if a legacy index contains no entries for `tr` and for later dates.
    pub(super) fn legacy_contains_time_range(&self, tenant: Tenant, tr: TimeRange) -> bool {
        if !self.is_registration_disabled() {
            // The index could register new time series - it is not safe to cache the minimum missing timestamp.
            // This is the case for indexes of partitions.
            return true;
        }

        // At this point, we know it is a legacy index.
        let min_missing = self.legacy_min_missing_timestamps.lock().get(&tenant).copied();
        if min_missing.is_some_and(|min_missing| tr.min_timestamp >= min_missing) {
            // Fast path.
            return false;
        }
        // Slow path.
        //
        // The minimum date in the index isn't checked for performance reasons. This is OK, since requests for data
        // before it aren't encountered too much in practice. The main practical case is skipping the previous index
        // when the requested time range is located above the maximum date stored there.
        let min_date = tr.date_range().0;
        match self.index_search(tenant).has_dates_since(min_date) {
            Ok(true) => return true,
            Ok(false) => {}
            Err(e) => panicf!("FATAL: error when searching for minDate={min_date}: {e:#}"),
        }
        let mut min_missing = self.legacy_min_missing_timestamps.lock();
        let min_missing = min_missing.entry(tenant).or_insert(i64::MAX);
        *min_missing = tr.min_timestamp.min(*min_missing);
        false
    }
}

#[cfg(test)]
mod tests;
