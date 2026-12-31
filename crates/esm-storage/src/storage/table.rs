//! All the partitions of a storage.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crossbeam_channel::Sender;
use esm_fs::fs;
use esm_runtime::syncwg::WaitGroup;
use esm_runtime::{clock, panicf};
use parking_lot::Mutex;

use super::filenames::{BIG_DIRNAME, INDEXDB_DIRNAME, SMALL_DIRNAME, SNAPSHOTS_DIRNAME};
use super::index_db::{IndexDb, IndexDbEnv, IndexDbMetrics};
use super::partition::{Partition, PartitionEnv, PartitionIndex, PartitionMetrics};
use super::raw_row::RawRow;
use super::time::{MAX_UNIX_MILLI, MIN_UNIX_MILLI, TimeRange};

mod merge;
mod open;
mod snapshot;

pub use merge::set_final_dedup_schedule_interval;

/// A partition with the inverted index.
pub type IndexedPartition = Partition<IndexDb>;

/// An open partition of a table.
///
/// The partition is closed when the last reference to it is dropped.
pub struct PartitionWrapper {
    pt: Arc<IndexedPartition>,
    /// Whether to delete the partition after closing it.
    must_drop: AtomicBool,
}

pub type PartitionRef = Arc<PartitionWrapper>;

impl PartitionWrapper {
    pub fn pt(&self) -> &Arc<IndexedPartition> {
        &self.pt
    }

    pub fn idb(&self) -> &IndexDb {
        self.pt.idb()
    }
}

impl Drop for PartitionWrapper {
    fn drop(&mut self) {
        // Unflushed data can't be saved reliably while unwinding.
        if std::thread::panicking() {
            return;
        }
        self.pt.must_close();
        if self.must_drop.load(Ordering::Relaxed) {
            self.pt.delete_data();
        }
    }
}

/// The state and configuration of the storage needed by its table.
pub struct TableEnv {
    pub future_retention_msecs: i64,
    /// Rows older than this are rejected.
    pub max_backfill_age_msecs: i64,
    pub partition: Arc<PartitionEnv>,
    pub index: Arc<IndexDbEnv>,
}

/// Essential metrics for the table.
#[derive(Clone, Debug, Default)]
pub struct TableMetrics {
    /// The sum over all the partitions.
    pub total: PartitionMetrics<IndexDbMetrics>,
    /// Metrics for the partition of the current month.
    ///
    /// They are important, since the majority of data ingestion and querying goes to it.
    pub last_partition: PartitionMetrics<IndexDbMetrics>,
    pub partitions_ref_count: u64,
}

/// A single table with time series data.
pub struct Table {
    path: PathBuf,
    small_partitions_path: PathBuf,
    big_partitions_path: PathBuf,
    index_db_path: PathBuf,
    env: TableEnv,
    ptws: Mutex<Vec<PartitionRef>>,

    /// Interrupts forced merges.
    stop: AtomicBool,
    force_merges: WaitGroup,
    /// Stops the watcher of historical partitions when dropped.
    merge_watcher: Mutex<Option<(Sender<()>, std::thread::JoinHandle<()>)>>,
}

impl Table {
    /// Opens the table at `path`. It is created if it doesn't exist.
    pub fn must_open(path: &Path, env: TableEnv) -> Arc<Self> {
        // Create directories if they don't exist yet.
        fs::must_mkdir_if_not_exist(path);
        let [small_partitions_path, big_partitions_path] = [SMALL_DIRNAME, BIG_DIRNAME].map(|name| {
            let partitions_path = path.join(name);
            fs::must_mkdir_if_not_exist(&partitions_path);
            fs::must_mkdir_if_not_exist(partitions_path.join(SNAPSHOTS_DIRNAME));
            partitions_path
        });
        let index_db_path = path.join(INDEXDB_DIRNAME);
        fs::must_mkdir_if_not_exist(&index_db_path);

        let tb = Arc::new(Self {
            path: path.to_owned(),
            small_partitions_path,
            big_partitions_path,
            index_db_path,
            env,
            ptws: Mutex::default(),
            stop: AtomicBool::new(false),
            force_merges: WaitGroup::new(),
            merge_watcher: Mutex::default(),
        });
        let ptws = tb.must_open_partitions();
        *tb.ptws.lock() = ptws;

        // Make sure all the directories inside the path are properly synced.
        fs::must_sync_path_and_parent_dir(path);
        tb.start_historical_merge_watcher();
        tb
    }

