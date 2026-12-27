//! Indexes which existed before the introduction of per-partition indexes.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use anyhow::Result;
use vm_fs::fs;
use vm_runtime::infof;
use vm_runtime::querytracer::Tracer;
use vm_util::uint64set::Set;

use super::Storage;
use crate::storage::filenames::{INDEXDB_DIRNAME, SNAPSHOTS_DIRNAME};
use crate::storage::index_db::{IndexDb, IndexDbEnv, TsdbStatus};
use crate::storage::index_db_legacy::LegacyIndexDb;
use crate::storage::partition::{CancelCheck, PartitionIndex};
use crate::storage::table::Table;
use crate::storage::tag_filters::TagFilters;
use crate::tenant::Tenant;

static RETENTION_TIMEZONE_OFFSET_SECS: AtomicI64 = AtomicI64::new(0);

/// Sets the offset in seconds, which is used for calculating the time for rotation of legacy indexes.
///
/// See <https://github.com/VictoriaMetrics/VictoriaMetrics/pull/2574>
pub fn legacy_set_retention_timezone_offset(offset_secs: i64) {
    RETENTION_TIMEZONE_OFFSET_SECS.store(offset_secs, Ordering::Relaxed);
}

/// References to the open legacy indexes.
#[derive(Clone, Default)]
pub struct LegacyIndexDbs {
    prev: Option<Arc<LegacyIndexDb>>,
    curr: Option<Arc<LegacyIndexDb>>,
}

impl LegacyIndexDbs {
    /// Opens the indexes at `path` if there are any.
    pub(super) fn must_open(path: &Path, env: &Arc<IndexDbEnv>) -> Self {
        let paths = must_find_latest_index_dbs(path);
        // Open the current one first as in Go.
        let open = |i: usize| paths.get(i).map(|path| LegacyIndexDb::must_open(path, Arc::clone(env)));
        let curr = open(1);
        Self { prev: open(0), curr }
    }

    pub fn prev(&self) -> Option<&IndexDb> {
        self.prev.as_ref().map(|db| db.idb())
    }

    pub fn curr(&self) -> Option<&IndexDb> {
        self.curr.as_ref().map(|db| db.idb())
    }

    /// Returns the previous and the current index.
    pub(super) fn refs(&self) -> impl Iterator<Item = &Arc<LegacyIndexDb>> {
        self.prev.iter().chain(&self.curr)
    }

    /// Returns the previous and the current index.
    pub(super) fn iter(&self) -> impl Iterator<Item = &IndexDb> {
        self.refs().map(|db| db.idb())
    }

    pub(super) fn is_empty(&self) -> bool {
        self.prev.is_none() && self.curr.is_none()
    }

    pub(super) fn must_close(self) {
        self.prev.into_iter().chain(self.curr).for_each(LegacyIndexDb::must_close);
    }

    /// Adds deleted metric ids to every index of `tb`, since partitions contain samples of the deleted series.
    ///
    /// Also adds deleted metric ids from the current index to the previous one, because the previous one may contain
    /// the same series, which weren't marked as deleted there.
    pub(super) fn propagate_deleted_metric_ids(&self, tb: &Table) {
        let mut metric_ids = Set::default();
        self.iter().for_each(|idb| metric_ids.union(&idb.deleted_metric_ids()));
        if metric_ids.is_empty() {
            return;
        }
        if let Some(prev) = self.prev() {
            prev.update_deleted_metric_ids(&metric_ids);
        }
        for ptw in tb.get_all_partitions() {
            ptw.idb().update_deleted_metric_ids(&metric_ids);
        }
    }
}

/// Returns paths to the previous and the current index. Other indexes are removed.
fn must_find_latest_index_dbs(path: &Path) -> Vec<PathBuf> {
    if !fs::is_path_exist(path) {
        return Vec::new();
    }
    let is_index_name = |name: &str| name.len() == 16 && name.bytes().all(|c| matches!(c, b'0'..=b'9' | b'A'..=b'F'));
    let mut names = Vec::new();
    for entry in fs::must_read_dir(path) {
        if !fs::is_dir_or_symlink(&entry) {
            continue;
        }
        let Some(name) = entry.file_name().into_string().ok().filter(|name| is_index_name(name)) else { continue };
        if fs::is_partially_removed_dir(entry.path()) {
            // Finish the removal of partially deleted directory, which can occur
            // when the directory was removed during unclean shutdown.
            fs::must_remove_dir(entry.path());
            continue;
        }
        names.push(name);
    }
    names.sort_unstable();

    let remove = |kind: &str, name: &str| {
        let path_to_remove = path.join(name);
        infof!("removing {} indexdb dir {:?}...", kind, path_to_remove);
        fs::must_remove_dir(&path_to_remove);
        infof!("removed {} indexdb dir {:?}", kind, path_to_remove);
        fs::must_sync_path(path);
    };
    // Remove all the indexes except the last three ones.
    let obsolete = names.len().saturating_sub(3);
    names.drain(..obsolete).for_each(|name| remove("obsolete", &name));
    if names.len() == 3 {
        // Also remove the next index.
        names.drain(2..).for_each(|name| remove("next", &name));
    }
    names.iter().map(|name| path.join(name)).collect()
}

