//! The table: raw items, in-memory parts and file parts.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use esm_fs::fs;
use esm_runtime::{clock, panicf};
use esm_util::timeutil::add_jitter_to_duration;
use parking_lot::{Condvar, Mutex, RwLock};

use super::background::{self, JobCounter, Ticker};
use super::merge::PrepareBlockCallback;
use super::part_wrapper::Parts;
use super::raw_items::{PENDING_ITEMS_FLUSH_INTERVAL, RawItems, RawItemsConfig};

mod flush;
mod merger;
mod metrics;
mod parts_file;
#[cfg(test)]
mod tests;

use flush::PeriodicTask;
use merger::PartKind;
pub use metrics::TableMetrics;

/// The maximum number of in-memory parts in the table.
///
/// It is reached when data is added faster than it is merged. Then adding is paused, which limits the CPU usage
/// of searches. See <https://github.com/VictoriaMetrics/VictoriaMetrics/pull/5212>.
const MAX_INMEMORY_PARTS: usize = 30;

/// The default interval for calling the flush callback when there is flushed data.
///
/// It is relatively high in order to improve the effectiveness of the caches reset by the callback.
const DEFAULT_FLUSH_CALLBACK_INTERVAL: Duration = Duration::from_secs(10);

/// Called after new data becomes visible to search.
pub type FlushCallback = Box<dyn Fn() + Send + Sync>;

/// A mergeset table. Dropping it closes it, see [`Table::must_close`].
pub struct Table {
    inner: Arc<TableInner>,
    is_closed: AtomicBool,
}

struct PartLists {
    /// Parts in memory, which are visible to search.
    inmemory: Parts,
    /// Parts in files, which are visible to search.
    file: Parts,
    /// No new background jobs may start after it is set.
    is_stopped: bool,
}

struct TableInner {
    path: PathBuf,
    /// Recently added data is guaranteed to reach the disk within this interval, give or take.
    flush_interval: Duration,
    flush_callback: Option<FlushCallback>,
    need_flush_callback_call: AtomicBool,
    prepare_block: Option<PrepareBlockCallback>,
    is_read_only: Arc<AtomicBool>,

    raw_items: RawItems,
    /// It is locked for reading while items are on the way from `raw_items` to in-memory parts, since they are in neither
    /// of them then. Locking it for writing waits for them.
    raw_items_moves: RwLock<()>,
    parts: Mutex<PartLists>,
    /// Signaled when in-memory parts are removed or the table is stopped.
    inmemory_parts_removed: Condvar,
    /// The length of `parts.inmemory`, readable without the lock, which may be held during fsync.
    inmemory_parts_count: AtomicUsize,
    /// Interrupts background merges.
    stop: AtomicBool,
    merge_idx: AtomicU64,

    jobs: JobCounter,
    pending_items_flusher: PeriodicTask,
    inmemory_parts_flusher: PeriodicTask,
    flush_callback_caller: PeriodicTask,

    stats: metrics::Stats,
}

impl Table {
    /// Opens the table at `path`, creating it if it doesn't exist.
    ///
    /// - `flush_interval` is how often the in-memory data is stored to disk; at least a second.
    /// - `flush_callback` is called after new data becomes visible to search, about once per
    ///   `flush_callback_interval`. Zero means the default interval of 10 seconds.
    /// - `prepare_block` is called during merges for every block before it is written.
    /// - Background merges are paused while `is_read_only` is set, see [`Table::notify_read_write_mode`].
    pub fn must_open(
        path: impl AsRef<Path>,
        flush_interval: Duration,
        flush_callback: Option<FlushCallback>,
        flush_callback_interval: Duration,
        prepare_block: Option<PrepareBlockCallback>,
        is_read_only: Arc<AtomicBool>,
    ) -> Self {
        let options = Options {
            flush_interval,
            flush_callback,
            flush_callback_interval,
            prepare_block,
            is_read_only,
            raw_items: RawItemsConfig::default(),
        };
        Self::must_open_with(path.as_ref(), options)
    }

