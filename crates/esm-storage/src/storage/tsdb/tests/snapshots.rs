use super::*;

#[test]
fn storage_add_rows_serial() {
    let dir = tempfile::tempdir().unwrap();
    let s = open_with_limits(dir.path());
    check_add_rows(&mut Rand::new(1), &s);
    s.must_close();
}

#[test]
fn storage_add_rows_concurrent() {
    let dir = tempfile::tempdir().unwrap();
    let s = open_with_limits(dir.path());
    run_concurrently(|n| check_add_rows(&mut Rand::new(n), &s));
    s.must_close();
}

fn open_with_limits(dir: &Path) -> Arc<Storage> {
    Storage::must_open(
        dir,
        OpenOptions {
            retention: 10 * RETENTION_31_DAYS,
            max_hourly_series: 100_000,
            max_daily_series: 100_000,
            ..OpenOptions::default()
        },
    )
}

fn check_add_rows(rng: &mut Rand, s: &Storage) {
    const ROWS_PER_ADD: usize = 1000;
    const ADDS_COUNT: usize = 10;
    let max_timestamp = esm_runtime::clock::now_millis();
    let min_timestamp = max_timestamp - s.retention_msecs + 3600 * 1000;
    for _ in 0..ADDS_COUNT {
        let mrs = generate_metric_rows(rng, ROWS_PER_ADD, "metric", time_range(min_timestamp, max_timestamp));
        s.add_rows(&mrs, DEFAULT_PRECISION_BITS);
    }

    // Verify the storage contains rows.
    let min_rows_expected = (ROWS_PER_ADD * ADDS_COUNT) as u64;
    let rows_count = |s| metrics(s).table_metrics.total.total_rows_count();
    assert!(rows_count(s) >= min_rows_expected);

    // Try creating a snapshot from the storage.
    let snapshot_name = s.create_snapshot(NO_DEADLINE).unwrap();
    // Verify the snapshot is visible
    assert!(s.must_list_snapshots().contains(&snapshot_name));

    // Try opening the storage from snapshot.
    let snapshot_path = s.path().join("snapshots").join(&snapshot_name);
    let s1 = open(&snapshot_path);
    // Verify the snapshot contains rows
    assert!(rows_count(&s1) >= min_rows_expected);

    // Verify that force merge for the snapshot leaves at most a single part per partition.
    // Zero parts are possible if the snapshot is created just after the partition has been created
    // by concurrent thread, but it didn't put the data into it yet.
    s1.force_merge_partitions("").unwrap();
    for ptw in s1.table().get_all_partitions() {
        let parts = ptw.pt().get_parts(true).len();
        assert!(parts <= 1, "unexpected number of parts for {} after force merge: {parts}", ptw.pt().name());
    }
    s1.must_close();

    // Delete the snapshot and make sure it is no longer visible.
    s.delete_snapshot(&snapshot_name).unwrap();
    assert!(!s.must_list_snapshots().contains(&snapshot_name));
}

#[test]
fn storage_snapshots_create_list_delete() {
    let mrs = generate_metric_rows(&mut Rand::new(1), 10000, "metric", time_range(date(2024, 1, 1), date(2024, 2, 29)));
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let s = open(&root);
    s.add_rows(&mrs, DEFAULT_PRECISION_BITS);
    s.debug_flush();

    let snapshot_name = s.create_snapshot(NO_DEADLINE).unwrap();
    assert_eq!(s.must_list_snapshots(), [&snapshot_name[..]]);

    let data = root.join("data");
    let snapshot = root.join("snapshots").join(&snapshot_name);
    let kinds = ["big", "small", "indexdb"];
    for kind in kinds {
        let snapshots_dir = data.join(kind).join("snapshots");
        // Check snapshot dir entries
        assert_eq!(
            list_dir_entries(&data.join(kind), Some(&snapshots_dir)),
            list_dir_entries(&snapshots_dir.join(&snapshot_name), None),
            "unexpected snapshot dir entries for {kind}"
        );
        // Check snapshot symlinks
        let symlink = snapshot.join("data").join(kind);
        assert_eq!(symlink.canonicalize().unwrap(), snapshots_dir.join(&snapshot_name));
    }

    // Check snapshot deletion.
    s.delete_snapshot(&snapshot_name).unwrap();
    assert_eq!(s.must_list_snapshots(), [""; 0]);
    assert!(!snapshot.exists());
    for kind in kinds {
        assert!(!data.join(kind).join("snapshots").join(&snapshot_name).exists());
    }
    assert!(s.delete_snapshot("../foo").is_err());
    s.must_close();
}

#[test]
fn canceled_snapshot_is_removed() {
    let dir = tempfile::tempdir().unwrap();
    let s = open(dir.path());
    s.add_rows(&[metric_row("m", &[], date(2024, 1, 1), 1.0)], 64);
    let err = s.create_snapshot(&|| anyhow::bail!("context canceled")).unwrap_err();
    assert_eq!(err.to_string(), "context canceled");
    assert_eq!(s.must_list_snapshots(), [""; 0]);
    for kind in ["big", "small", "indexdb"] {
        let path = dir.path().join("data").join(kind).join("snapshots");
        assert_eq!(std::fs::read_dir(path).unwrap().count(), 0, "{kind}");
    }
    s.must_close();
}

#[test]
fn storage_delete_stale_snapshots() {
    let dir = tempfile::tempdir().unwrap();
    let s = open_with_limits(dir.path());
    let mut rng = Rand::new(1);
    let max_timestamp = esm_runtime::clock::now_millis();
    for _ in 0..10 {
        let tr = time_range(max_timestamp - s.retention_msecs, max_timestamp);
        s.add_rows(&generate_metric_rows(&mut rng, 1000, "metric", tr), DEFAULT_PRECISION_BITS);
    }
    // Try creating a snapshot from the storage.
    let snapshot_name = s.create_snapshot(NO_DEADLINE).unwrap();

    // Delete snapshots older than 1 month
    s.must_delete_stale_snapshots(30 * DAY);
    assert_eq!(s.must_list_snapshots(), [snapshot_name]);

    // Delete the snapshot which is older than 1 nanoseconds
    std::thread::sleep(Duration::from_nanos(2));
    s.must_delete_stale_snapshots(Duration::from_nanos(1));
    assert_eq!(s.must_list_snapshots(), [""; 0]);
    s.must_close();
}
