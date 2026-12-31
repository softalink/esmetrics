//! Opening and creation of partitions.
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use esm_fs::fs;
use esm_runtime::cgroup;
use parking_lot::Mutex;

use super::{IndexDb, IndexedPartition, PartitionRef, PartitionWrapper, Table};
use crate::storage::filenames::SNAPSHOTS_DIRNAME;

fn wrap(pt: Arc<IndexedPartition>) -> PartitionRef {
    Arc::new(PartitionWrapper { pt, must_drop: AtomicBool::new(false) })
}

impl Table {
    pub(super) fn must_create_partition(&self, timestamp: i64) -> PartitionRef {
        wrap(IndexedPartition::must_create(
            timestamp,
            &self.small_partitions_path,
            &self.big_partitions_path,
            &self.index_db_path,
            Arc::clone(&self.env.partition),
            IndexDb::opener(&self.env.index),
        ))
    }

    /// Opens existing partitions. They are returned in the order of their time ranges.
    pub(super) fn must_open_partitions(&self) -> Vec<PartitionRef> {
        // Certain partition directories may be missing after restoring from backup.
        // So collect partition names from all the directories.
        let paths = [&self.small_partitions_path, &self.big_partitions_path, &self.index_db_path];
        let mut names = BTreeSet::new();
        for path in paths {
            must_collect_partition_names(path, &mut names);
        }
        let names: Vec<_> = names.into_iter().collect();

        // Open partitions in parallel. This should reduce the time needed for opening multiple partitions.
        let next = AtomicUsize::new(0);
        let ptws = Mutex::new(Vec::with_capacity(names.len()));
        std::thread::scope(|s| {
            for _ in 0..names.len().min(cgroup::available_cpus()) {
                s.spawn(|| {
                    while let Some(name) = names.get(next.fetch_add(1, Ordering::Relaxed)) {
                        let [small, big, index_db] = paths.map(|path| path.join(name));
                        let env = Arc::clone(&self.env.partition);
                        let open_index = IndexDb::opener(&self.env.index);
                        let pt = IndexedPartition::must_open(&small, &big, &index_db, env, open_index);
                        ptws.lock().push(wrap(pt));
                    }
                });
            }
        });
        let mut ptws = ptws.into_inner();
        ptws.sort_by_key(|ptw| ptw.pt.time_range().min_timestamp);
        ptws
    }
}

fn must_collect_partition_names(partitions_path: &Path, names: &mut BTreeSet<OsString>) {
    for entry in fs::must_read_dir(partitions_path) {
        // Skip non-directories and the directory with snapshots.
        if !fs::is_dir_or_symlink(&entry) || entry.file_name() == SNAPSHOTS_DIRNAME {
            continue;
        }
        if fs::is_partially_removed_dir(entry.path()) {
            // Finish the removal of partially deleted partition directories.
            // They may occur when unclean shutdown happens in the middle of directory removal.
            fs::must_remove_dir(entry.path());
            continue;
        }
        names.insert(entry.file_name());
    }
}
