//! Rotation of legacy indexes must not break concurrently running operations.
use super::*;
use crate::testutil::tenant;

/// Runs `op` in 100 threads concurrently with the rotation. The operation must finish successfully.
fn check_rotation(mrs: &[MetricRow], op: impl Fn(&Storage) + Sync) {
    let dir = tempfile::tempdir().unwrap();
    let mut s = open(dir.path());
    // Convert to legacy 2 times in order to have both prev and curr legacy idbs.
    for _ in 0..2 {
        add_rows(&s, mrs);
        s = convert_to_legacy(s, false);
    }
    assert_eq!(s.legacy_index_dbs().iter().count(), 2);
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        for _ in 0..100 {
            scope.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    op(&s);
                }
            });
        }
        for _ in 0..10 {
            s.legacy_must_rotate_index_db(esm_util::fasttime::unix_timestamp() as i64);
        }
        stop.store(true, Ordering::Relaxed);
    });
    s.must_close();
    let index_dbs = std::fs::read_dir(dir.path().join("indexdb")).unwrap();
    let names: Vec<_> = index_dbs.map(|entry| entry.unwrap().file_name()).filter(|name| name != "snapshots").collect();
    assert!(names.is_empty(), "legacy indexes aren't deleted: {names:?}");
}

fn tr() -> TimeRange {
    days((2024, 1, 1), (2024, 1, 31))
}

fn rows(prefix: &str) -> Vec<MetricRow> {
    generate_metric_rows(&mut Rand::new(1), 1000, prefix, tr())
}

#[test]
fn legacy_storage_rotate_index_db_add_rows() {
    let mrs = rows("metric");
    check_rotation(&mrs, |s| add_rows(s, &mrs));
}

#[test]
fn legacy_storage_rotate_index_db_register_metric_names() {
    let mrs = rows("metric");
    check_rotation(&mrs, |s| {
        s.register_metric_names(&no_trace(), &mrs);
        s.debug_flush();
    });
}

#[test]
fn legacy_storage_rotate_index_db_delete_series() {
    check_rotation(&rows("metric"), |s| _ = delete_series(s, &name_filter("metric.*")));
}

#[test]
fn legacy_storage_rotate_index_db_create_snapshot() {
    check_rotation(&rows("metric"), |s| _ = s.create_snapshot(NO_DEADLINE).unwrap());
}

#[test]
fn legacy_storage_rotate_index_db_search_metric_names() {
    check_rotation(&rows("metric"), |s| _ = search_metric_groups(s, ".*", tr()));
}

#[test]
fn legacy_storage_rotate_index_db_search_label_names() {
    check_rotation(&rows("metric"), |s| _ = search_label_names(s, &[], tr()));
}

#[test]
fn legacy_storage_rotate_index_db_search_label_values() {
    check_rotation(&rows("metric"), |s| _ = search_label_values(s, "__name__", &[], tr()));
}

#[test]
fn legacy_storage_rotate_index_db_search_tag_value_suffixes() {
    check_rotation(&rows("metric."), |s| _ = search_tag_value_suffixes(s, "metric.", tr()));
}

#[test]
fn legacy_storage_rotate_index_db_search_graphite_paths() {
    check_rotation(&rows("metric."), |s| _ = search_graphite_paths(s, "*.*", tr()));
}

#[test]
fn legacy_storage_rotate_index_db_get_series_count() {
    check_rotation(&rows("metric"), |s| _ = s.get_series_count(NO_DEADLINE, tenant()).unwrap());
}

#[test]
fn legacy_storage_rotate_index_db_get_tsdb_status() {
    let date = (tr().min_timestamp / MSEC_PER_DAY) as u64;
    check_rotation(&rows("metric"), |s| {
        s.get_tsdb_status(NO_DEADLINE, &no_trace(), tenant(), &[], date, b"", 10, 1_000_000).unwrap();
    });
}

#[test]
fn legacy_storage_rotate_index_db_notify_read_write_mode() {
    check_rotation(&[], |s| {
        // Set read-only mode so that the background workers started by notify_read_write_mode exit early.
        s.is_read_only.store(true, Ordering::Relaxed);
        s.notify_read_write_mode();
    });
}

#[test]
fn legacy_storage_rotate_index_db_update_metrics() {
    check_rotation(&[], |s| _ = metrics(s));
}

#[test]
fn legacy_storage_rotate_index_db_search() {
    check_rotation(&rows("metric"), |s| {
        let mut search = Search::new(NO_DEADLINE, &no_trace(), s, &name_filter(".*"), tr(), 100_000).unwrap();
        while search.next_metric_block(NO_DEADLINE).unwrap() {
            let mut b = crate::storage::block::Block::default();
            search.block_ref().unwrap().must_read_block(&mut b);
        }
    });
}
