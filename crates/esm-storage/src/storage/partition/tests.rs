use std::collections::BTreeSet;

use tempfile::TempDir;

use super::merger::get_max_out_bytes;
use super::*;
use crate::go_rand::Rand;
use crate::storage::index_db::IndexDb;
use crate::storage::index_db::tests::new_test_env as new_test_index_env;
use crate::storage::inmemory_part::InmemoryPart;
use crate::storage::inmemory_part::tests::metric_id;
use crate::storage::partition_search::PartitionSearch;
use crate::storage::time::MSEC_PER_HOUR;

/// 2025-03-23T14:07:56.999Z
const TIMESTAMP: i64 = 1_742_738_876_999;
/// `[2025-03-01T00:00:00Z..2025-03-31T23:59:59.999Z]`
const TIME_RANGE: TimeRange = TimeRange { min_timestamp: 1_740_787_200_000, max_timestamp: 1_743_465_599_999 };

/// An index, which holds only ids of deleted series.
pub(in crate::storage) struct TestIndex {
    pub(in crate::storage) deleted: Mutex<Arc<uint64set::Set>>,
    /// Called when the index is flushed to disk.
    on_flush_to_disk: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
}

impl PartitionIndex for TestIndex {
    type Metrics = ();

    fn deleted_metric_ids(&self) -> Arc<uint64set::Set> {
        Arc::clone(&self.deleted.lock())
    }
    fn notify_read_write_mode(&self) {}
    fn debug_flush(&self) {}
    fn flush_to_disk(&self) {
        if let Some(f) = &*self.on_flush_to_disk.lock() {
            f();
        }
    }
    fn create_snapshot_at(&self, check_canceled: CancelCheck<'_>, path: &Path) -> Result<()> {
        check_canceled()?;
        fs::must_mkdir_fail_if_exist(path);
        Ok(())
    }
    fn update_metrics(&self, _m: &mut ()) {}
    fn must_close(&self) {}
}

pub(in crate::storage) fn open_test_index(_args: IndexArgs<'_>) -> TestIndex {
    TestIndex { deleted: Mutex::default(), on_flush_to_disk: Mutex::default() }
}

pub(in crate::storage) fn new_test_env(retention_msecs: i64) -> Arc<PartitionEnv> {
    Arc::new(PartitionEnv { retention_msecs, is_read_only: Arc::default() })
}

/// The maximum retention, as in Go tests.
const MAX_RETENTION_MSECS: i64 = 100 * 12 * 31 * 24 * MSEC_PER_HOUR;

pub(in crate::storage) type TestPartition = Partition<TestIndex>;

pub(in crate::storage) fn create_test_partition(
    dir: &TempDir,
    timestamp: i64,
    env: Arc<PartitionEnv>,
) -> Arc<TestPartition> {
    let [small, big, indexdb] = ["small", "big", "indexdb"].map(|name| dir.path().join(name));
    TestPartition::must_create(timestamp, &small, &big, &indexdb, env, open_test_index)
}

pub(in crate::storage) fn reopen_test_partition(pt: &TestPartition) -> Arc<TestPartition> {
    let paths = [pt.small_parts_path(), pt.big_parts_path(), pt.index_db_parts_path()];
    TestPartition::must_open(paths[0], paths[1], paths[2], Arc::clone(&pt.env), open_test_index)
}

#[test]
fn partition_get_max_out_bytes() {
    let n = get_max_out_bytes(Path::new("."), 1);
    assert!(n >= 1000, "too small free space remained in the current directory: {n}");
}

fn new_test_part_wrappers_for_sizes(sizes: &[u64]) -> PartWrappers {
    sizes.iter().map(|&size| PartWrapper::new(Part::with_size(size), 0)).collect()
}

fn sizes(pws: &PartWrappers) -> Vec<u64> {
    pws.iter().map(|pw| pw.p.size).collect()
}

