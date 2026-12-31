//! The labels compressor shared by all aggregators and deduplicators, and its cleanup.
use std::sync::{LazyLock, Once};
use std::time::Duration;

use anyhow::{Result, bail};
use esm_protocol::promutil::LabelsCompressor;
use esm_runtime::gofmt::format_duration;
use esm_runtime::{clock, counter, flag, float_counter, inventory, metrics};
use parking_lot::RwLock;

flag!(
    LABELS_CLEANUP_WINDOW: Duration,
    "streamAggr.labelsCleanupWindow",
    Duration::ZERO,
    "Clean up labels from memory if they haven't been seen by stream aggregation \
     and deduplication during this window. By default, labels are kept in memory until restart. \
     Set it if memory usage grows over time because of high churn of label values. \
     The window cannot be smaller than max(10m, staleness_interval+3*interval, 3*dedupInterval) across all the aggregation rules and deduplication intervals. \
     See https://docs.victoriametrics.com/victoriametrics/stream-aggregation/#cleaning-up-unused-labels"
);

pub(super) static LC: LazyLock<LabelsCompressor> = LazyLock::new(Default::default);

/// Counts the cleanups, starting from one. Read-locked while cached label indexes are in use, see
/// [`super::label_cache`].
pub(super) static CLEANUP_EPOCH: RwLock<u64> = RwLock::new(1);

/// Drops the labels not used since the previous call.
pub(super) fn cleanup_labels() {
    let mut epoch = CLEANUP_EPOCH.write();
    LC.cleanup();
    *epoch += 1;
}

inventory::submit! {
    metrics::Init(|| {
        metrics::register_gauge("vm_streamaggr_labels_compressor_size_bytes", || LC.size_bytes() as f64);
        metrics::register_gauge("vm_streamaggr_labels_compressor_items_count", || LC.items_count() as f64);
    })
}

counter!(CLEANUPS, "vm_streamaggr_labels_compressor_cleanups_total");
float_counter!(CLEANUP_DURATION, "vm_streamaggr_labels_compressor_cleanup_duration_seconds_total");

/// Keeps labels used by a slow or stuck flush from being removed, since flushes and cleanups
/// aren't synchronized.
pub(super) const MIN_LABELS_CLEANUP_WINDOW: Duration = Duration::from_secs(10 * 60);

#[cfg(test)]
thread_local! {
    /// Stands for setting the flag, which can't be changed once read.
    pub(super) static WINDOW_OVERRIDE: std::cell::Cell<Option<Duration>> = const { std::cell::Cell::new(None) };
}

fn window() -> Duration {
    #[cfg(test)]
    if let Some(window) = WINDOW_OVERRIDE.get() {
        return window;
    }
    *LABELS_CLEANUP_WINDOW.get()
}

/// Verifies that the cleanup window isn't smaller than the minimum one and `min_window`.
pub(super) fn check_labels_cleanup_window(min_window: Duration, min_window_desc: &str) -> Result<()> {
    let window = window();
    if window.is_zero() {
        return Ok(());
    }
    let w = format_duration(window);
    if window < MIN_LABELS_CLEANUP_WINDOW {
        bail!(
            "-streamAggr.labelsCleanupWindow={w} cannot be smaller than {}",
            format_duration(MIN_LABELS_CLEANUP_WINDOW)
        );
    }
    if window < min_window {
        bail!(
            "-streamAggr.labelsCleanupWindow={w} cannot be smaller than {min_window_desc}={}",
            format_duration(min_window)
        );
    }
    Ok(())
}

/// Starts the periodic cleanup of unused labels, if it is enabled.
pub(super) fn start_labels_cleaner() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let window = window();
        if window.is_zero() {
            return;
        }
        std::thread::spawn(move || {
            loop {
                clock::sleep(window);
                let start = clock::monotonic_nanos();
                cleanup_labels();
                CLEANUP_DURATION.add((clock::monotonic_nanos() - start) as f64 / 1e9);
                CLEANUPS.inc();
            }
        });
    });
}
