use std::path::Path;
use std::sync::atomic::AtomicBool;

use super::*;
use crate::go_rand::Rand;
use crate::storage::time::{MSEC_PER_DAY, TimeRange, timestamp_to_human_readable_format};
use crate::storage::{MetricRow, OpenOptions, Search};
use crate::testutil::*;

mod rotation;
mod search;

fn open(dir: &Path) -> Arc<Storage> {
    Storage::must_open(dir, OpenOptions::default())
}

fn add_rows(s: &Storage, mrs: &[MetricRow]) {
    s.add_rows(mrs, DEFAULT_PRECISION_BITS);
    s.debug_flush();
}

#[test]
fn legacy_next_retention_deadline_seconds() {
    const HOUR: i64 = 3600;
    const DAY: i64 = 24 * HOUR;
    let parse = |s: &str| {
        let compact: String = s.chars().filter(char::is_ascii_digit).collect();
        crate::storage::time::parse_compact_date_time(&compact).unwrap()
    };
    let f = |current_time: &str, retention: i64, offset: i64, deadline_expected: &str| {
        let d = next_retention_deadline_secs_with_offset(parse(current_time), retention, offset);
        let deadline = timestamp_to_human_readable_format(d * 1000);
        assert_eq!(deadline, deadline_expected, "{current_time}, retention={retention}, offset={offset}");
    };

    f("2023-07-22T12:44:35Z", DAY, 0, "2023-07-23T04:00:00Z");
    f("2023-07-22T03:44:35Z", DAY, 0, "2023-07-22T04:00:00Z");
    f("2023-07-22T04:44:35Z", DAY, 0, "2023-07-23T04:00:00Z");
    f("2023-07-22T23:44:35Z", DAY, 0, "2023-07-23T04:00:00Z");
    f("2023-07-23T03:59:35Z", DAY, 0, "2023-07-23T04:00:00Z");

    f("2023-07-22T12:44:35Z", DAY, 2 * HOUR, "2023-07-23T02:00:00Z");
    f("2023-07-22T01:44:35Z", DAY, 2 * HOUR, "2023-07-22T02:00:00Z");
    f("2023-07-22T02:44:35Z", DAY, 2 * HOUR, "2023-07-23T02:00:00Z");
    f("2023-07-22T23:44:35Z", DAY, 2 * HOUR, "2023-07-23T02:00:00Z");
    f("2023-07-23T01:59:35Z", DAY, 2 * HOUR, "2023-07-23T02:00:00Z");

    f("2023-07-22T12:44:35Z", DAY, -5 * HOUR, "2023-07-23T09:00:00Z");
    f("2023-07-22T08:44:35Z", DAY, -5 * HOUR, "2023-07-22T09:00:00Z");
    f("2023-07-22T09:44:35Z", DAY, -5 * HOUR, "2023-07-23T09:00:00Z");

    f("2023-07-22T12:44:35Z", DAY, -12 * HOUR, "2023-07-22T16:00:00Z");
    f("2023-07-22T15:44:35Z", DAY, -12 * HOUR, "2023-07-22T16:00:00Z");
    f("2023-07-22T16:44:35Z", DAY, -12 * HOUR, "2023-07-23T16:00:00Z");

    f("2023-07-22T12:44:35Z", DAY, -18 * HOUR, "2023-07-22T22:00:00Z");
    f("2023-07-22T21:44:35Z", DAY, -18 * HOUR, "2023-07-22T22:00:00Z");
    f("2023-07-22T22:44:35Z", DAY, -18 * HOUR, "2023-07-23T22:00:00Z");

    f("2023-07-22T12:44:35Z", DAY, 18 * HOUR, "2023-07-23T10:00:00Z");
    f("2023-07-22T09:44:35Z", DAY, 18 * HOUR, "2023-07-22T10:00:00Z");
    f("2023-07-22T10:44:35Z", DAY, 18 * HOUR, "2023-07-23T10:00:00Z");

    f("2023-07-22T12:44:35Z", DAY, 37 * HOUR, "2023-07-22T15:00:00Z");
    f("2023-07-22T14:44:35Z", DAY, 37 * HOUR, "2023-07-22T15:00:00Z");
    f("2023-07-22T15:44:35Z", DAY, 37 * HOUR, "2023-07-23T15:00:00Z");

    // The test cases below confirm that it is possible to pick a retention
    // period such that the previous IndexDB may be removed earlier than it should be.
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/7609

    // Cluster is configured with 12 month retentionPeriod on 2023-01-01.
    f("2023-01-01T00:00:00Z", 365 * DAY, 0, "2023-12-19T04:00:00Z");

    // Restarts during that period do not change the retention deadline:
    f("2023-03-01T00:00:00Z", 365 * DAY, 0, "2023-12-19T04:00:00Z");
    f("2023-06-01T00:00:00Z", 365 * DAY, 0, "2023-12-19T04:00:00Z");
    f("2023-09-01T00:00:00Z", 365 * DAY, 0, "2023-12-19T04:00:00Z");
    f("2023-12-01T00:00:00Z", 365 * DAY, 0, "2023-12-19T04:00:00Z");
    f("2023-12-19T03:59:59Z", 365 * DAY, 0, "2023-12-19T04:00:00Z");

    // At 2023-12-19T04:00:00Z the rotation occurs. New deadline is
    // 2024-12-18T04:00:00Z. Restarts during that period do not change the
    // new deadline:
    f("2023-12-19T04:00:01Z", 365 * DAY, 0, "2024-12-18T04:00:00Z");
    f("2024-01-01T00:00:00Z", 365 * DAY, 0, "2024-12-18T04:00:00Z");
    f("2024-03-01T00:00:00Z", 365 * DAY, 0, "2024-12-18T04:00:00Z");
    f("2024-04-29T00:00:00Z", 365 * DAY, 0, "2024-12-18T04:00:00Z");

    // Now restart again but with the new retention period of 451d and the
    // rotation time becomes 2024-05-01T04:00:00Z.
    //
    // At 2024-05-01T04:00:00Z, a new IndexDB is created and the current
    // IndexDB (currently applicable to only ~4 months of data) becomes the
    // previous IndexDB.  The preceding IndexDB is deleted despite possibly
    // being related to ~8 months of data that is still within retention.
    f("2024-04-29T00:00:00Z", 451 * DAY, 0, "2024-05-01T04:00:00Z");
}

