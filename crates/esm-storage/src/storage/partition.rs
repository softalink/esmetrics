//! A partition, which stores samples for a single month together with the index for them.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use anyhow::Result;
use crossbeam_channel::{Receiver, Sender};
use esm_fs::fs;
use esm_runtime::syncwg::WaitGroup;
use esm_runtime::{clock, infof, panicf};
use esm_util::uint64set;
use parking_lot::Mutex;

use super::dedup::get_dedup_interval;
use super::filenames::PARTS_FILENAME;
use super::part::Part;
use super::raw_row::{RawRow, RawRowsShards};
use super::time::{TimeRange, timestamp_to_partition_name};

mod concurrency;
mod flush;
mod merger;
mod metrics;
mod part_names;
mod select;
mod snapshot;
mod workers;

pub(super) use merger::get_compress_level;
use metrics::MergeCounters;
pub use metrics::PartitionMetrics;
use part_names::{must_open_parts, must_read_part_names, must_write_part_names};

/// Default number of parts to merge at once.
///
/// This number has been obtained empirically - it gives the lowest possible overhead.
/// See `append_parts_to_merge` tests for details.
pub(super) const DEFAULT_PARTS_TO_MERGE: usize = 15;

/// The interval for flushing buffered rows into parts, so they become visible to search.
pub(super) const PENDING_ROWS_FLUSH_INTERVAL: Duration = Duration::from_secs(2);

/// The interval in milliseconds for guaranteed flush of recently ingested data from memory to on-disk parts,
/// so it survives process crash.
static DATA_FLUSH_INTERVAL_MS: AtomicU64 = AtomicU64::new(5000);

/// Sets the interval for guaranteed flush of recently ingested data from memory to disk.
///
/// The data can be flushed from memory to disk more frequently if it doesn't fit the memory limit.
///
/// This function must be called before initializing the storage.
pub fn set_data_flush_interval(d: Duration) {
    // There is no sense in setting the interval to values smaller than PENDING_ROWS_FLUSH_INTERVAL,
    // since pending rows unconditionally remain in memory for up to PENDING_ROWS_FLUSH_INTERVAL.
    let d = d.max(PENDING_ROWS_FLUSH_INTERVAL);
    DATA_FLUSH_INTERVAL_MS.store(u64::try_from(d.as_millis()).unwrap_or(u64::MAX), Ordering::Relaxed);
}

pub(super) fn data_flush_interval() -> Duration {
    Duration::from_millis(DATA_FLUSH_INTERVAL_MS.load(Ordering::Relaxed))
}

/// The state of the storage needed by its partitions.
pub struct PartitionEnv {
    /// Samples older than this are deleted.
    pub retention_msecs: i64,
    /// Background merges are suspended while it is set.
    pub is_read_only: Arc<AtomicBool>,
}

/// Returns an error when the operation must be canceled.
pub type CancelCheck<'a> = &'a (dyn Fn() -> Result<()> + Sync);

/// The inverted index for the data stored in a partition.
pub trait PartitionIndex: Send + Sync + 'static {
    /// The index part of [`PartitionMetrics`].
    type Metrics: Default;

    /// Returns ids of the deleted series. Their samples are skipped by searches and dropped by merges.
    fn deleted_metric_ids(&self) -> Arc<uint64set::Set>;

    /// Resumes background merges after switching from read-only mode.
    fn notify_read_write_mode(&self);

    /// Makes recently added entries visible to search.
    fn debug_flush(&self);

    /// Stores all the entries added before the call to disk.
    fn flush_to_disk(&self);

    /// Creates a snapshot of the index at `path`.
    fn create_snapshot_at(&self, check_canceled: CancelCheck<'_>, path: &Path) -> Result<()>;

    fn update_metrics(&self, m: &mut Self::Metrics);

    /// Closes the index. It is called once, after all the background work of the partition is finished.
    fn must_close(&self);
}

/// Arguments for opening the index of a partition.
pub struct IndexArgs<'a> {
    /// The unique id of the index: the minimum timestamp of the partition.
    pub id: u64,
    pub tr: TimeRange,
    /// The name of the partition.
    pub name: &'a str,
    pub path: &'a Path,
}

