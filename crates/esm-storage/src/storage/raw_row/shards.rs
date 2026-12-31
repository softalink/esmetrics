//! Shards of pending rows, which reduce lock contention when adding rows on multi-CPU systems.
use std::cell::Cell;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

use esm_runtime::{cgroup, clock};
use esm_util::atomicutil::CachePadded;
use parking_lot::{Mutex, MutexGuard};

use super::{RawRow, RawRows};
use crate::storage::partition::{DEFAULT_PARTS_TO_MERGE, PENDING_ROWS_FLUSH_INTERVAL};

/// The number of consecutive empty flush ticks after which an idle shard releases its buffer.
///
/// It releases allocated memory after 1 minute, see
/// <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/11672>
pub(super) const MAX_RAW_ROWS_IDLE_FLUSHES: usize = 30;

fn new_flush_deadline_ms() -> i64 {
    clock::now_millis() + PENDING_ROWS_FLUSH_INTERVAL.as_millis() as i64
}

pub(in crate::storage) struct RawRowsShards {
    flush_deadline_ms: AtomicI64,
    pub(super) shards: Vec<CachePadded<RawRowsShard>>,
    rowss_to_flush: Mutex<Vec<RawRows>>,
}

impl RawRowsShards {
    pub(in crate::storage) fn new() -> Self {
        Self {
            flush_deadline_ms: AtomicI64::new(0),
            // Higher number of shards reduces CPU contention and increases the max bandwidth on multi-core systems.
            shards: (0..cgroup::available_cpus()).map(|_| CachePadded(RawRowsShard::default())).collect(),
            rowss_to_flush: Mutex::default(),
        }
    }

    /// Returns the number of pending rows.
    pub(in crate::storage) fn len(&self) -> usize {
        let in_shards: usize = self.shards.iter().map(|shard| shard.inner.lock().rows.len()).sum();
        let to_flush: usize = self.rowss_to_flush.lock().iter().map(RawRows::len).sum();
        in_shards + to_flush
    }

    /// Adds `rows`. Calls `flush` for the accumulated buffers when there are enough of them for a merge.
    pub(in crate::storage) fn add_rows(&self, mut rows: &[RawRow], flush: impl Fn(Vec<RawRows>)) {
        while !rows.is_empty() {
            let (shard, inner) = self.lock_shard();
            let (tail_rows, rows_to_flush) = shard.add_rows(inner, rows);
            if let Some(rows_to_flush) = rows_to_flush {
                self.add_rows_to_flush(rows_to_flush, &flush);
            }
            rows = tail_rows;
        }
    }

    /// Locks the shard for the rows of the current thread.
    ///
    /// Go selects shards in turn. Threads usually add rows for the same set of series over and over again, so it is
    /// better to use the same shard while it isn't busy. Then the shard keeps ids only for these series, and timestamps
    /// in it are mostly ordered.
    fn lock_shard(&self) -> (&RawRowsShard, MutexGuard<'_, ShardRows>) {
        static NEXT_THREAD: AtomicUsize = AtomicUsize::new(0);
        thread_local! {
            static THREAD: Cell<usize> = Cell::new(NEXT_THREAD.fetch_add(1, Ordering::Relaxed));
        }
        let first = THREAD.get() % self.shards.len();
        let (head, tail) = self.shards.split_at(first);
        let free = tail.iter().chain(head).find_map(|shard| Some((&shard.0, shard.inner.try_lock()?)));
        free.unwrap_or_else(|| (&self.shards[first].0, self.shards[first].inner.lock()))
    }

    fn add_rows_to_flush(&self, rows_to_flush: RawRows, flush: &impl Fn(Vec<RawRows>)) {
        let mut rowss = self.rowss_to_flush.lock();
        if rowss.is_empty() {
            self.flush_deadline_ms.store(new_flush_deadline_ms(), Ordering::Relaxed);
        }
        rowss.push(rows_to_flush);
        if rowss.len() < DEFAULT_PARTS_TO_MERGE {
            return;
        }
        let rowss_to_merge = std::mem::take(&mut *rowss);
        drop(rowss);
        flush(rowss_to_merge);
    }