#[test]
fn append_parts_to_merge() {
    let f = |max_parts_to_merge: usize, initial: &[u64], expected: &[u64]| {
        let pws = new_test_part_wrappers_for_sizes(initial);
        let mut pms = Vec::new();
        select::append_parts_to_merge(&mut pms, &pws, max_parts_to_merge, 1_000_000_000);
        assert_eq!(sizes(&pms), expected, "maxPartsToMerge={max_parts_to_merge}, initialSizes={initial:?}");
        // The callers look up the returned parts in the source list, so these must be the same parts, and the list must be kept.
        assert!(pms.iter().all(|pw| select::contains(&pws, pw)), "{initial:?}");
        assert_eq!(sizes(&pws), initial);

        // Appending to a non-empty list keeps what it has.
        let prefix = new_test_part_wrappers_for_sizes(&[1, 2, 3]);
        let mut appended = prefix.clone();
        select::append_parts_to_merge(&mut appended, &pws, max_parts_to_merge, 1_000_000_000);
        assert!(appended.iter().zip(&prefix).all(|(a, b)| Arc::ptr_eq(a, b)), "{initial:?}");
        assert_eq!(sizes(&appended)[prefix.len()..], *expected, "{initial:?}");
    };
    f(2, &[], &[]);
    f(2, &[123], &[]);
    f(2, &[4, 2], &[]);
    f(2, &[128, 64, 32, 16, 8, 4, 2, 1], &[]);
    f(4, &[128, 64, 32, 10, 9, 7, 3, 1], &[3, 7, 9, 10]);
    f(2, &[128, 64, 32, 16, 8, 4, 2, 2], &[2, 2]);
    f(4, &[128, 64, 32, 16, 8, 4, 2, 2], &[2, 2, 4, 8]);
    f(2, &[1, 1], &[1, 1]);
    f(2, &[2, 2, 2], &[2, 2]);
    f(2, &[4, 2, 4], &[4, 4]);
    f(2, &[1, 3, 7, 2], &[]);
    f(3, &[1, 3, 7, 2], &[1, 2, 3]);
    f(4, &[1, 3, 7, 2], &[1, 2, 3]);
    f(5, &[1, 3, 7, 2], &[]);
    f(4, &[1_000_000, 3_000_000, 7_000_000, 2_000_000], &[1_000_000, 2_000_000, 3_000_000]);
    f(4, &[2, 3, 7, 2], &[2, 2, 3]);
    f(5, &[2, 3, 7, 2], &[]);
    f(3, &[11, 1, 10, 100, 10], &[10, 10, 11]);
}

#[test]
fn append_parts_to_merge_many_parts() {
    // Verify that big number of parts are merged into minimal number of parts using minimum merges.
    let mut rng = Rand::new(1);
    // Go wraps negative numbers when converting them to uint32.
    let initial: Vec<u64> = (0..1024).map(|_| u64::from((rng.norm_float64() * 1e9) as i64 as u32) + 1).collect();
    assert_eq!(initial[..3], [3_061_209_119 + 1, 4_168_619_786 + 1, 3_773_972_725 + 1], "unlike Go");
    let max_out_size = initial.iter().sum();
    let mut pws = new_test_part_wrappers_for_sizes(&initial);

    let mut iterations_count = 0;
    let mut size_merged_total = 0;
    loop {
        let mut pms = Vec::new();
        select::append_parts_to_merge(&mut pms, &pws, DEFAULT_PARTS_TO_MERGE, max_out_size);
        if pms.is_empty() {
            break;
        }
        let size = sizes(&pms).iter().sum();
        pws.retain(|pw| !select::contains(&pms, pw));
        pws.push(PartWrapper::new(Part::with_size(size), 0));
        size_merged_total += size;
        iterations_count += 1;
    }
    let sizes = sizes(&pws);
    let size_total: u64 = sizes.iter().sum();
    assert_eq!(size_total, max_out_size);
    let overhead = size_merged_total as f64 / size_total as f64;
    assert!(overhead <= 2.1, "too big overhead={overhead}; sizes={sizes:?}, iterationsCount={iterations_count}");
    assert!(sizes.len() <= 18, "too many sizes; sizes={sizes:?}, iterationsCount={iterations_count}");
}

fn new_test_part_wrappers(parts_count: usize, timestamp: i64) -> PartWrappers {
    let rows: Vec<_> = (0..10)
        .map(|i| RawRow { tsid: metric_id(i), value: i as f64, timestamp: timestamp + i as i64, precision_bits: 64 })
        .collect();
    (0..parts_count)
        .map(|_| PartWrapper::new(Part::from_inmemory_part(Arc::new(InmemoryPart::from_rows(&rows))), 0))
        .collect()
}

#[test]
fn merge_in_memory_parts_empty_result() {
    let dir = tempfile::tempdir().unwrap();
    let pt = create_test_partition(&dir, 0, new_test_env(1000));
    let pws = pt.must_merge_inmemory_parts(new_test_part_wrappers(5, 0));
    assert!(pws.is_empty(), "unexpected non-empty result: {}", pws.len());
    pt.must_close();
}

