//! Snapshots of a table.
use std::path::PathBuf;

use anyhow::Result;
use esm_fs::fs;
use esm_runtime::{clock, errorf, infof};

use super::Table;
use crate::storage::filenames::SNAPSHOTS_DIRNAME;
use crate::storage::partition::CancelCheck;

impl Table {
    /// The directories for the given snapshot of small parts, big parts and indexes.
    fn snapshot_dirs(&self, snapshot_name: &str) -> [PathBuf; 3] {
        [&self.small_partitions_path, &self.big_partitions_path, &self.index_db_path]
            .map(|path| path.join(SNAPSHOTS_DIRNAME).join(snapshot_name))
    }

    /// Creates a snapshot and returns the paths to small parts, big parts and indexes.
    pub(in crate::storage) fn create_snapshot(
        &self,
        check_canceled: CancelCheck<'_>,
        snapshot_name: &str,
    ) -> Result<[PathBuf; 3]> {
        infof!("creating table snapshot of {:?}...", self.path);
        let start_time = clock::monotonic_nanos();
        let dst_dirs = self.snapshot_dirs(snapshot_name);
        for dir in &dst_dirs {
            fs::must_mkdir_fail_if_exist(dir);
        }

        let result = self.get_all_partitions().iter().try_for_each(|ptw| {
            check_canceled()?;
            let [small, big, index_db] = dst_dirs.each_ref().map(|dir| dir.join(ptw.pt.name()));
            ptw.pt.create_snapshot_at(check_canceled, &small, &big, &index_db)
        });
        let elapsed_secs = (clock::monotonic_nanos() - start_time) as f64 / 1e9;
        let [small, big, index_db] = &dst_dirs;
        if let Err(e) = result {
            errorf!(
                "creating table snapshot for {:?} at ({:?}, {:?}, {:?}) failed after {:.3} seconds: {:#}",
                self.path,
                small,
                big,
                index_db,
                elapsed_secs,
                e
            );
            return Err(e);
        }

        for dir in &dst_dirs {
            fs::must_sync_path_and_parent_dir(dir);
        }
        infof!(
            "created table snapshot for {:?} at ({:?}, {:?}, {:?}) in {:.3} seconds",
            self.path,
            small,
            big,
            index_db,
            elapsed_secs
        );
        Ok(dst_dirs)
    }

    pub(in crate::storage) fn must_delete_snapshot(&self, snapshot_name: &str) {
        for dir in self.snapshot_dirs(snapshot_name) {
            fs::must_remove_dir(dir);
        }
    }
}