const OBSOLETE1: &str = "123456789ABCDEEE";
const OBSOLETE2: &str = "123456789ABCDEEF";
const PREV: &str = "123456789ABCDEF0";
const CURR: &str = "123456789ABCDEF1";
const NEXT: &str = "123456789ABCDEF2";

/// Opens a storage with the given empty legacy indexes.
fn open_with_index_dbs(dir: &tempfile::TempDir, names: &[&str]) -> Arc<Storage> {
    for name in names {
        create_empty_indexdb(&dir.path().join("indexdb").join(name));
    }
    open(dir.path())
}

/// Checks which indexes are open. Other indexes must be deleted from disk.
fn check_index_dbs(dir: &tempfile::TempDir, s: &Storage, prev: Option<&str>, curr: Option<&str>) {
    let dbs = s.legacy_index_dbs();
    assert_eq!(dbs.prev().map(IndexDb::name), prev);
    assert_eq!(dbs.curr().map(IndexDb::name), curr);
    for name in [OBSOLETE1, OBSOLETE2, PREV, CURR, NEXT] {
        let is_open = [prev, curr].contains(&Some(name));
        assert_eq!(dir.path().join("indexdb").join(name).exists(), is_open, "{name}");
    }
}

#[test]
fn must_open_legacy_index_db_tables_no_tables() {
    let dir = tempfile::tempdir().unwrap();
    let s = open_with_index_dbs(&dir, &[]);
    check_index_dbs(&dir, &s, None, None);
    s.must_close();
}

#[test]
fn must_open_legacy_index_db_tables_prev_only() {
    let dir = tempfile::tempdir().unwrap();
    let s = open_with_index_dbs(&dir, &[PREV]);
    check_index_dbs(&dir, &s, Some(PREV), None);
    s.must_close();
}

#[test]
fn must_open_legacy_index_db_tables_curr_and_prev() {
    let dir = tempfile::tempdir().unwrap();
    let s = open_with_index_dbs(&dir, &[PREV, CURR]);
    check_index_dbs(&dir, &s, Some(PREV), Some(CURR));
    s.must_close();
}

#[test]
fn must_open_legacy_index_db_tables_next_is_removed() {
    let dir = tempfile::tempdir().unwrap();
    let s = open_with_index_dbs(&dir, &[PREV, CURR, NEXT]);
    check_index_dbs(&dir, &s, Some(PREV), Some(CURR));
    s.must_close();
}

#[test]
fn must_open_legacy_index_db_tables_next_and_obsolete_dirs_are_removed() {
    let dir = tempfile::tempdir().unwrap();
    let s = open_with_index_dbs(&dir, &[OBSOLETE1, OBSOLETE2, PREV, CURR, NEXT]);
    check_index_dbs(&dir, &s, Some(PREV), Some(CURR));
    s.must_close();
}

#[test]
fn legacy_must_rotate_index_dbs_dir_names() {
    let dir = tempfile::tempdir().unwrap();
    let s = open_with_index_dbs(&dir, &[PREV, CURR]);
    check_index_dbs(&dir, &s, Some(PREV), Some(CURR));
    let now = esm_util::fasttime::unix_timestamp() as i64;
    s.legacy_must_rotate_index_db(now);
    check_index_dbs(&dir, &s, Some(CURR), None);
    s.legacy_must_rotate_index_db(now);
    check_index_dbs(&dir, &s, None, None);
    s.must_close();
}