#[test]
fn merge_in_memory_parts_final_pws_ref_count() {
    let dir = tempfile::tempdir().unwrap();
    let now = clock::now_millis();
    let pt = create_test_partition(&dir, now, new_test_env(MAX_RETENTION_MSECS));
    let ref_counts = |parts: &[std::sync::Weak<Part>]| -> BTreeSet<usize> {
        parts.iter().map(std::sync::Weak::strong_count).collect()
    };

    // single source part wrapper
    let pws = new_test_part_wrappers(1, now);
    let src = Arc::clone(&pws[0]);
    let parts = [Arc::downgrade(&src.p)];
    assert_eq!(ref_counts(&parts), [1].into());
    let result = pt.must_merge_inmemory_parts_final(pws).unwrap();
    assert!(Arc::ptr_eq(&result, &src), "the original wrapper must be returned for a single source part");
    assert_eq!(ref_counts(&parts), [1].into());

    // many source part wrappers
    let pws = new_test_part_wrappers(100, now);
    let parts: Vec<_> = pws.iter().map(|pw| Arc::downgrade(&pw.p)).collect();
    assert_eq!(ref_counts(&parts), [1].into());
    let result = pt.must_merge_inmemory_parts_final(pws).unwrap();
    assert_eq!(ref_counts(&parts), [0].into());
    assert_eq!(Arc::strong_count(&result.p), 1);
    pt.must_close();
}