    /// Passes all the pending rows to `flush` if some of them are pending for longer than the flush interval.
    ///
    /// Go flushes every shard on its own schedule. Here a due shard flushes the others too, so a crash doesn't lose rows
    /// that are older than the ones which survive.
    ///
    /// All the rows are flushed if `is_final` is set.
    pub(in crate::storage) fn flush(&self, flush: impl Fn(Vec<RawRows>), is_final: bool) {
        let mut current_time_ms = clock::now_millis();
        let mut dst = Vec::new();
        if is_final || self.is_flush_due(current_time_ms) {
            dst = std::mem::take(&mut *self.rowss_to_flush.lock());
            current_time_ms = i64::MAX;
        }
        for shard in &self.shards {
            shard.append_raw_rows_to_flush(&mut dst, current_time_ms, is_final);
        }
        flush(dst);
    }

    fn is_flush_due(&self, current_time_ms: i64) -> bool {
        let is_passed = |deadline_ms: &AtomicI64| current_time_ms >= deadline_ms.load(Ordering::Relaxed);
        (is_passed(&self.flush_deadline_ms) && !self.rowss_to_flush.lock().is_empty())
            || self
                .shards
                .iter()
                .any(|shard| is_passed(&shard.flush_deadline_ms) && !shard.inner.lock().rows.is_empty())
    }
}

#[derive(Default)]
pub(super) struct RawRowsShard {
    pub(super) flush_deadline_ms: AtomicI64,
    pub(super) inner: Mutex<ShardRows>,
}

#[derive(Default)]
pub(super) struct ShardRows {
    pub(super) rows: RawRows,
    /// The number of consecutive flushes without rows.
    pub(super) idle_flushes: usize,
}

impl RawRowsShard {
    /// Adds `rows` to the shard locked by `inner`.
    ///
    /// Returns the rows which didn't fit the shard, and the full buffer to flush if any.
    pub(super) fn add_rows<'a>(
        &self,
        mut inner: MutexGuard<'_, ShardRows>,
        rows: &'a [RawRow],
    ) -> (&'a [RawRow], Option<RawRows>) {
        inner.idle_flushes = 0;
        if !inner.rows.has_buffer() {
            inner.rows = RawRows::with_max_capacity();
        }
        if inner.rows.is_empty() {
            self.update_flush_deadline();
        }
        let (head, tail) = rows.split_at(rows.len().min(inner.rows.free_rows()));
        inner.rows.extend(head);
        if tail.is_empty() {
            return (tail, None);
        }
        let rows_to_flush = std::mem::replace(&mut inner.rows, RawRows::with_max_capacity());
        self.update_flush_deadline();
        let (head, tail) = tail.split_at(tail.len().min(inner.rows.free_rows()));
        inner.rows.extend(head);
        (tail, Some(rows_to_flush))
    }

    fn update_flush_deadline(&self) {
        self.flush_deadline_ms.store(new_flush_deadline_ms(), Ordering::Relaxed);
    }

    /// Moves the rows to `dst` if their flush deadline is reached or if `is_final` is set.
    pub(super) fn append_raw_rows_to_flush(&self, dst: &mut Vec<RawRows>, current_time_ms: i64, is_final: bool) {
        if !is_final && current_time_ms < self.flush_deadline_ms.load(Ordering::Relaxed) {
            // Fast path - nothing to flush
            return;
        }

        let mut inner = self.inner.lock();
        if inner.rows.is_empty() {
            if !is_final {
                inner.idle_flushes += 1;
                if inner.idle_flushes >= MAX_RAW_ROWS_IDLE_FLUSHES {
                    inner.idle_flushes = 0;
                    // Shards of old partitions are always idle, so release the shared pool only once after the last use.
                    if inner.rows.has_buffer() {
                        inner.rows = RawRows::default();
                        RawRows::release_pool();
                    }
                }
            }
            return;
        }

        // Combine the rows from different shards, so they end up in the minimum number of parts.
        let rows = std::mem::replace(&mut inner.rows, RawRows::with_max_capacity());
        drop(inner);
        let mut start = 0;
        if let Some(last) = dst.last_mut() {
            start = last.extend_from_raw_rows(&rows, 0);
            if start == rows.len() {
                rows.recycle();
                return;
            }
        }
        if start == 0 {
            dst.push(rows);
            return;
        }
        let mut remaining = RawRows::with_max_capacity();
        remaining.extend_from_raw_rows(&rows, start);
        dst.push(remaining);
        rows.recycle();
    }
}