/// The type of a part, which defines its location.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PartType {
    Inmemory,
    Small,
    Big,
}

/// A part from the list of parts in a partition.
pub(super) struct PartWrapper {
    pub(super) p: Arc<Part>,
    /// Whether the part is in merge now. It must be accessed only under the lock for parts.
    is_in_merge: AtomicBool,
    /// The monotonic time in nanoseconds, when an in-memory part must be flushed to disk.
    flush_to_disk_deadline: i64,
}

impl PartWrapper {
    fn new(p: Part, flush_to_disk_deadline: i64) -> Arc<Self> {
        Arc::new(Self { p: Arc::new(p), is_in_merge: AtomicBool::new(false), flush_to_disk_deadline })
    }

    fn is_in_merge(&self) -> bool {
        self.is_in_merge.load(Ordering::Relaxed)
    }

    fn set_in_merge(&self, v: bool) {
        self.is_in_merge.store(v, Ordering::Relaxed);
    }
}

type PartWrappers = Vec<Arc<PartWrapper>>;

/// The parts of a partition, which are visible for search.
#[derive(Default)]
struct Parts {
    /// In-memory parts with recently ingested data.
    inmemory: PartWrappers,
    /// File-based parts with small number of items.
    small: PartWrappers,
    /// File-based parts with big number of items.
    big: PartWrappers,
    /// Set when the partition is being closed. New background workers mustn't be started after that.
    is_stopped: bool,
}

impl Parts {
    fn list(&self, part_type: PartType) -> &PartWrappers {
        match part_type {
            PartType::Inmemory => &self.inmemory,
            PartType::Small => &self.small,
            PartType::Big => &self.big,
        }
    }

    fn list_mut(&mut self, part_type: PartType) -> &mut PartWrappers {
        match part_type {
            PartType::Inmemory => &mut self.inmemory,
            PartType::Small => &mut self.small,
            PartType::Big => &mut self.big,
        }
    }
}

/// A partition. [`Self::must_close`] must be called before dropping it.
pub struct Partition<I: PartitionIndex> {
    /// The name in the form `YYYY_MM`.
    name: String,
    /// The time range for the partition, which is a whole month.
    tr: TimeRange,
    small_parts_path: PathBuf,
    big_parts_path: PathBuf,
    index_db_parts_path: PathBuf,
    env: Arc<PartitionEnv>,
    idb: I,

    counters: MergeCounters,
    is_dedup_scheduled: AtomicBool,
    merge_idx: AtomicU64,

    /// Recently added rows that haven't been converted into parts yet.
    ///
    /// They are converted into in-memory parts on every `PENDING_ROWS_FLUSH_INTERVAL` or when there are
    /// too many of them. They aren't visible for search due to performance reasons.
    raw_rows: RawRowsShards,
    parts: Mutex<Parts>,

    /// Stops background merges.
    stop: AtomicBool,
    /// Wakes up periodic workers on stop.
    stop_tx: Mutex<Option<Sender<()>>>,
    stop_rx: Receiver<()>,
    /// Background workers. `add` must be called under the lock for `parts` after checking `is_stopped`.
    workers: WaitGroup,
    flush_pending_items: WaitGroup,
}

