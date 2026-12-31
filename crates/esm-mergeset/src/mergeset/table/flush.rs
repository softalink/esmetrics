//! Flushing of raw items to in-memory parts and of in-memory parts to files.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::Duration;

use esm_runtime::{clock, panicf};
use parking_lot::RwLockWriteGuard;

use super::merger::{self, PartKind};
use super::{MAX_INMEMORY_PARTS, TableInner};
use crate::mergeset::background::{INMEMORY_PARTS_LIMITER, Ticker};
use crate::mergeset::encoding::InmemoryBlock;
use crate::mergeset::part_wrapper::{
    DEFAULT_PARTS_TO_MERGE, PartWrapper, Parts, deadline_after, split_for_optimal_merge,
};

/// A task which runs at most once per interval. Like with Go's ticker, missed runs are dropped.
pub(super) struct PeriodicTask {
    interval: i64,
    next: AtomicI64,
    is_running: AtomicBool,
}

impl PeriodicTask {
    pub(super) fn new(interval: Duration) -> Self {
        let interval = i64::try_from(interval.as_nanos()).unwrap_or(i64::MAX);
        let next = clock::monotonic_nanos().saturating_add(interval);
        Self { interval, next: AtomicI64::new(next), is_running: AtomicBool::new(false) }
    }

    /// Calls `start` if the task is due, isn't running and `has_work`. Returns when to call this again.
    fn tick(&self, now: i64, has_work: impl FnOnce() -> bool, start: impl FnOnce()) -> i64 {
        let next = self.next.load(Ordering::Relaxed);
        let left = next.saturating_sub(now);
        if left > 0 && left <= self.interval {
            return next;
        }
        // Keep the phase, unless too much time has passed or the clock has been replaced by a fake one.
        let mut next = next.saturating_add(self.interval);
        if next <= now || next.saturating_sub(now) > self.interval {
            next = now.saturating_add(self.interval);
        }
        self.next.store(next, Ordering::Relaxed);
        // Only this function sets is_running. It is checked first, since has_work may reset the request for work.
        if left <= 0 && !self.is_running.load(Ordering::Acquire) && has_work() {
            self.is_running.store(true, Ordering::Relaxed);
            start();
        }
        next
    }
}

impl Ticker for TableInner {
    fn tick(self: Arc<Self>, now: i64) -> i64 {
        /// Starts `run` in the background and marks `task` as finished afterwards.
        fn start(
            tb: &Arc<TableInner>,
            task: fn(&TableInner) -> &PeriodicTask,
            run: impl FnOnce(&Arc<TableInner>) + Send + 'static,
        ) {
            tb.spawn(move |tb| {
                run(tb);
                task(tb).is_running.store(false, Ordering::Release);
            });
        }

        let pending_items = self.pending_items_flusher.tick(
            now,
            || self.raw_items.has_due_blocks(now),
            || start(&self, |tb| &tb.pending_items_flusher, |tb| tb.flush_due_pending_items()),
        );
        let inmemory_parts = self.inmemory_parts_flusher.tick(
            now,
            || self.inmemory_parts_count.load(Ordering::Relaxed) > 0,
            || start(&self, |tb| &tb.inmemory_parts_flusher, |tb| tb.flush_inmemory_parts_to_files(false)),
        );
        let flush_callback = self.flush_callback_caller.tick(
            now,
            || self.need_flush_callback_call.swap(false, Ordering::AcqRel),
            || start(&self, |tb| &tb.flush_callback_caller, |tb| tb.call_flush_callback()),
        );
        pending_items.min(inmemory_parts).min(flush_callback)
    }
}

impl TableInner {
    fn call_flush_callback(&self) {
        if let Some(flush_callback) = &self.flush_callback {
            flush_callback();
        }
    }

    fn flush_due_pending_items(self: &Arc<Self>) {
        let _moves = self.raw_items_moves.read();
        self.flush_blocks_to_inmemory_parts(self.raw_items.take_blocks(false), false);
    }

    /// Makes all the items added before the call visible to search, including those which other threads are flushing.
    ///
    /// The flush callback is called immediately if `is_callback_urgent` is set.
    pub(super) fn flush_all_pending_items(self: &Arc<Self>, is_callback_urgent: bool) {
        // Wait for other threads, and then let them run while the taken blocks are flushed.
        let moves = self.raw_items_moves.write();
        let ibs = self.raw_items.take_blocks(true);
        let _moves = RwLockWriteGuard::downgrade(moves);
        self.flush_blocks_to_inmemory_parts(ibs, is_callback_urgent);
    }

    pub(super) fn flush_inmemory_items_to_files(self: &Arc<Self>) {
        self.flush_all_pending_items(true);
        self.flush_inmemory_parts_to_files(true);
    }