/// Returns the time of the next rotation of indexes.
pub(super) fn next_retention_deadline_secs(at_secs: i64, retention_secs: i64) -> i64 {
    next_retention_deadline_secs_with_offset(
        at_secs,
        retention_secs,
        RETENTION_TIMEZONE_OFFSET_SECS.load(Ordering::Relaxed),
    )
}

fn next_retention_deadline_secs_with_offset(at_secs: i64, retention_secs: i64, mut offset_secs: i64) -> i64 {
    const SECS_PER_DAY: i64 = 24 * 3600;
    // Round retention to days. This guarantees that per-day inverted index works as expected
    let retention_secs = (retention_secs + SECS_PER_DAY - 1) / SECS_PER_DAY * SECS_PER_DAY;

    // Schedule the deadline to +4 hours from the next retention period start
    // because of historical reasons - see https://github.com/VictoriaMetrics/VictoriaMetrics/issues/248
    offset_secs -= 4 * 3600;

    // Make sure that offset_secs doesn't exceed retention_secs
    offset_secs %= retention_secs;

    // Align the deadline to multiples of retention_secs. This makes the deadline independent of at_secs.
    (at_secs + offset_secs + retention_secs - 1) / retention_secs * retention_secs - offset_secs
}

impl Storage {
    /// Returns references to legacy indexes, which protect them from closing.
    #[doc(hidden)]
    pub fn legacy_index_dbs(&self) -> LegacyIndexDbs {
        self.legacy_index_dbs.read().clone()
    }

    /// Drops the previous legacy index and makes the current one the previous one.
    #[doc(hidden)]
    pub fn legacy_must_rotate_index_db(&self, current_time_secs: i64) {
        let mut dbs = self.legacy_index_dbs.write();
        let curr = dbs.curr.take();
        let Some(prev) = std::mem::replace(&mut dbs.prev, curr) else { return };
        drop(dbs);
        prev.schedule_to_drop();
        // It is dropped here unless it is in use.
        drop(prev);
        self.legacy_next_rotation_timestamp.store(current_time_secs + self.retention_msecs / 1000, Ordering::Relaxed);
    }

    pub(super) fn legacy_create_snapshot(
        &self,
        check_canceled: CancelCheck<'_>,
        snapshot_name: &str,
        dst_dir: &Path,
    ) -> Result<()> {
        let dbs = self.legacy_index_dbs();
        if dbs.is_empty() {
            return Ok(());
        }
        let snapshot_path = self.path.join(INDEXDB_DIRNAME).join(SNAPSHOTS_DIRNAME).join(snapshot_name);
        for idb in dbs.iter() {
            idb.table().legacy_create_snapshot_at(snapshot_path.join(idb.name()), check_canceled)?;
        }
        fs::must_symlink_relative(&snapshot_path, dst_dir.join(INDEXDB_DIRNAME));
        Ok(())
    }

    /// Deletes the matching series from legacy indexes and returns their metric ids.
    pub(super) fn legacy_delete_series(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        tfss: &[Arc<TagFilters>],
        max_metrics: usize,
    ) -> Result<Set> {
        let dbs = self.legacy_index_dbs();
        let mut all = Set::default();
        for (idb, name) in [(dbs.prev(), "previous"), (dbs.curr(), "current")] {
            let Some(idb) = idb else { continue };
            qt.printf(format_args!("start deleting from {name} legacy indexDB"));
            let dmis = idb.delete_series(ctx, qt, tfss, max_metrics)?;
            qt.printf(format_args!("deleted {} metricIDs from {name} legacy indexDB", dmis.len()));
            all.union(&dmis);
        }
        Ok(all)
    }

    /// Returns the status from the first legacy index with entries for the given date.
    #[expect(clippy::too_many_arguments, reason = "the same arguments as in Go")]
    pub(super) fn legacy_get_tsdb_status(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        tenant: Tenant,
        tfss: &[Arc<TagFilters>],
        date: u64,
        focus_label: &[u8],
        top_n: usize,
        max_metrics: usize,
    ) -> Result<TsdbStatus> {
        let dbs = self.legacy_index_dbs();
        for (idb, kind) in [(dbs.curr(), "current"), (dbs.prev(), "previous")] {
            let Some(idb) = idb else { continue };
            let name = idb.name();
            qt.printf(format_args!("collect TSDB status in {kind} legacy indexDB {name}"));
            let status = idb.get_tsdb_status(ctx, qt, tenant, tfss, date, focus_label, top_n, max_metrics)?;
            if status.has_entries() {
                qt.printf(format_args!("collected TSDB status in {kind} legacy indexDB {name}"));
                return Ok(status);
            }
            qt.printf(format_args!("TSDB status was not found in {kind} legacy indexDB {name}"));
        }
        Ok(TsdbStatus::default())
    }
}

#[cfg(test)]
pub(super) mod tests;