impl<I: PartitionIndex> Partition<I> {
    /// Creates new partition for `timestamp` inside the given directories for small, big and index parts.
    pub fn must_create(
        timestamp: i64,
        small_partitions_path: &Path,
        big_partitions_path: &Path,
        index_db_path: &Path,
        env: Arc<PartitionEnv>,
        open_index: impl FnOnce(IndexArgs<'_>) -> I,
    ) -> Arc<Self> {
        let name = timestamp_to_partition_name(timestamp);
        let paths = [small_partitions_path, big_partitions_path, index_db_path].map(|path| path.join(&name));
        infof!(
            "creating a partition {:?} with smallPartsPath={:?}, bigPartsPath={:?}, indexDBPartsPath={:?}",
            name,
            paths[0],
            paths[1],
            paths[2]
        );
        for path in &paths {
            fs::must_mkdir_fail_if_exist(path);
        }

        // Create parts.json file. There are no parts in the just created directories.
        must_write_part_names(&[], &[], &paths[0]);

        let tr = TimeRange::from_partition_timestamp(timestamp);
        let pt = Self::new(name, tr, paths, Parts::default(), env, open_index);
        for path in [&pt.small_parts_path, &pt.big_parts_path, &pt.index_db_parts_path] {
            fs::must_sync_path_and_parent_dir(path);
        }
        pt.start_background_workers();
        infof!("partition {:?} has been created", pt.name);
        pt
    }

    /// Opens the existing partition from the given paths. Missing directories are created.
    pub fn must_open(
        small_parts_path: &Path,
        big_parts_path: &Path,
        index_db_parts_path: &Path,
        env: Arc<PartitionEnv>,
        open_index: impl FnOnce(IndexArgs<'_>) -> I,
    ) -> Arc<Self> {
        // Collecting components drops trailing slashes and dots.
        let paths =
            [small_parts_path, big_parts_path, index_db_parts_path].map(|path| path.components().collect::<PathBuf>());
        for path in &paths {
            fs::must_mkdir_if_not_exist(path);
        }

        let name = paths[0].file_name().unwrap_or_default().to_string_lossy().into_owned();
        let tr = TimeRange::from_partition_name(&name).unwrap_or_else(|e| {
            panicf!("FATAL: cannot obtain partition time range from smallPartsPath {:?}: {e:#}", paths[0])
        });
        for (kind, path) in [("bigPartsPath", &paths[1]), ("indexDBPartsPath", &paths[2])] {
            if !path.to_string_lossy().ends_with(&name) {
                panicf!(
                    "FATAL: partition name in {kind} {path:?} doesn't match smallPartsPath {:?}; want {name:?}",
                    paths[0]
                );
            }
        }

        let parts_file = paths[0].join(PARTS_FILENAME);
        let part_names = must_read_part_names(&parts_file, &paths[0], &paths[1]);
        let parts = Parts {
            small: must_open_parts(&parts_file, &paths[0], &part_names.small),
            big: must_open_parts(&parts_file, &paths[1], &part_names.big),
            ..Parts::default()
        };
        if !fs::is_path_exist(&parts_file) {
            // Create parts.json file if it doesn't exist yet. This should protect from possible crashloops
            // just after the migration from versions below v1.90.0
            // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/4336
            must_write_part_names(&parts.small, &parts.big, &paths[0]);
        }

        let pt = Self::new(name, tr, paths, parts, env, open_index);
        fs::must_sync_path_and_parent_dir(&pt.small_parts_path);
        fs::must_sync_path_and_parent_dir(&pt.big_parts_path);
        pt.start_background_workers();
        pt
    }

    fn new(
        name: String,
        tr: TimeRange,
        [small_parts_path, big_parts_path, index_db_parts_path]: [PathBuf; 3],
        parts: Parts,
        env: Arc<PartitionEnv>,
        open_index: impl FnOnce(IndexArgs<'_>) -> I,
    ) -> Arc<Self> {
        let idb = open_index(IndexArgs { id: tr.min_timestamp as u64, tr, name: &name, path: &index_db_parts_path });
        let (stop_tx, stop_rx) = crossbeam_channel::bounded(0);
        Arc::new(Self {
            name,
            tr,
            small_parts_path,
            big_parts_path,
            index_db_parts_path,
            env,
            idb,
            counters: MergeCounters::default(),
            is_dedup_scheduled: AtomicBool::new(false),
            merge_idx: AtomicU64::new(clock::now_nanos() as u64),
            raw_rows: RawRowsShards::new(),
            parts: Mutex::new(parts),
            stop: AtomicBool::new(false),
            stop_tx: Mutex::new(Some(stop_tx)),
            stop_rx,
            workers: WaitGroup::new(),
            flush_pending_items: WaitGroup::new(),
        })
    }

    /// Deletes all the data of the partition from the storage.
    ///
    /// The partition must be detached from the table and closed before calling this function.
    pub fn delete_data(&self) {
        infof!(
            "dropping partition {:?} at smallPartsPath={:?}, bigPartsPath={:?}, indexDBPartsPath={:?}",
            self.name,
            self.small_parts_path,
            self.big_parts_path,
            self.index_db_parts_path
        );
        for path in [&self.small_parts_path, &self.big_parts_path, &self.index_db_parts_path] {
            fs::must_remove_dir(path);
        }
        infof!("partition {:?} has been dropped", self.name);
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn time_range(&self) -> TimeRange {
        self.tr
    }

    /// Returns the inverted index of the partition.
    pub fn idb(&self) -> &I {
        &self.idb
    }

    pub fn small_parts_path(&self) -> &Path {
        &self.small_parts_path
    }

    pub fn big_parts_path(&self) -> &Path {
        &self.big_parts_path
    }

    pub fn index_db_parts_path(&self) -> &Path {
        &self.index_db_parts_path
    }

    /// Marks the partition as waiting for the final de-duplication, which is reflected in metrics.
    pub fn set_dedup_scheduled(&self, v: bool) {
        self.is_dedup_scheduled.store(v, Ordering::Relaxed);
    }

    /// Returns true if the partition contains `timestamp`.
    pub fn has_timestamp(&self, timestamp: i64) -> bool {
        self.tr.contains(timestamp)
    }

    /// Adds `rows` to the partition.
    ///
    /// All the rows must fit the partition by timestamp range and must have valid precision bits.
    pub fn add_rows(self: &Arc<Self>, rows: &[RawRow]) {
        debug_assert!(
            rows.iter().all(|r| self.has_timestamp(r.timestamp) && (1..=64).contains(&r.precision_bits)),
            "BUG: rows are outside partition {:?} range {} or have invalid precision bits",
            self.small_parts_path,
            self.tr
        );
        self.raw_rows.add_rows(rows, |rowss| self.flush_rowss_to_inmemory_parts(rowss));
    }

    /// Returns a snapshot of the parts visible for search.
    pub(super) fn get_parts(&self, add_in_memory: bool) -> Vec<Arc<Part>> {
        let parts = self.parts.lock();
        let inmemory = if add_in_memory { &parts.inmemory[..] } else { &[] };
        inmemory.iter().chain(&parts.small).chain(&parts.big).map(|pw| Arc::clone(&pw.p)).collect()
    }

    /// Returns true if there are parts, which were de-duplicated with smaller interval than the current one.
    pub fn is_final_dedup_needed(&self) -> bool {
        let min_dedup_interval = self.get_parts(false).iter().map(|p| p.ph.min_dedup_interval).min().unwrap_or(0);
        get_dedup_interval() > min_dedup_interval
    }

    /// Flushes all the data to disk and closes the partition. All the searches must be finished by this time.
    ///
    /// The partition must be detached from the table before calling this function.
    pub fn must_close(self: &Arc<Self>) {
        // Notify the background workers to stop. The lock guarantees that new workers aren't started after that.
        self.parts.lock().is_stopped = true;
        self.stop.store(true, Ordering::Relaxed);
        self.stop_tx.lock().take();
        self.workers.wait();

        // Flush the remaining in-memory rows to files.
        self.flush_inmemory_rows_to_files();

        let mut parts = self.parts.lock();
        let n = self.raw_rows.len();
        if n > 0 {
            panicf!("BUG: raw rows must be empty at this stage; got {n} rows");
        }
        if !parts.inmemory.is_empty() {
            panicf!("BUG: in-memory parts must be empty at this stage; got {} parts", parts.inmemory.len());
        }
        let small = std::mem::take(&mut parts.small);
        let big = std::mem::take(&mut parts.big);
        drop(parts);
        for pw in small.into_iter().chain(big) {
            let refs = Arc::strong_count(&pw.p) - 1;
            if refs != 0 {
                panicf!("BUG: unexpected non-zero refCount: {refs}");
            }
        }
        self.idb.must_close();
    }

    /// Flushes pending raw index and data rows of the partition, so they become visible to search.
    ///
    /// This function is for debug purposes only.
    pub fn debug_flush(self: &Arc<Self>) {
        self.idb.debug_flush();
        self.flush_pending_rows(true);
        // Wait for background flushers to finish.
        self.flush_pending_items.wait();
    }
}

#[cfg(test)]
pub(super) mod tests;
