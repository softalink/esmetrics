//! `vmstorage.go`: the storage with its limits, guarded for a graceful shutdown.
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::{RecvTimeoutError, Sender};
use parking_lot::Mutex;
use vm_encoding::encoding::check_precision_bits;
use vm_runtime::syncwg::WaitGroup;
use vm_runtime::{fatalf, infof, memory, panicf, warnf};
use vm_storage::storage::Storage;
use vm_util::timeutil::add_jitter_to_duration;

use crate::flags::{MAX_UNIQUE_TIMESERIES, PRECISION_BITS, SNAPSHOTS_MAX_AGE};

mod search;
mod write;

pub use search::{BlockIterator, SearchGuard};
pub use write::{Inserter, ReadOnlyError, ResetCacheFn};

/// How often stale snapshots are looked for, before the jitter.
const SNAPSHOTS_CHECK_INTERVAL: Duration = Duration::from_secs(11);

/// The storage as seen by the insert and select layers.
///
/// Every access is registered in a wait group, so [`Self::stop`] waits for the running calls and
/// blocks the new ones.
pub struct VMStorage {
    pub(crate) s: Arc<Storage>,
    /// `-search.maxUniqueTimeseries`; 0 if unset.
    max_unique_timeseries: usize,
    /// The limit for requests without their own one.
    pub(crate) max_unique_timeseries_calculated: usize,
    /// The thread removing stale snapshots. It stops when the sender is dropped.
    stale_snapshots_remover: Mutex<Option<(Sender<()>, JoinHandle<()>)>>,
    wg: WaitGroup,
    reset_cache_if_needed: ResetCacheFn,
    precision_bits: u8,
}

/// A registered access to the storage.
pub(crate) struct WgGuard<'a>(&'a WaitGroup);

impl Drop for WgGuard<'_> {
    fn drop(&mut self) {
        self.0.done();
    }
}

/// Keeps the storage open while it is alive, for example while block references found by a
/// search are being read.
///
/// The holder mustn't call other methods of the storage, since they would deadlock with a
/// concurrent [`VMStorage::stop`].
pub struct StorageHold(Arc<VMStorage>);

impl Drop for StorageHold {
    fn drop(&mut self) {
        self.0.wg.done();
    }
}

impl VMStorage {
    /// Creates an instance owning `s`.
    pub fn new(s: Arc<Storage>, vmselect_max_concurrent_requests: isize, reset_cache: ResetCacheFn) -> Self {
        let max_unique = *MAX_UNIQUE_TIMESERIES.get();
        Self::with_max_unique_timeseries(s, max_unique, vmselect_max_concurrent_requests, reset_cache)
    }

    fn with_max_unique_timeseries(
        s: Arc<Storage>,
        max_unique_timeseries: i64,
        vmselect_max_concurrent_requests: isize,
        reset_cache_if_needed: ResetCacheFn,
    ) -> Self {
        let precision_bits = *PRECISION_BITS.get();
        // Go truncates the value to uint8 before the check.
        if let Err(e) = check_precision_bits(precision_bits as u8) {
            fatalf!("invalid -precisionBits={}: {:#}", precision_bits, e);
        }
        let max_unique_timeseries = usize::try_from(max_unique_timeseries).unwrap_or(0);
        let max_unique_timeseries_calculated = match max_unique_timeseries {
            0 => calculate_max_unique_timeseries(vmselect_max_concurrent_requests, memory::remaining()),
            n => n,
        };
        let vms = Self {
            s,
            max_unique_timeseries,
            max_unique_timeseries_calculated,
            stale_snapshots_remover: Mutex::default(),
            wg: WaitGroup::new(),
            reset_cache_if_needed,
            precision_bits: precision_bits as u8,
        };
        vms.init_stale_snapshots_remover();
        vms
    }

    fn init_stale_snapshots_remover(&self) {
        let max_age = SNAPSHOTS_MAX_AGE.get().duration();
        if SNAPSHOTS_MAX_AGE.get().milliseconds() <= 0 {
            return;
        }
        let s = Arc::clone(&self.s);
        let (stop_tx, stop_rx) = crossbeam_channel::bounded::<()>(0);
        let remover = std::thread::Builder::new().name("stale-snapshots".to_owned()).spawn(move || {
            let interval = add_jitter_to_duration(SNAPSHOTS_CHECK_INTERVAL);
            while stop_rx.recv_timeout(interval) == Err(RecvTimeoutError::Timeout) {
                s.must_delete_stale_snapshots(max_age);
            }
        });
        match remover {
            Ok(remover) => *self.stale_snapshots_remover.lock() = Some((stop_tx, remover)),
            Err(e) => panicf!("FATAL: cannot start the remover of stale snapshots: {}", e),
        }
    }

    /// Waits for the running calls to finish and closes the storage. Later calls block forever.
    pub fn stop(&self) {
        if let Some((stop, remover)) = self.stale_snapshots_remover.lock().take() {
            drop(stop);
            if remover.join().is_err() {
                panicf!("BUG: the remover of stale snapshots panicked");
            }
        }
        self.wg.wait_and_block();
        self.s.must_close();
    }

    pub(crate) fn enter(&self) -> WgGuard<'_> {
        self.wg.add(1);
        WgGuard(&self.wg)
    }

    /// Registers an access which lasts until the returned value is dropped.
    pub fn hold(self: &Arc<Self>) -> StorageHold {
        self.wg.add(1);
        StorageHold(Arc::clone(self))
    }

    /// Returns true if the storage is in read-only mode.
    pub fn is_read_only(&self) -> bool {
        let _wg = self.enter();
        self.s.is_read_only()
    }

    /// Makes the recently added data visible to search. It is for debugging and tests only.
    pub fn debug_flush(&self) {
        let _wg = self.enter();
        self.s.debug_flush();
    }
}

/// Returns the default value of `-search.maxUniqueTimeseries` for the available resources.
pub fn calculate_max_unique_timeseries(max_concurrent_requests: isize, remaining_memory: usize) -> usize {
    let Some(concurrency) = usize::try_from(max_concurrent_requests).ok().filter(|&n| n > 0) else {
        // This should be reached only with an incorrect -search.maxConcurrentRequests.
        warnf!(
            "limiting -search.maxUniqueTimeseries to {} because -search.maxConcurrentRequests={}.",
            "2e+09",
            max_concurrent_requests
        );
        return 2_000_000_000;
    };
    // The worst case is all the concurrent requests scanning series of about 200 bytes each.
    let mts = remaining_memory / 200 / concurrency;
    infof!(
        "limiting -search.maxUniqueTimeseries to {} according to -search.maxConcurrentRequests={} and remaining memory={} bytes. To increase the limit, reduce -search.maxConcurrentRequests or increase memory available to the process.",
        mts,
        max_concurrent_requests,
        remaining_memory
    );
    mts
}

#[cfg(test)]
mod tests;