    /// Closes the table. There must be no other users of it.
    pub fn must_close(&self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some((stop, watcher)) = self.merge_watcher.lock().take() {
            drop(stop);
            if watcher.join().is_err() {
                panicf!("BUG: the watcher of historical partitions panicked");
            }
        }
        self.force_merges.wait();

        let ptws = std::mem::take(&mut *self.ptws.lock());
        for ptw in ptws {
            let n = Arc::strong_count(&ptw);
            if n != 1 {
                panicf!("BUG: unexpected refCount={n} when closing the partition; probably there are pending searches");
            }
        }
    }

    /// Flushes all pending raw index and data rows, so they become visible to search.
    ///
    /// This function is for debug purposes only.
    pub fn debug_flush(&self) {
        for ptw in self.get_all_partitions() {
            ptw.pt.debug_flush();
        }
    }

    pub fn notify_read_write_mode(&self) {
        for ptw in self.get_all_partitions() {
            ptw.pt.notify_read_write_mode();
        }
    }

    /// Adds the metrics of the table to `m`.
    pub fn update_metrics(&self, m: &mut TableMetrics) {
        let ptws = self.get_all_partitions();
        for ptw in &ptws {
            ptw.pt.update_metrics(&mut m.total);
            m.partitions_ref_count += Arc::strong_count(ptw) as u64;
        }
        // Select the partition by the current time, because the partition with the biggest timestamps may be empty
        // at the last day of the month, when it is created for registering series for the next day.
        let now = clock::now_millis();
        if let Some(ptw) = ptws.iter().find(|ptw| ptw.pt.has_timestamp(now)) {
            ptw.pt.update_metrics(&mut m.last_partition);
        }
    }

    /// Adds `rows` to the table. Partitions are created if needed.
    pub fn must_add_rows(&self, rows: &[RawRow]) {
        let Some(first) = rows.first() else { return };

        // Fast path - all the rows belong to a single partition.
        let tr = TimeRange::from_partition_timestamp(first.timestamp);
        if rows.iter().all(|r| tr.contains(r.timestamp)) {
            self.add_partition_rows(rows);
            return;
        }

        // Slower path - split rows into per-partition buckets.
        let mut buckets: Vec<(TimeRange, Vec<RawRow>)> = Vec::new();
        for r in rows {
            match buckets.iter_mut().find(|(tr, _)| tr.contains(r.timestamp)) {
                Some((_, bucket)) => bucket.push(*r),
                None => buckets.push((TimeRange::from_partition_timestamp(r.timestamp), vec![*r])),
            }
        }
        buckets.iter().for_each(|(_, rows)| self.add_partition_rows(rows));
    }

    /// Adds non-empty `rows`, which belong to a single partition.
    fn add_partition_rows(&self, rows: &[RawRow]) {
        if let Some(ptw) = self.get_partition(rows[0].timestamp) {
            ptw.pt.add_rows(rows);
            return;
        }
        // Silently skip rows outside retention, since they should be deleted anyway.
        let (min_timestamp, max_timestamp) = self.get_min_max_ingestion_timestamps();
        let is_allowed = |r: &&RawRow| (min_timestamp..=max_timestamp).contains(&r.timestamp);
        let rows: Vec<_> = rows.iter().filter(is_allowed).copied().collect();
        if !rows.is_empty() {
            self.must_get_partition(rows[0].timestamp).pt.add_rows(&rows);
        }
    }