#[test]
fn must_create_partition() {
    let dir = tempfile::tempdir().unwrap();
    let [small, big, indexdb] = ["small", "big", "indexdb"].map(|name| dir.path().join(name));
    for path in [&small, &big, &indexdb] {
        assert!(!path.exists(), "the directory must not exist: {path:?}");
    }
    let env = new_test_env(0);
    let opener = IndexDb::opener(&Arc::new(new_test_index_env(false)));
    let got = Partition::must_create(TIMESTAMP, &small, &big, &indexdb, Arc::clone(&env), opener);
    for (got, parent) in
        [(got.small_parts_path(), small), (got.big_parts_path(), big), (got.index_db_parts_path(), indexdb)]
    {
        assert_eq!(got, parent.join("2025_03"));
        assert!(got.is_dir(), "the directory hasn't been created: {got:?}");
    }
    assert!(Arc::ptr_eq(&got.env, &env));
    assert_eq!((got.name(), got.time_range()), ("2025_03", TIME_RANGE));
    let parts_json = std::fs::read_to_string(got.small_parts_path().join(PARTS_FILENAME)).unwrap();
    assert_eq!(parts_json, r#"{"Small":[],"Big":[]}"#);
    got.must_close();
}

fn open(dir: &TempDir, paths: [&str; 3], env: &Arc<PartitionEnv>) -> Arc<TestPartition> {
    let paths = paths.map(|path| dir.path().join(path));
    TestPartition::must_open(&paths[0], &paths[1], &paths[2], Arc::clone(env), open_test_index)
}

/// Like [`open`], with the index used in production, as the Go tests of opening a partition do.
fn open_with_index_db(dir: &TempDir, paths: [&str; 3], env: &Arc<PartitionEnv>) -> Arc<Partition<IndexDb>> {
    let paths = paths.map(|path| dir.path().join(path));
    let opener = IndexDb::opener(&Arc::new(new_test_index_env(false)));
    Partition::must_open(&paths[0], &paths[1], &paths[2], Arc::clone(env), opener)
}

#[test]
fn must_open_partition() {
    let dir = tempfile::tempdir().unwrap();
    let env = new_test_env(0);
    let paths = ["small/2025_03", "big/2025_03", "indexdb/2025_03"];
    let got = open_with_index_db(&dir, paths, &env);
    for (got, want) in [got.small_parts_path(), got.big_parts_path(), got.index_db_parts_path()].into_iter().zip(paths)
    {
        assert_eq!(got, dir.path().join(want));
        assert!(got.is_dir(), "the directory hasn't been created: {got:?}");
    }
    assert!(Arc::ptr_eq(&got.env, &env));
    assert_eq!((got.name(), got.time_range()), ("2025_03", TIME_RANGE));
    got.must_close();
}

#[test]
#[should_panic(expected = "cannot obtain partition time range from smallPartsPath")]
fn must_open_partition_invalid_partition_name() {
    let dir = tempfile::tempdir().unwrap();
    open_with_index_db(
        &dir,
        ["small/2025_03_invalid", "big/2025_03_invalid", "indexdb/2025_03_invalid"],
        &new_test_env(0),
    );
}

#[test]
#[should_panic(expected = "doesn't match smallPartsPath")]
fn must_open_partition_small_and_big_parts_paths_are_not_the_same() {
    let dir = tempfile::tempdir().unwrap();
    open_with_index_db(&dir, ["small/2025_03", "big/2025_04", "indexDB/2025_04"], &new_test_env(0));
}

fn test_rows(series: u64, rows_per_series: i64) -> Vec<RawRow> {
    (0..rows_per_series)
        .flat_map(|i| {
            (0..series).map(move |id| RawRow {
                tsid: metric_id(id),
                timestamp: TIMESTAMP + i * 1000,
                value: (id as i64 * i) as f64,
                precision_bits: 64,
            })
        })
        .collect()
}

fn count_rows(pt: &TestPartition, series: u64) -> usize {
    let tsids = Arc::new((0..series).map(metric_id).collect());
    let mut pts = PartitionSearch::new(pt, &tsids, TIME_RANGE).unwrap();
    let mut n = 0;
    while pts.next_block().unwrap() {
        n += pts.block_ref().unwrap().rows_count();
    }
    n
}

/// Covers force merge, removal of deleted series, snapshots, and deletion of obsolete parts.
#[test]
fn force_merge_and_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let pt = create_test_partition(&dir, TIMESTAMP, new_test_env(MAX_RETENTION_MSECS));
    let rows = test_rows(100, 30);
    for rows in rows.chunks(500) {
        pt.add_rows(rows);
        pt.debug_flush();
    }
    assert_eq!(count_rows(&pt, 100), rows.len());

    let snapshot = ["snapshot/small/2025_03", "snapshot/big/2025_03", "snapshot/indexdb/2025_03"];
    let paths = snapshot.map(|path| dir.path().join(path));
    pt.create_snapshot_at(&|| Ok(()), &paths[0], &paths[1], &paths[2]).unwrap();
    let canceled = pt.create_snapshot_at(
        &|| anyhow::bail!("canceled"),
        &dir.path().join("canceled/small"),
        &dir.path().join("canceled/big"),
        &dir.path().join("canceled/indexdb"),
    );
    assert_eq!(canceled.unwrap_err().to_string(), "canceled");

    // Deleted series aren't visible, and are removed by the merge.
    let mut deleted = uint64set::Set::default();
    deleted.add(7);
    *pt.idb().deleted.lock() = Arc::new(deleted);
    let remaining = rows.len() - 30;
    assert_eq!(count_rows(&pt, 100), remaining);
    // Background merges may be active, while the forced merge needs all the parts.
    let mut m = PartitionMetrics::default();
    while m.small_parts_count + m.big_parts_count != 1 || m.total_rows_count() != remaining as u64 {
        pt.force_merge_all_parts(&AtomicBool::new(false)).unwrap();
        m = PartitionMetrics::default();
        pt.update_metrics(&mut m);
    }
    assert_eq!(m.small_rows_deleted + m.big_rows_deleted, 30);
    assert_eq!(count_rows(&pt, 100), remaining);
    let dirs = std::fs::read_dir(pt.small_parts_path()).unwrap().filter(|e| e.as_ref().unwrap().path().is_dir());
    assert_eq!(dirs.count(), 1, "obsolete parts must be deleted");
    pt.must_close();

    let pt = reopen_test_partition(&pt);
    assert_eq!(count_rows(&pt, 100), remaining);
    pt.must_close();

    let pt = open(&dir, snapshot, &new_test_env(MAX_RETENTION_MSECS));
    assert_eq!(count_rows(&pt, 100), rows.len());
    pt.must_close();
    pt.delete_data();
    assert!(!paths[0].exists());
}

#[test]
fn stale_parts_are_removed() {
    let dir = tempfile::tempdir().unwrap();
    let pt = create_test_partition(&dir, TIMESTAMP, new_test_env(3600 * 1000));
    pt.add_rows(&test_rows(3, 5));
    pt.debug_flush();
    pt.remove_stale_parts();
    let mut m = PartitionMetrics::default();
    pt.update_metrics(&mut m);
    assert_eq!((m.total_rows_count(), m.inmemory_rows_deleted), (0, 15));
    pt.must_close();
}

