//! Background workers of a partition.
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use crossbeam_channel::RecvTimeoutError;
use vm_runtime::{clock, panicf};
use vm_util::timeutil::add_jitter_to_duration;

use super::concurrency::{BIG_PARTS, INMEMORY_PARTS, SMALL_PARTS, Semaphore};
use super::select::get_parts_to_merge;
use super::{
    PENDING_ROWS_FLUSH_INTERVAL, PartType, PartWrappers, Partition, PartitionIndex, Parts, data_flush_interval,
};
use crate::storage::merge::is_forcibly_stopped;

/// Bounds the real time wait, so changes of the fake clock are noticed.
const MAX_WAIT: Duration = Duration::from_secs(2);

/// Unregisters the worker on drop.
struct WorkerGuard<I: PartitionIndex>(Arc<Partition<I>>);

impl<I: PartitionIndex> Drop for WorkerGuard<I> {
    fn drop(&mut self) {
        self.0.workers.done();
    }
}

impl<I: PartitionIndex> Partition<I> {
    /// Starts `f` in the background. It must be called under the lock for parts or before the partition is shared.
    fn spawn(self: &Arc<Self>, f: impl FnOnce(&Arc<Self>) + Send + 'static) {
        self.workers.add(1);
        let guard = WorkerGuard(Arc::clone(self));
        std::thread::spawn(move || f(&guard.0));
    }

    pub(super) fn start_background_workers(self: &Arc<Self>) {
        // Start file parts mergers, so they could start merging unmerged parts if needed.
        // There is no need in starting in-memory parts mergers, since there are no in-memory parts yet.
        self.start_mergers(PartType::Small);
        self.start_mergers(PartType::Big);

        self.spawn(|pt| pt.run_periodically(PENDING_ROWS_FLUSH_INTERVAL, || pt.flush_pending_rows(false)));
        self.spawn(|pt| pt.run_periodically(data_flush_interval(), || pt.flush_inmemory_parts_to_files(false)));
        let d = add_jitter_to_duration(Duration::from_secs(7 * 60));
        self.spawn(move |pt| pt.run_periodically(d, || pt.remove_stale_parts()));
    }

    /// Calls `f` every `period` until the partition is stopped.
    fn run_periodically(&self, period: Duration, f: impl Fn()) {
        let period = period.as_nanos() as i64;
        let mut deadline = clock::monotonic_nanos() + period;
        loop {
            let wait = Duration::from_nanos((deadline - clock::monotonic_nanos()).max(0) as u64);
            if self.stop_rx.recv_timeout(wait.min(MAX_WAIT)) != Err(RecvTimeoutError::Timeout) {
                return;
            }
            if clock::monotonic_nanos() >= deadline {
                f();
                // Skip missed ticks like time.Ticker does.
                deadline = (deadline + period).max(clock::monotonic_nanos());
            }
        }
    }

    /// Resumes merges, which have been suspended in read-only mode.
    pub fn notify_read_write_mode(self: &Arc<Self>) {
        for part_type in [PartType::Inmemory, PartType::Small, PartType::Big] {
            self.start_mergers(part_type);
        }
        self.idb.notify_read_write_mode();
    }

    fn start_mergers(self: &Arc<Self>, part_type: PartType) {
        let parts = self.parts.lock();
        for _ in 0..semaphore(part_type).capacity {
            self.start_merger_locked(&parts, part_type);
        }
    }

    pub(super) fn start_merger_locked(self: &Arc<Self>, parts: &Parts, part_type: PartType) {
        // Do not start a thread if there is certainly nothing to merge.
        let has_parts_to_merge = parts.list(part_type).iter().filter(|pw| !pw.is_in_merge()).nth(1).is_some();
        if !parts.is_stopped && has_parts_to_merge {
            self.spawn(move |pt| pt.run_merger(part_type));
        }
    }

    /// Merges parts of the given type until there is nothing to merge.
    fn run_merger(self: &Arc<Self>, part_type: PartType) {
        while !self.env.is_read_only.load(Ordering::Relaxed) {
            let max_out_bytes = self.get_max_big_part_size();
            let pws = get_parts_to_merge(self.parts.lock().list(part_type), max_out_bytes);
            if pws.is_empty() {
                // Nothing to merge
                return;
            }

            let permit = semaphore(part_type).acquire();
            let result = self.merge_parts(pws, Some(&self.stop), false);
            drop(permit);
            match result {
                Ok(()) => {}
                Err(e) if is_forcibly_stopped(&e) => return,
                Err(e) => panicf!(
                    "FATAL: unrecoverable error when merging {part_type:?} parts in partition {:?}: {e:#}",
                    self.name
                ),
            }
        }
    }

    /// Removes parts, which contain only samples outside the retention.
    pub(super) fn remove_stale_parts(self: &Arc<Self>) {
        let retention_deadline = clock::now_millis() - self.env.retention_msecs;
        let mut pws = PartWrappers::new();
        let parts = self.parts.lock();
        for part_type in [PartType::Inmemory, PartType::Small, PartType::Big] {
            for pw in parts.list(part_type) {
                if !pw.is_in_merge() && pw.p.ph.max_timestamp < retention_deadline {
                    self.counters.get(part_type).rows_deleted.fetch_add(pw.p.ph.rows_count, Ordering::Relaxed);
                    pw.set_in_merge(true);
                    pws.push(Arc::clone(pw));
                }
            }
        }
        drop(parts);
        self.swap_src_with_dst_parts(&pws, None, PartType::Small);
    }
}

fn semaphore(part_type: PartType) -> &'static Semaphore {
    match part_type {
        PartType::Inmemory => &INMEMORY_PARTS,
        PartType::Small => &SMALL_PARTS,
        PartType::Big => &BIG_PARTS,
    }
}