    /// Returns the minimum and maximum timestamps allowed by `-retentionPeriod` and `-futureRetention`.
    ///
    /// They are used for checking whether the given time range is fully covered by the retention,
    /// e.g. for `-denyQueriesOutsideRetention`.
    pub fn get_min_max_retention_timestamps(&self) -> (i64, i64) {
        self.get_min_max_timestamps_for_age(self.env.partition.retention_msecs)
    }

    /// Returns the minimum and maximum timestamps allowed for newly ingested rows.
    ///
    /// The minimum timestamp is bound by `-maxBackfillAge` instead of `-retentionPeriod`, since it can be configured
    /// to reject backfilled rows with historical timestamps stricter than the full retention window.
    pub fn get_min_max_ingestion_timestamps(&self) -> (i64, i64) {
        self.get_min_max_timestamps_for_age(self.env.max_backfill_age_msecs)
    }

    fn get_min_max_timestamps_for_age(&self, max_age_msecs: i64) -> (i64, i64) {
        // Go uses the time with a precision of a second.
        let now = clock::now_secs() as i64 * 1000;
        let min_timestamp = now.saturating_sub(max_age_msecs).max(MIN_UNIX_MILLI);
        let max_timestamp = now.saturating_add(self.env.future_retention_msecs).min(MAX_UNIX_MILLI);
        (min_timestamp, max_timestamp)
    }

    /// Detaches partitions outside the retention. They are deleted after all the pending searches are done.
    ///
    /// Returns true if there were such partitions.
    pub(super) fn drop_partitions_outside_retention(&self) -> bool {
        let now = clock::now_secs() as i64 * 1000;
        let tr = TimeRange {
            min_timestamp: now.saturating_sub(self.env.partition.retention_msecs),
            max_timestamp: now.saturating_add(self.env.future_retention_msecs),
        };
        let mut ptws = self.ptws.lock();
        let to_drop: Vec<_> = ptws.extract_if(.., |ptw| !ptw.pt.time_range().overlaps_with(tr)).collect();
        drop(ptws);
        for ptw in &to_drop {
            ptw.must_drop.store(true, Ordering::Relaxed);
        }
        !to_drop.is_empty()
    }

    /// Returns the partition for the given timestamp. It is created if it doesn't exist yet.
    pub fn must_get_partition(&self, timestamp: i64) -> PartitionRef {
        let mut ptws = self.ptws.lock();
        if let Some(ptw) = find_partition(&ptws, timestamp) {
            return ptw;
        }
        let ptw = self.must_create_partition(timestamp);
        ptws.push(Arc::clone(&ptw));
        ptw
    }

    /// Returns the partition for the given timestamp if it exists.
    pub fn get_partition(&self, timestamp: i64) -> Option<PartitionRef> {
        find_partition(&self.ptws.lock(), timestamp)
    }

    pub fn get_all_partitions(&self) -> Vec<PartitionRef> {
        self.ptws.lock().clone()
    }

    /// Returns partitions whose time ranges overlap with the given time range.
    pub fn get_partitions(&self, tr: TimeRange) -> Vec<PartitionRef> {
        self.ptws.lock().iter().filter(|ptw| ptw.pt.time_range().overlaps_with(tr)).cloned().collect()
    }

    /// Returns the total number of series ids known as deleted in every partition.
    pub(super) fn deleted_metric_ids_counts(&self) -> Vec<u64> {
        self.get_all_partitions().iter().map(|ptw| ptw.idb().deleted_metric_ids().len() as u64).collect()
    }

    pub(super) fn retention_msecs(&self) -> i64 {
        self.env.partition.retention_msecs
    }
}

fn find_partition(ptws: &[PartitionRef], timestamp: i64) -> Option<PartitionRef> {
    // Most of requests are for the last partitions, which are at the end of the list.
    ptws.iter().rev().find(|ptw| ptw.pt.has_timestamp(timestamp)).cloned()
}

#[cfg(test)]
pub(super) mod tests;
