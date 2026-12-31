use std::time::Duration;

use super::*;
use crate::storage::index_db::tests::new_test_env;
use crate::storage::partition::PartitionEnv;
use crate::storage::raw_row::RawRow;
use crate::storage::time::MSEC_PER_DAY;
use crate::storage::tsid::Tsid;
use crate::storage::{OpenOptions, Storage};
use crate::testutil::*;

const MAX_RETENTION_MSECS: i64 = 100 * 12 * 31 * MSEC_PER_DAY;

pub(in crate::storage) fn open_test_table(path: &Path, retention_msecs: i64) -> Arc<Table> {
    let env = TableEnv {
        future_retention_msecs: 2 * MSEC_PER_DAY,
        max_backfill_age_msecs: MAX_RETENTION_MSECS,
        partition: Arc::new(PartitionEnv { retention_msecs, is_read_only: Arc::default() }),
        index: Arc::new(new_test_env(false)),
    };
    Table::must_open(path, env)
}

#[test]
fn table_open_close() {
    let dir = tempfile::tempdir().unwrap();
    // Create a new table, and re-open it multiple times.
    for _ in 0..11 {
        open_test_table(dir.path(), 123 * 31 * MSEC_PER_DAY).must_close();
    }
}

fn open_storage(dir: &tempfile::TempDir) -> Arc<Storage> {
    Storage::must_open(dir.path(), OpenOptions::default())
}

#[test]
fn get_partition() {
    let dir = tempfile::tempdir().unwrap();
    let s = open_storage(&dir);
    let timestamp = date(2000, 1, 1);
    assert!(s.table().get_partition(timestamp).is_none(), "unexpected partition that should not exist");
    let ptw = s.table().must_get_partition(timestamp);
    assert_eq!(ptw.pt().name(), "2000_01");
    drop(ptw);
    assert!(s.table().get_partition(timestamp).is_some(), "cannot find partition");
    s.must_close();
}

#[test]
fn get_partition_concurrent() {
    let dir = tempfile::tempdir().unwrap();
    let s = open_storage(&dir);
    for ts in (date(2024, 1, 1)..date(2025, 1, 1)).step_by(MSEC_PER_DAY as usize) {
        std::thread::scope(|scope| {
            for _ in 0..100 {
                scope.spawn(|| {
                    drop(s.table().must_get_partition(ts));
                    assert!(s.table().get_partition(ts).is_some());
                });
            }
        });
    }
    // The partitions for the current day and the next day are created on start.
    let names: std::collections::BTreeSet<_> =
        s.table().get_all_partitions().iter().map(|ptw| ptw.pt().name().to_owned()).collect();
    assert_eq!(names.iter().filter(|name| name.starts_with("2024")).count(), 12, "{names:?}");
    assert_eq!(names.len(), s.table().get_all_partitions().len(), "duplicate partitions");
    s.must_close();
}

fn row(timestamp: i64) -> RawRow {
    RawRow { tsid: Tsid { metric_id: 1, ..Tsid::default() }, timestamp, value: 1.0, precision_bits: 64 }
}

/// A partition outside the retention is deleted only after the last reference to it is dropped.
#[test]
fn partitions_in_use_are_not_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let tb = open_test_table(dir.path(), 100 * MSEC_PER_DAY);
    let now = clock::now_millis();
    let old = now - 200 * MSEC_PER_DAY;
    tb.must_add_rows(&[row(old), row(now), row(old + 1)]);
    let old_ptw = tb.get_partition(old).unwrap();
    let path = old_ptw.pt().small_parts_path().to_owned();
    assert!(tb.drop_partitions_outside_retention());
    assert!(tb.get_partition(old).is_none());
    assert!(path.exists());
    drop(old_ptw);
    assert!(!path.exists());
    assert!(tb.get_partition(now).is_some());
    assert!(!tb.drop_partitions_outside_retention());

    // Rows outside the retention don't create partitions.
    tb.must_add_rows(&[row(now + 100 * MSEC_PER_DAY), row(0)]);
    assert_eq!(tb.get_all_partitions().len(), 1);
    tb.must_close();
}

/// The snapshot consists of the same directories as the table. Missing directories of a partition are created.
#[test]
fn open_table_with_missing_partition_dirs() {
    let dir = tempfile::tempdir().unwrap();
    let tb = open_test_table(dir.path(), MAX_RETENTION_MSECS);
    let timestamps = [date(2024, 1, 1), date(2024, 2, 1), date(2024, 3, 1)];
    tb.must_add_rows(&timestamps.map(row));
    tb.must_close();
    for (kind, name) in [("small", "2024_01"), ("big", "2024_02"), ("indexdb", "2024_03"), ("big", "2024_03")] {
        std::fs::remove_dir_all(dir.path().join(kind).join(name)).unwrap();
    }
    // Partially removed partition must be removed completely.
    std::fs::create_dir_all(dir.path().join("big").join("2023_01")).unwrap();
    std::fs::write(dir.path().join("big").join("2023_01").join(".delete-this-dir"), "").unwrap();

    let tb = open_test_table(dir.path(), MAX_RETENTION_MSECS);
    let names: Vec<_> = tb.get_all_partitions().iter().map(|ptw| ptw.pt().name().to_owned()).collect();
    assert_eq!(names, ["2024_01", "2024_02", "2024_03"]);
    assert!(!dir.path().join("big").join("2023_01").exists());
    let mut m = TableMetrics::default();
    tb.update_metrics(&mut m);
    // The part from the removed directory is lost.
    assert_eq!(m.total.total_rows_count(), 2);
    std::thread::sleep(Duration::from_millis(1));
    tb.must_close();
}