    /// Stores all the items added before the call to files, including those which are being flushed or merged by other
    /// threads.
    ///
    /// Go doesn't wait for other threads, so its snapshots may miss items which are already visible to search.
    pub(super) fn flush_added_items_to_files(self: &Arc<Self>, is_callback_urgent: bool) {
        self.flush_all_pending_items(is_callback_urgent);
        // A merged part inherits the earliest deadline of its sources, so the parts with later deadlines
        // contain only newer items. There is no need to wait for them.
        let deadline = self.deadline();
        let is_old = |pw: &Arc<PartWrapper>| pw.flush_to_disk_deadline <= deadline;
        loop {
            self.flush_inmemory_parts_to_files(true);
            let mut parts = self.parts.lock();
            while parts.inmemory.iter().any(|pw| is_old(pw) && pw.is_in_merge()) {
                self.inmemory_parts_removed.wait(&mut parts);
            }
            if !parts.inmemory.iter().any(is_old) {
                return;
            }
        }
    }

    /// Stores the in-memory parts to files if it is time to do so, or all of them if `is_final`.
    pub(super) fn flush_inmemory_parts_to_files(self: &Arc<Self>, is_final: bool) {
        let now = clock::monotonic_nanos();
        let mut pws = Parts::new();
        for pw in &self.parts.lock().inmemory {
            if !pw.is_in_merge() && (is_final || pw.flush_to_disk_deadline < now) {
                pw.set_in_merge(true);
                pws.push(pw.clone());
            }
        }
        if pws.is_empty() {
            return;
        }
        let results =
            INMEMORY_PARTS_LIMITER.run_all(split_for_optimal_merge(pws), |pws| self.merge_parts(pws, None, true));
        for result in results {
            if let Err(e) = result {
                panicf!("FATAL: cannot merge in-memory parts to files: {e:#}");
            }
        }
        self.start_mergers(PartKind::File);
    }

    /// Converts raw items to searchable in-memory parts.
    ///
    /// `raw_items_moves` must be locked since taking `ibs` out of the raw items.
    pub(super) fn flush_blocks_to_inmemory_parts(self: &Arc<Self>, ibs: Vec<InmemoryBlock>, is_final: bool) {
        if ibs.is_empty() {
            return;
        }
        let mut chunks = Vec::with_capacity(ibs.len().div_ceil(DEFAULT_PARTS_TO_MERGE));
        let mut ibs = ibs.into_iter().peekable();
        while ibs.peek().is_some() {
            chunks.push(ibs.by_ref().take(DEFAULT_PARTS_TO_MERGE).collect::<Vec<_>>());
        }
        let limiter = &*INMEMORY_PARTS_LIMITER;
        let mut pws: Parts =
            limiter.run_all(chunks, |ibs| self.create_inmemory_part(ibs)).into_iter().flatten().collect();

        // Merge pws into a single in-memory part, unless it becomes too big.
        let max_part_size = merger::max_inmemory_part_size();
        while pws.len() > 1 {
            pws = limiter.run_all(split_for_optimal_merge(pws), |pws| self.must_merge_inmemory_parts_final(pws));
            pws.retain(|pw| {
                let is_big = pw.p.size >= max_part_size;
                if is_big {
                    self.add_to_inmemory_parts(pw.clone(), is_final);
                }
                !is_big
            });
        }
        if let Some(pw) = pws.pop() {
            self.add_to_inmemory_parts(pw, is_final);
        }
    }

    fn add_to_inmemory_parts(self: &Arc<Self>, pw: Arc<PartWrapper>, is_final: bool) {
        let mut parts = self.parts.lock();
        if parts.inmemory.len() >= MAX_INMEMORY_PARTS && !parts.is_stopped {
            // Wait until background merges reduce the number of parts.
            self.stats.inmemory_parts_limit_reached_count.fetch_add(1, Ordering::Relaxed);
            while parts.inmemory.len() >= MAX_INMEMORY_PARTS && !parts.is_stopped {
                self.inmemory_parts_removed.wait(&mut parts);
            }
        }
        parts.inmemory.push(pw);
        self.inmemory_parts_count.store(parts.inmemory.len(), Ordering::Relaxed);
        drop(parts);
        self.start_mergers(PartKind::Inmemory);

        if self.flush_callback.is_none() {
            return;
        }
        if is_final {
            self.call_flush_callback();
        } else if !self.need_flush_callback_call.load(Ordering::Relaxed) {
            // The check above avoids the slow synchronization between CPUs.
            self.need_flush_callback_call.store(true, Ordering::Release);
        }
    }

    pub(super) fn deadline(&self) -> i64 {
        deadline_after(self.flush_interval)
    }
}
