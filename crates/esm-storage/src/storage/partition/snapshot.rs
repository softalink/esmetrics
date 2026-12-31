//! Snapshots of a partition.
use std::path::Path;
use std::sync::Arc;

use anyhow::Result;
use esm_fs::fs;
use esm_runtime::{clock, errorf, infof};

use super::{CancelCheck, PartWrappers, Partition, PartitionIndex, must_write_part_names};
use crate::storage::filenames::APPLIED_RETENTION_FILENAME;

impl<I: PartitionIndex> Partition<I> {
    /// Creates a snapshot of the partition in the given directories, which mustn't exist.
    ///
    /// The snapshot is created using hard links, so it is usually created very quickly.
    pub fn create_snapshot_at(
        self: &Arc<Self>,
        check_canceled: CancelCheck<'_>,
        small_path: &Path,
        big_path: &Path,
        index_db_path: &Path,
    ) -> Result<()> {
        infof!(
            "creating partition snapshot of {:?}, {:?}, and {:?}...",
            self.small_parts_path,
            self.big_parts_path,
            self.index_db_parts_path
        );
        let start_time = clock::monotonic_nanos();
        let elapsed_secs = || (clock::monotonic_nanos() - start_time) as f64 / 1e9;
        let log_error = |src: &Path, dst: &Path, e: &anyhow::Error| {
            errorf!(
                "creating partition snapshot of {:?} at {:?} failed after {:.3} seconds: {:#}",
                src,
                dst,
                elapsed_secs(),
                e
            );
        };

        // Flush inmemory data to disk.
        self.flush_inmemory_rows_to_files();

        // The references protect the parts from deletion by concurrent merges.
        let parts = self.parts.lock();
        let (small, big) = (parts.small.clone(), parts.big.clone());
        drop(parts);

        fs::must_mkdir_fail_if_exist(small_path);
        fs::must_mkdir_fail_if_exist(big_path);

        // Create a file with part names at small_path
        must_write_part_names(&small, &big, small_path);

        for (src, dst, pws) in [(&self.small_parts_path, small_path, &small), (&self.big_parts_path, big_path, &big)] {
            hard_link_parts(check_canceled, src, dst, pws).inspect_err(|e| log_error(src, dst, e))?;
        }
        fs::must_sync_path_and_parent_dir(small_path);
        fs::must_sync_path_and_parent_dir(big_path);

        self.idb
            .create_snapshot_at(check_canceled, index_db_path)
            .inspect_err(|e| log_error(&self.index_db_parts_path, index_db_path, e))?;

        infof!(
            "created partition snapshot of {:?}, {:?}, and {:?} at {:?}, {:?}, and {:?} in {:.3} seconds",
            self.small_parts_path,
            self.big_parts_path,
            self.index_db_parts_path,
            small_path,
            big_path,
            index_db_path,
            elapsed_secs()
        );
        Ok(())
    }
}

/// Makes hard links for `pws` at `dst_dir`.
fn hard_link_parts(check_canceled: CancelCheck<'_>, src_dir: &Path, dst_dir: &Path, pws: &PartWrappers) -> Result<()> {
    for pw in pws {
        check_canceled()?;
        let src_part_path = pw.p.path();
        fs::must_hard_link_files(src_part_path, dst_dir.join(src_part_path.file_name().unwrap_or_default()));
    }

    // Copy the appliedRetention file, which can be created by VictoriaMetrics Enterprise.
    // See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#retention-filters .
    // Do not make hard link to this file, since it can be modified over time.
    let src_path = src_dir.join(APPLIED_RETENTION_FILENAME);
    if fs::is_path_exist(&src_path) {
        fs::must_copy_file(&src_path, dst_dir.join(APPLIED_RETENTION_FILENAME));
    }
    Ok(())
}
