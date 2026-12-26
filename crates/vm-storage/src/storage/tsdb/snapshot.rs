//! Snapshots of a storage.
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
use vm_fs::fs;
use vm_runtime::{clock, errorf, infof, panicf};

use super::Storage;
use crate::snapshotutil;
use crate::storage::filenames::{
    BIG_DIRNAME, DATA_DIRNAME, INDEXDB_DIRNAME, METADATA_DIRNAME, SMALL_DIRNAME, SNAPSHOTS_DIRNAME,
};
use crate::storage::partition::CancelCheck;

fn elapsed_secs(start_time: i64) -> f64 {
    (clock::monotonic_nanos() - start_time) as f64 / 1e9
}

impl Storage {
    /// Creates a snapshot and returns its name.
    ///
    /// If `check_canceled` returns an error, then the partial snapshot is removed and the error is returned.
    pub fn create_snapshot(&self, check_canceled: CancelCheck<'_>) -> Result<String> {
        infof!("creating Storage snapshot for {:?}...", self.path);
        let start_time = clock::monotonic_nanos();
        let _guard = self.snapshot_lock.lock();

        let snapshot_name = snapshotutil::new_name();
        let dst_dir = self.path.join(SNAPSHOTS_DIRNAME).join(&snapshot_name);
        fs::must_mkdir_fail_if_exist(&dst_dir);
        if let Err(e) = self.create_snapshot_at(check_canceled, &snapshot_name, &dst_dir) {
            errorf!(
                "creating Storage snapshot for {:?} at {:?} failed after {:.3} seconds: {:#}",
                self.path,
                dst_dir,
                elapsed_secs(start_time),
                e
            );
            if let Err(e) = self.delete_snapshot(&snapshot_name) {
                errorf!("cannot delete snapshot {:?}: {:#}", snapshot_name, e);
            }
            return Err(e);
        }
        infof!(
            "created Storage snapshot for {:?} at {:?} in {:.3} seconds",
            self.path,
            dst_dir,
            elapsed_secs(start_time)
        );
        Ok(snapshot_name)
    }

    fn create_snapshot_at(&self, check_canceled: CancelCheck<'_>, snapshot_name: &str, dst_dir: &Path) -> Result<()> {
        let src_dirs = self.tb.create_snapshot(check_canceled, snapshot_name)?;

        let dst_data_dir = dst_dir.join(DATA_DIRNAME);
        fs::must_mkdir_fail_if_exist(&dst_data_dir);
        for (src_dir, name) in src_dirs.iter().zip([SMALL_DIRNAME, BIG_DIRNAME, INDEXDB_DIRNAME]) {
            fs::must_symlink_relative(src_dir, dst_data_dir.join(name));
        }
        fs::must_sync_path(&dst_data_dir);

        fs::must_copy_directory(self.path.join(METADATA_DIRNAME), dst_dir.join(METADATA_DIRNAME));
        self.legacy_create_snapshot(check_canceled, snapshot_name, dst_dir)?;
        fs::must_sync_path_and_parent_dir(dst_dir);
        Ok(())
    }

    /// Returns the sorted list of existing snapshots.
    pub fn must_list_snapshots(&self) -> Vec<String> {
        let entries = fs::must_read_dir(self.path.join(SNAPSHOTS_DIRNAME));
        let names = entries.into_iter().filter_map(|entry| entry.file_name().into_string().ok());
        let mut names: Vec<_> = names.filter(|name| snapshotutil::validate(name).is_ok()).collect();
        names.sort_unstable();
        names
    }

    /// Deletes the given snapshot.
    pub fn delete_snapshot(&self, snapshot_name: &str) -> Result<()> {
        snapshotutil::validate(snapshot_name).with_context(|| format!("invalid snapshotName {snapshot_name:?}"))?;
        let snapshot_path = self.path.join(SNAPSHOTS_DIRNAME).join(snapshot_name);

        infof!("deleting snapshot {:?}...", snapshot_path);
        let start_time = clock::monotonic_nanos();
        self.tb.must_delete_snapshot(snapshot_name);
        fs::must_remove_dir(self.path.join(INDEXDB_DIRNAME).join(SNAPSHOTS_DIRNAME).join(snapshot_name));
        fs::must_remove_dir(&snapshot_path);
        infof!("deleted snapshot {:?} in {:.3} seconds", snapshot_path, elapsed_secs(start_time));
        Ok(())
    }

    /// Deletes snapshots older than `max_age`.
    pub fn must_delete_stale_snapshots(&self, max_age: Duration) {
        let max_age = i64::try_from(max_age.as_nanos()).unwrap_or(i64::MAX);
        let expire_deadline = clock::now_nanos().saturating_sub(max_age);
        for name in self.must_list_snapshots() {
            // Only valid names are listed.
            let created_at = snapshotutil::time(&name)
                .unwrap_or_else(|e| panicf!("BUG: cannot parse snapshot date from {name:?}: {e:#}"));
            if created_at * 1_000_000_000 < expire_deadline
                && let Err(e) = self.delete_snapshot(&name)
            {
                panicf!("BUG: cannot delete snapshot {name:?}: {e:#}");
            }
        }
    }
}
