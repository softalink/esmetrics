//! Forced merges and the final de-duplication of partitions.
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result};
use esm_runtime::{clock, errorf, infof};

use super::Table;
use crate::periodic::run_periodically;
use crate::storage::dedup::is_dedup_enabled;
use crate::storage::time::timestamp_to_partition_name;

static FINAL_DEDUP_SCHEDULE_INTERVAL_MS: AtomicU64 = AtomicU64::new(3600 * 1000);

/// Sets the interval for checking when the final deduplication process should start.
///
/// It must be called before opening the storage.
pub fn set_final_dedup_schedule_interval(d: Duration) {
    FINAL_DEDUP_SCHEDULE_INTERVAL_MS.store(u64::try_from(d.as_millis()).unwrap_or(u64::MAX), Ordering::Relaxed);
}

fn elapsed_secs(start_time: i64) -> f64 {
    (clock::monotonic_nanos() - start_time) as f64 / 1e9
}

impl Table {
    /// Merges parts in the partitions with names starting from the given prefix.
    ///
    /// Partitions are merged sequentially in order to reduce load on the system.
    pub fn force_merge_partitions(&self, partition_name_prefix: &str) -> Result<()> {
        self.force_merges.add(1);
        let result = self.force_merge(partition_name_prefix);
        self.force_merges.done();
        result
    }

    fn force_merge(&self, partition_name_prefix: &str) -> Result<()> {
        for ptw in self.get_all_partitions() {
            let name = ptw.pt.name();
            if !name.starts_with(partition_name_prefix) {
                continue;
            }
            infof!("starting forced merge for partition {:?}", name);
            let start_time = clock::monotonic_nanos();
            ptw.pt
                .force_merge_all_parts(&self.stop)
                .with_context(|| format!("cannot complete forced merge for partition {name:?}"))?;
            infof!(
                "forced merge for partition {:?} has been finished in {:.3} seconds",
                name,
                elapsed_secs(start_time)
            );
        }
        Ok(())
    }

    pub(super) fn start_historical_merge_watcher(self: &Arc<Self>) {
        if !is_dedup_enabled() {
            return;
        }
        // Add 25% jitter in order to prevent thundering herd problem,
        // see https://github.com/VictoriaMetrics/VictoriaMetrics/issues/7880
        let interval = Duration::from_millis(FINAL_DEDUP_SCHEDULE_INTERVAL_MS.load(Ordering::Relaxed));
        let jitter = clock::now_nanos().unsigned_abs() % 1000;
        let period = interval + interval / 4000 * jitter as u32;

        let (stop_tx, stop_rx) = crossbeam_channel::bounded(0);
        let tb = Arc::clone(self);
        let watcher =
            std::thread::spawn(move || run_periodically(&stop_rx, period, || tb.deduplicate_old_partitions()));
        *self.merge_watcher.lock() = Some((stop_tx, watcher));
    }

    /// Removes duplicate samples from the partitions which don't receive new data.
    fn deduplicate_old_partitions(&self) {
        let current_partition_name = timestamp_to_partition_name(clock::now_millis());
        let mut ptws = self.get_all_partitions();
        // Samples of the current month are continuously deduplicated by background merges.
        ptws.retain(|ptw| ptw.pt.name() != current_partition_name && ptw.pt.is_final_dedup_needed());
        for ptw in &ptws {
            ptw.pt.set_dedup_scheduled(true);
        }
        for ptw in ptws {
            let pt = &ptw.pt;
            let (big, small) = (pt.big_parts_path().display(), pt.small_parts_path().display());
            let start_time = clock::monotonic_nanos();
            infof!("start removing duplicate samples for partition ({}, {})", big, small);
            if let Err(e) = pt.force_merge_all_parts(&self.stop) {
                errorf!("cannot remove duplicate samples for partition ({}, {}): {:#}", big, small, e);
            }
            infof!(
                "finished removing duplicate samples for partition ({}, {}) in {:.3} seconds",
                big,
                small,
                elapsed_secs(start_time)
            );
            pt.set_dedup_scheduled(false);
        }
    }
}