/// Covers conversion of multiple full buffers, which are flushed when there are enough of them.
#[test]
fn many_rows_are_combined_into_few_parts() {
    let dir = tempfile::tempdir().unwrap();
    let pt = create_test_partition(&dir, TIMESTAMP, new_test_env(MAX_RETENTION_MSECS));
    let mut deleted = uint64set::Set::default();
    deleted.add(3);
    *pt.idb().deleted.lock() = Arc::new(deleted);
    let rows = test_rows(1000, 700);
    rows.chunks(100_000).for_each(|rows| pt.add_rows(rows));
    pt.debug_flush();

    let mut m = PartitionMetrics::default();
    pt.update_metrics(&mut m);
    assert_eq!(m.pending_rows, 0);
    assert!(m.inmemory_parts_count <= 2, "too many parts: {}", m.inmemory_parts_count);
    // The background flusher may kick in on a slow machine.
    if m.inmemory_parts_count == 1 {
        assert_eq!((m.inmemory_rows_count, m.inmemory_blocks_count), (699_300, 999));
        assert_eq!((m.inmemory_rows_merged, m.inmemory_rows_deleted), (699_300, 700));
    }
    assert_eq!(count_rows(&pt, 1000), 699_300);
    pt.must_close();
}

/// Rows must become visible and then must be stored to disk without explicit flushes.
#[test]
fn background_flush() {
    let dir = tempfile::tempdir().unwrap();
    let pt = create_test_partition(&dir, TIMESTAMP, new_test_env(MAX_RETENTION_MSECS));
    pt.add_rows(&test_rows(10, 10));
    let wait_for = |what: &str, is_done: &dyn Fn(&PartitionMetrics<()>) -> bool| {
        let start = std::time::Instant::now();
        loop {
            let mut m = PartitionMetrics::default();
            pt.update_metrics(&mut m);
            if is_done(&m) {
                return start.elapsed();
            }
            // It takes a few seconds, but on Windows the antivirus scans the files of all the tests running meanwhile.
            assert!(start.elapsed() < Duration::from_secs(300), "timeout when waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let elapsed = wait_for("visible rows", &|m| m.inmemory_rows_count == 100);
    assert!(elapsed > Duration::from_millis(1500), "too early flush: {elapsed:?}");
    wait_for("rows on disk", &|m| m.small_rows_count == 100);
    let parts_json = std::fs::read_to_string(pt.small_parts_path().join(PARTS_FILENAME)).unwrap();
    assert!(parts_json.len() > r#"{"Small":[],"Big":[]}"#.len(), "{parts_json}");
    pt.must_close();
}

/// A crash mustn't leave rows without their index entries.
#[test]
fn index_is_flushed_before_rows_are_stored() {
    let dir = tempfile::tempdir().unwrap();
    let pt = create_test_partition(&dir, TIMESTAMP, new_test_env(MAX_RETENTION_MSECS));
    let parts_file = pt.small_parts_path().join(PARTS_FILENAME);
    // The lists of stored parts during flushes of the index.
    let lists = Arc::new(Mutex::new(Vec::new()));
    let (path, dst) = (parts_file.clone(), Arc::clone(&lists));
    *pt.idb().on_flush_to_disk.lock() = Some(Box::new(move || {
        dst.lock().push(std::fs::read_to_string(&path).unwrap());
    }));

    // A single part is stored as is, while multiple parts are merged.
    for inmemory_parts in [1, 3] {
        let before = std::fs::read_to_string(&parts_file).unwrap();
        lists.lock().clear();
        for _ in 0..inmemory_parts {
            pt.add_rows(&test_rows(10, 10));
            pt.debug_flush();
        }
        pt.flush_inmemory_rows_to_files();
        assert_ne!(std::fs::read_to_string(&parts_file).unwrap(), before, "the rows must be stored");
        assert_eq!(lists.lock().first(), Some(&before), "inmemory_parts={inmemory_parts}");
    }
    pt.must_close();
}

/// `Path::join` with an absolute name replaces the base, and `..` leaves it.
#[test]
fn part_names_with_a_path_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let small = dir.path().join("small/2025_03");
    let outside = dir.path().join("outside");
    for path in [&small, &dir.path().join("big/2025_03"), &outside] {
        std::fs::create_dir_all(path).unwrap();
    }
    for name in [outside.to_str().unwrap(), "../../outside", "", ".", "..", "./a", "a/", "a/b"] {
        for key in ["Small", "Big"] {
            let json = serde_json::to_vec(&std::collections::HashMap::from([(key, [name])])).unwrap();
            std::fs::write(small.join(PARTS_FILENAME), json).unwrap();
            let open =
                || open(&dir, ["small/2025_03", "big/2025_03", "indexdb/2025_03"], &new_test_env(0)).must_close();
            let err = std::panic::catch_unwind(std::panic::AssertUnwindSafe(open)).expect_err(name);
            let err = err.downcast_ref::<String>().unwrap();
            assert!(err.contains("FATAL") && err.contains("invalid part name"), "{key} {name:?}: {err}");
        }
    }
}