#[test]
fn storage_convert_to_legacy() {
    const NUM_SERIES: usize = 10;
    let mut rng = Rand::new(1);
    let mrss = [1, 2, 3, 4].map(|i| {
        let tr = days((2025, 1, i), (2025, 1, i));
        generate_metric_rows(&mut rng, NUM_SERIES, &format!("generation{i}"), tr)
    });
    let tr = days((2025, 1, 1), (2025, 1, 4));
    let names = |generations: &[usize]| {
        let names = generations.iter().flat_map(|g| (0..NUM_SERIES).map(move |i| format!("generation{g}_{i}")));
        sorted(names.collect())
    };

    let dir = tempfile::tempdir().unwrap();
    let mut s = open(dir.path());
    // Only two last legacy indexes are kept.
    for (mrs, generations) in mrss.iter().zip([&[1][..], &[1, 2], &[2, 3], &[3, 4]]) {
        add_rows(&s, mrs);
        s = convert_to_legacy(s, false);
        assert_eq!(search_metric_groups(&s, ".*", tr), names(generations));
    }
    s.must_close();
}

#[test]
fn legacy_storage_snapshots_create_list_delete() {
    let mrs = generate_metric_rows(&mut Rand::new(1), 10000, "metric", time_range(date(2024, 1, 1), date(2024, 2, 29)));
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut s = open(&root);
    // Convert to legacy 2 times in order to have both prev and curr legacy idbs.
    for _ in 0..2 {
        add_rows(&s, &mrs);
        s = convert_to_legacy(s, false);
    }
    add_rows(&s, &mrs);

    // The source directories and the corresponding symlinks in the snapshot.
    let dirs = ["data/big", "data/small", "data/indexdb", "indexdb"];
    let mut names = Vec::new();
    for legacy_index_dbs_count in [2, 1, 0] {
        assert_eq!(s.legacy_index_dbs().iter().count(), legacy_index_dbs_count);
        let name = s.create_snapshot(NO_DEADLINE).unwrap();
        names.push(name.clone());
        assert_eq!(s.must_list_snapshots(), names);

        for src in dirs {
            let snapshots_dir = root.join(src).join("snapshots");
            let snapshot_dir = snapshots_dir.join(&name);
            let symlink = root.join("snapshots").join(&name).join(src);
            if src == "indexdb" && legacy_index_dbs_count == 0 {
                assert!(!snapshot_dir.exists() && !symlink.exists());
                continue;
            }
            // Check snapshot dir entries
            assert_eq!(
                list_dir_entries(&root.join(src), Some(&snapshots_dir)),
                list_dir_entries(&snapshot_dir, None),
                "unexpected snapshot dir entries for {src}"
            );
            // Check snapshot symlinks
            assert_eq!(symlink.canonicalize().unwrap(), snapshot_dir);
        }

        // Rotate indexdb. The number of legacy indexes is decreased.
        s.legacy_must_rotate_index_db(esm_util::fasttime::unix_timestamp() as i64);
    }

    // Check snapshot deletion.
    names.iter().for_each(|name| s.delete_snapshot(name).unwrap());
    assert_eq!(s.must_list_snapshots(), [""; 0]);
    for name in &names {
        assert!(!root.join("snapshots").join(name).exists());
        for src in dirs {
            assert!(!root.join(src).join("snapshots").join(name).exists());
        }
    }
    s.must_close();
}

#[test]
fn legacy_storage_get_tsdb_status() {
    let mut rng = Rand::new(1);
    let dir = tempfile::tempdir().unwrap();
    let mut s = open(dir.path());
    // Fill the previous legacy index, the current legacy index and the index of the partition.
    let datas = [(1, 1234, "legacy_prev"), (2, 2345, "legacy_curr"), (3, 3456, "pt")];
    for (month, num_metrics, prefix) in datas {
        let tr = days((2024, month, 1), (2024, month, 1));
        add_rows(&s, &generate_metric_rows(&mut rng, num_metrics, prefix, tr));
        if month < 3 {
            s = convert_to_legacy(s, false);
        }
    }
    for (month, num_metrics, _) in datas {
        let day = (date(2024, month, 1) / MSEC_PER_DAY) as u64;
        let status = s.get_tsdb_status(NO_DEADLINE, &no_trace(), tenant(), &[], day, b"", 10, NO_LIMIT).unwrap();
        assert_eq!(status.total_series, num_metrics as u64);
        assert_eq!(status.total_label_value_pairs, num_metrics as u64 * 3);
    }
    s.must_close();
}
