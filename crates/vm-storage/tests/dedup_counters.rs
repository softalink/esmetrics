//! The de-duplication interval is process-wide, so this is a separate binary.
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use vm_runtime::clock::FakeClock;
use vm_storage::storage::dedup::set_dedup_interval;
use vm_storage::storage::partition::{
    CancelCheck, IndexArgs, Partition, PartitionEnv, PartitionIndex, PartitionMetrics,
};
use vm_storage::storage::raw_row::RawRow;
use vm_storage::storage::tsid::Tsid;
use vm_util::uint64set::Set;

/// 2025-03-23T14:07:56.999Z
const TIMESTAMP: i64 = 1_742_738_876_999;
const DELETED_METRIC_ID: u64 = 3;

struct TestIndex(Arc<Set>);

impl PartitionIndex for TestIndex {
    type Metrics = ();
    fn deleted_metric_ids(&self) -> Arc<Set> {
        Arc::clone(&self.0)
    }
    fn notify_read_write_mode(&self) {}
    fn debug_flush(&self) {}
    fn create_snapshot_at(&self, _check_canceled: CancelCheck<'_>, _path: &Path) -> anyhow::Result<()> {
        Ok(())
    }
    fn update_metrics(&self, _m: &mut ()) {}
    fn must_close(&self) {}
}

fn open_index(_args: IndexArgs<'_>) -> TestIndex {
    let mut deleted = Set::default();
    deleted.add(DELETED_METRIC_ID);
    TestIndex(Arc::new(deleted))
}

/// Rows of multiple buffers are converted to a single part. They must be counted as merged before de-duplication.
#[test]
fn rows_merged_are_counted_before_dedup() {
    const SERIES: u64 = 1000;
    const ROWS_PER_SERIES: i64 = 700;
    // Periodic flushes don't start while the time is frozen.
    let _clock = FakeClock::install((TIMESTAMP + 3600 * 1000) * 1_000_000);
    set_dedup_interval(Duration::from_secs(60));

    let dir = tempfile::tempdir().unwrap();
    let [small, big, indexdb] = ["small", "big", "indexdb"].map(|name| dir.path().join(name));
    let env = PartitionEnv { retention_msecs: 24 * 3600 * 1000, is_read_only: AtomicBool::new(false) };
    let pt = Partition::must_create(TIMESTAMP, &small, &big, &indexdb, Arc::new(env), open_index);
    let rows: Vec<_> = (0..ROWS_PER_SERIES)
        .flat_map(|i| {
            (0..SERIES).map(move |metric_id| RawRow {
                tsid: Tsid { metric_id, ..Tsid::default() },
                timestamp: TIMESTAMP + i * 1000,
                value: i as f64,
                precision_bits: 64,
            })
        })
        .collect();
    pt.add_rows(&rows);
    pt.debug_flush();

    let mut m = PartitionMetrics::default();
    pt.update_metrics(&mut m);
    let deleted = ROWS_PER_SERIES as u64;
    assert_eq!((m.inmemory_rows_merged, m.inmemory_rows_deleted), (rows.len() as u64 - deleted, deleted));
    assert!(m.total_rows_count() < rows.len() as u64 / 50, "rows aren't de-duplicated: {}", m.total_rows_count());
    pt.must_close();
}
