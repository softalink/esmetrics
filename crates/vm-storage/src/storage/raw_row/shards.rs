//! Shards of pending rows, which reduce lock contention when adding rows on multi-CPU systems.
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};

use parking_lot::Mutex;
use vm_runtime::{cgroup, clock};
use vm_util::atomicutil::CachePadded;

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
    shard_idx: AtomicU32,
    shards: Vec<CachePadded<RawRowsShard>>,
    rowss_to_flush: Mutex<Vec<RawRows>>,
}

impl RawRowsShards {
    pub(in crate::storage) fn new() -> Self {
        Self {
            flush_deadline_ms: AtomicI64::new(0),
            shard_idx: AtomicU32::new(0),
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
            let n = self.shard_idx.fetch_add(1, Ordering::Relaxed);
            let (tail_rows, rows_to_flush) = self.shards[n as usize % self.shards.len()].add_rows(rows);
            if let Some(rows_to_flush) = rows_to_flush {
                self.add_rows_to_flush(rows_to_flush, &flush);
            }
            rows = tail_rows;
        }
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

    /// Passes the rows, which are pending for longer than the flush interval, to `flush`.
    ///
    /// All the rows are flushed if `is_final` is set.
    pub(in crate::storage) fn flush(&self, flush: impl Fn(Vec<RawRows>), is_final: bool) {
        let current_time_ms = clock::now_millis();
        let mut dst = Vec::new();
        if is_final || current_time_ms >= self.flush_deadline_ms.load(Ordering::Relaxed) {
            dst = std::mem::take(&mut *self.rowss_to_flush.lock());
        }
        for shard in &self.shards {
            shard.append_raw_rows_to_flush(&mut dst, current_time_ms, is_final);
        }
        flush(dst);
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
    /// Adds `rows` to the shard.
    ///
    /// Returns the rows which didn't fit the shard, and the full buffer to flush if any.
    pub(super) fn add_rows<'a>(&self, rows: &'a [RawRow]) -> (&'a [RawRow], Option<RawRows>) {
        let mut inner = self.inner.lock();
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