    fn must_open_with(path: &Path, options: Options) -> Self {
        // Remove redundant separators.
        let path: PathBuf = path.components().collect();
        // Pending items stay in memory for up to PENDING_ITEMS_FLUSH_INTERVAL anyway.
        let flush_interval = options.flush_interval.max(PENDING_ITEMS_FLUSH_INTERVAL);
        let flush_callback_interval = match options.flush_callback_interval {
            Duration::ZERO => DEFAULT_FLUSH_CALLBACK_INTERVAL,
            d => d,
        };

        fs::must_mkdir_if_not_exist(&path);
        let file_parts = parts_file::must_open_parts(&path);
        // Make sure that the path is visible in the parent dir.
        fs::must_sync_path_and_parent_dir(&path);

        let inner = Arc::new(TableInner {
            merge_idx: AtomicU64::new(parts_file::initial_merge_idx(&file_parts)),
            path,
            flush_interval,
            flush_callback: options.flush_callback,
            need_flush_callback_call: AtomicBool::new(false),
            prepare_block: options.prepare_block,
            is_read_only: options.is_read_only,
            raw_items: RawItems::new(options.raw_items),
            raw_items_moves: RwLock::new(()),
            parts: Mutex::new(PartLists { inmemory: Parts::new(), file: file_parts, is_stopped: false }),
            inmemory_parts_removed: Condvar::new(),
            inmemory_parts_count: AtomicUsize::new(0),
            stop: AtomicBool::new(false),
            jobs: JobCounter::default(),
            pending_items_flusher: PeriodicTask::new(PENDING_ITEMS_FLUSH_INTERVAL),
            inmemory_parts_flusher: PeriodicTask::new(flush_interval),
            flush_callback_caller: PeriodicTask::new(add_jitter_to_duration(flush_callback_interval)),
            stats: metrics::Stats::default(),
        });
        // There are no in-memory parts yet.
        inner.start_mergers(PartKind::File);
        background::register(inner.clone());
        Self { inner, is_closed: AtomicBool::new(false) }
    }

    /// Flushes all the data to disk and closes the table.
    ///
    /// It must be called when nobody uses the table. In particular, all the searches must be closed.
    pub fn must_close(self) {
        self.close();
    }

    /// Like [`Table::must_close`], for a table with multiple references. The table can't be used after that.
    pub fn close(&self) {
        if self.is_closed.swap(true, Ordering::AcqRel) {
            return;
        }
        let tb = &self.inner;
        background::unregister(&(tb.clone() as Arc<dyn Ticker>));
        tb.parts.lock().is_stopped = true;
        tb.stop.store(true, Ordering::Release);
        tb.inmemory_parts_removed.notify_all();
        tb.jobs.wait();
        if let Some(flush_callback) = &tb.flush_callback {
            flush_callback();
        }

        // Flush the remaining in-memory items to files.
        tb.flush_inmemory_items_to_files();

        let n = tb.raw_items.len();
        if n > 0 {
            panicf!("BUG: raw items must be empty at this stage; got {n} items");
        }
        let mut parts = tb.parts.lock();
        if !parts.inmemory.is_empty() {
            panicf!("BUG: in-memory parts must be empty at this stage; got {} parts", parts.inmemory.len());
        }
        let file_parts = std::mem::take(&mut parts.file);
        drop(parts);
        for pw in file_parts {
            let ref_count = Arc::strong_count(&pw) - 1;
            if ref_count != 0 {
                panicf!("BUG: unexpected non-zero partWrapper.refCount when closing indexdb table: {ref_count}");
            }
        }
    }

    /// The path to the table on the file system.
    pub fn path(&self) -> &Path {
        &self.inner.path
    }

    /// Adds `items`, which become visible to search in about a second.
    ///
    /// Items longer than 64 KiB are logged and ignored.
    pub fn add_items<'a>(&self, items: impl IntoIterator<Item = &'a [u8]>) {
        let tb = &self.inner;
        // The items of other threads are moved too if there are too many of them.
        let _moves = tb.raw_items_moves.read();
        let (count, size) =
            tb.raw_items.add_items(items.into_iter(), |ibs| tb.flush_blocks_to_inmemory_parts(ibs, false));
        tb.stats.items_added.fetch_add(count, Ordering::Relaxed);
        tb.stats.items_added_size_bytes.fetch_add(size, Ordering::Relaxed);
    }

    /// Makes all the recently added data visible to search.
    ///
    /// The data isn't necessarily stored to disk. This is for debugging and testing only,
    /// since frequent calls slow down data ingestion.
    pub fn debug_flush(&self) {
        self.inner.flush_all_pending_items(true);
    }

    /// Stores all the items added before the call to files, including those which other threads are flushing.
    ///
    /// The flush callback is called later as usual, so this may be called regularly.
    pub fn flush_to_files(&self) {
        self.inner.flush_added_items_to_files(false);
    }

    /// Resumes background merges after the read-only flag is reset.
    pub fn notify_read_write_mode(&self) {
        self.inner.start_mergers(PartKind::Inmemory);
        self.inner.start_mergers(PartKind::File);
    }

    /// Adds the metrics of the table to `m`.
    pub fn update_metrics(&self, m: &mut TableMetrics) {
        self.inner.update_metrics(m);
    }

    /// Creates a snapshot of the table in `dst_dir`, which must not exist.
    ///
    /// The snapshot consists of hard links, so it is usually created very quickly. `check_cancelled` is called
    /// before every part; its error interrupts the operation and is returned.
    pub fn create_snapshot_at(
        &self,
        dst_dir: impl AsRef<Path>,
        check_cancelled: impl Fn() -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        self.inner.create_snapshot_at(dst_dir.as_ref(), &check_cancelled)
    }

    /// Like [`Table::create_snapshot_at`], but for a legacy `IndexDB`, which is logged.
    pub fn legacy_create_snapshot_at(
        &self,
        dst_dir: impl AsRef<Path>,
        check_cancelled: impl Fn() -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        let (path, dst_dir) = (self.path(), dst_dir.as_ref());
        esm_runtime::infof!("creating legacy IndexDB snapshot of {path:?}...");
        let start = clock::monotonic_nanos();
        let result = self.create_snapshot_at(dst_dir, check_cancelled);
        let seconds = (clock::monotonic_nanos() - start) as f64 / 1e9;
        match &result {
            Ok(()) => {
                esm_runtime::infof!(
                    "created legacy IndexDB snapshot of {path:?} at {dst_dir:?} in {seconds:.3} seconds"
                )
            }
            Err(e) => esm_runtime::errorf!(
                "creating legacy IndexDB snapshot of {path:?} at {dst_dir:?} failed after {seconds:.3} seconds: {e:#}"
            ),
        }
        result
    }

    /// The current parts of the table. They stay readable while they are referenced.
    pub(super) fn append_parts(&self, dst: &mut Parts) {
        self.inner.append_parts(dst);
    }
}

impl Drop for Table {
    fn drop(&mut self) {
        // Unflushed data can't be saved reliably while unwinding.
        if !std::thread::panicking() {
            self.close();
        }
    }
}

struct Options {
    flush_interval: Duration,
    flush_callback: Option<FlushCallback>,
    flush_callback_interval: Duration,
    prepare_block: Option<PrepareBlockCallback>,
    is_read_only: Arc<AtomicBool>,
    raw_items: RawItemsConfig,
}

impl TableInner {
    fn append_parts(&self, dst: &mut Parts) {
        let parts = self.parts.lock();
        dst.extend(parts.inmemory.iter().chain(&parts.file).cloned());
    }

    /// Runs `f` in the background. [`Table::must_close`] waits for it.
    ///
    /// It must be called either by such a job or by a user of the table, so it can't race with closing.
    fn spawn(self: &Arc<Self>, f: impl FnOnce(&Arc<Self>) + Send + 'static) {
        struct JobGuard(Arc<TableInner>);
        impl Drop for JobGuard {
            fn drop(&mut self) {
                self.0.jobs.done();
            }
        }
        self.jobs.add();
        let guard = JobGuard(self.clone());
        background::spawn(move || f(&guard.0));
    }
}
