use std::sync::Weak;

use super::*;
use crate::mergeset::encoding::{InmemoryBlock, Item, MAX_INMEMORY_BLOCK_SIZE};
use crate::mergeset::part_wrapper::PartWrapper;
use crate::mergeset::table_search::TableSearch;
use crate::mergeset::testutil::{Rand, TestDir, counting_callback, open_table};

#[test]
fn table_open_close() {
    let dir = TestDir::new();
    let path = dir.path("table");
    // Create a new table and close it.
    open_table(&path, None).must_close();
    // Re-open created table multiple times.
    for _ in 0..4 {
        open_table(&path, None).must_close();
    }
}

#[test]
fn table_add_items_too_long_item() {
    let dir = TestDir::new();
    let tb = open_table(&dir.path("table"), None);
    tb.add_items([vec![0; MAX_INMEMORY_BLOCK_SIZE + 1].as_slice()]);
    let mut m = TableMetrics::default();
    tb.update_metrics(&mut m);
    assert_eq!((m.pending_items, m.items_added), (0, 1));
    assert!(m.too_long_items_dropped_total >= 1);
    tb.must_close();
}

fn total_items_count(tb: &Table) -> u64 {
    let mut m = TableMetrics::default();
    tb.update_metrics(&mut m);
    m.total_items_count()
}

fn check_reopened_table(path: &Path, items_count: u64) {
    for _ in 0..10 {
        let tb = open_table(path, None);
        assert_eq!(total_items_count(&tb), items_count, "unexpected itemsCount after re-opening");
        tb.must_close();
    }
}

/// Adds items with `add_items` to a new table and then to the re-opened one, and verifies their number.
fn check_add_items(prepare_block: Option<PrepareBlockCallback>, mut add_items: impl FnMut(&Table, usize)) {
    const ITEMS_COUNT: usize = 10_000;
    const MORE_ITEMS_COUNT: usize = 3 * ITEMS_COUNT;
    let dir = TestDir::new();
    let path = dir.path("table");
    let (flushes, flush_callback) = counting_callback();
    let read_only = Arc::new(AtomicBool::new(false));
    let tb = Table::must_open(&path, Duration::ZERO, Some(flush_callback), Duration::ZERO, prepare_block, read_only);
    add_items(&tb, ITEMS_COUNT);

    // Verify items count after pending items flush.
    tb.debug_flush();
    assert!(flushes.load(Ordering::Relaxed) > 0, "unexpected zero flushes");
    assert_eq!(total_items_count(&tb), ITEMS_COUNT as u64);
    tb.must_close();

    // Re-open the table and make sure itemsCount remains the same.
    check_reopened_table(&path, ITEMS_COUNT as u64);

    // Add more items in order to verify merge between inmemory parts and file-based parts.
    let tb = open_table(&path, None);
    add_items(&tb, MORE_ITEMS_COUNT);
    tb.must_close();

    // Re-open the table and verify itemsCount again.
    check_reopened_table(&path, (ITEMS_COUNT + MORE_ITEMS_COUNT) as u64);
}

fn add_random_items(r: &mut Rand, tb: &Table, items_count: usize) {
    for _ in 0..items_count {
        let mut item = r.bytes();
        item.truncate(MAX_INMEMORY_BLOCK_SIZE);
        tb.add_items([item.as_slice()]);
    }
}

#[test]
fn table_add_items_serial() {
    let mut r = Rand::new(1);
    check_add_items(None, |tb, items_count| add_random_items(&mut r, tb, items_count));
}

#[test]
fn table_add_items_concurrent() {
    const THREADS: usize = 6;
    let prepare_block: PrepareBlockCallback = Arc::new(|_: &mut Vec<u8>, _: &mut Vec<Item>| {});
    check_add_items(Some(prepare_block), |tb, items_count| {
        let left = AtomicUsize::new(items_count);
        std::thread::scope(|s| {
            for n in 0..THREADS {
                let left = &left;
                s.spawn(move || {
                    let mut r = Rand::new(n as i64);
                    while left.try_update(Ordering::Relaxed, Ordering::Relaxed, |x| x.checked_sub(1)).is_ok() {
                        add_random_items(&mut r, tb, 1);
                    }
                });
            }
        });
    });
}

#[test]
fn table_add_items_concurrent_stress() {
    let raw_items = RawItemsConfig { shards: 10, max_blocks_per_shard: 3 };
    let blocks_needed = raw_items.shards * raw_items.max_blocks_per_shard * 10;

    let dir = TestDir::new();
    let path = dir.path("table");
    let (flushes, flush_callback) = counting_callback();
    let options = Options {
        flush_interval: Duration::ZERO,
        flush_callback: Some(flush_callback),
        flush_callback_interval: Duration::ZERO,
        prepare_block: Some(Arc::new(|_: &mut Vec<u8>, _: &mut Vec<Item>| {})),
        is_read_only: Arc::default(),
        raw_items,
    };
    let tb = Table::must_open_with(&path, options);
    let items: Vec<_> = (0..blocks_needed).map(|j| vec![j as u8; MAX_INMEMORY_BLOCK_SIZE - 10]).collect();
    tb.add_items(items.iter().map(Vec::as_slice));

    // Verify items count after pending items flush.
    tb.debug_flush();
    assert!(flushes.load(Ordering::Relaxed) > 0, "unexpected zero flushes");
    assert_eq!(total_items_count(&tb), blocks_needed as u64);
    tb.must_close();

    // Re-open the table and make sure itemsCount remains the same.
    check_reopened_table(&path, blocks_needed as u64);
}

#[test]
fn table_create_snapshot_at() {
    const ITEMS_COUNT: usize = 300_000;
    let dir = TestDir::new();
    let path = dir.path("table");
    let tb = open_table(&path, None);

    // Write a lot of items into the table, so background merges would start.
    let key = |i: usize| format!("item {i}").into_bytes();
    for i in 0..ITEMS_COUNT {
        tb.add_items([key(i).as_slice()]);
    }

    // Close and open the table in order to flush all the data to disk before creating snapshots.
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/4272#issuecomment-1550221840
    tb.must_close();
    let tb = open_table(&path, None);

    // Create multiple snapshots.
    let (snapshot1, snapshot2) = (dir.path("test-snapshot1"), dir.path("test-snapshot2"));
    tb.create_snapshot_at(&snapshot1, || Ok(())).unwrap();
    tb.create_snapshot_at(&snapshot2, || Ok(())).unwrap();
    // Not in the Go test: the variant which logs, used for a legacy IndexDB.
    let legacy_snapshot = dir.path("test-legacy-snapshot");
    tb.legacy_create_snapshot_at(&legacy_snapshot, || Ok(())).unwrap();

    // Verify snapshots contain all the data.
    let tables = [tb, open_table(&snapshot1, None), open_table(&snapshot2, None), open_table(&legacy_snapshot, None)];
    let mut searches = tables.each_ref().map(|tb| TableSearch::new(tb, false));
    for i in 0..ITEMS_COUNT {
        let key = key(i);
        for (n, ts) in searches.iter_mut().enumerate() {
            assert!(ts.first_item_with_prefix(&key).unwrap(), "cannot find item[{i}] in table {n}");
            assert_eq!(ts.item(), key, "unexpected item found in table {n}");
        }
    }
    drop(searches);
    tables.into_iter().for_each(Table::must_close);
}

/// A snapshot includes the in-memory parts which are being merged in the background when it is requested.
#[test]
fn snapshot_includes_inmemory_parts_in_merge() {
    const PARTS_COUNT: usize = 20;
    let dir = TestDir::new();
    let read_only = Arc::new(AtomicBool::new(true));
    let hour = Duration::from_secs(3600);
    let slow_merge: PrepareBlockCallback =
        Arc::new(|_: &mut Vec<u8>, _: &mut Vec<Item>| std::thread::sleep(Duration::from_millis(200)));
    let tb = Table::must_open(dir.path("table"), hour, None, hour, Some(slow_merge), read_only.clone());
    for i in 0..PARTS_COUNT {
        tb.add_items([format!("item {i:02}").as_bytes()]);
        tb.debug_flush();
    }
    // Start a background merge.
    read_only.store(false, Ordering::Relaxed);
    tb.notify_read_write_mode();
    assert!(tb.inner.parts.lock().inmemory.iter().any(|pw| pw.is_in_merge()));

    let snapshot = dir.path("snapshot");
    tb.create_snapshot_at(&snapshot, || Ok(())).unwrap();
    let snapshot = open_table(&snapshot, None);
    assert_eq!(total_items_count(&snapshot), PARTS_COUNT as u64);
    assert_eq!(total_items_count(&tb), PARTS_COUNT as u64);
}

/// A snapshot includes everything added before it is requested, even if other threads are flushing it.
#[test]
fn snapshot_includes_items_flushed_concurrently() {
    const THREADS: usize = 3;
    let dir = TestDir::new();
    let tb = open_table(&dir.path("table"), None);
    let items_added = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    std::thread::scope(|s| {
        for n in 0..THREADS {
            let (tb, items_added, stop) = (&tb, &items_added, &stop);
            s.spawn(move || {
                for i in 0.. {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    let items: Vec<_> = (0..100).map(|j| format!("item {n} {i} {j}").into_bytes()).collect();
                    tb.add_items(items.iter().map(Vec::as_slice));
                    items_added.fetch_add(items.len(), Ordering::Release);
                    tb.debug_flush();
                }
            });
        }
        let results: Vec<_> = (0..30)
            .map(|i| {
                let path = dir.path(&format!("snapshot{i}"));
                let want = items_added.load(Ordering::Acquire) as u64;
                tb.create_snapshot_at(&path, || Ok(())).unwrap();
                (total_items_count(&open_table(&path, None)), want)
            })
            .collect();
        stop.store(true, Ordering::Relaxed);
        for (i, (got, want)) in results.into_iter().enumerate() {
            assert!(got >= want, "snapshot {i} has {got} items; want at least {want}");
        }
    });
}

/// Threads flush the items of each other when shards become full.
#[test]
fn flush_to_files_includes_items_moved_by_other_threads() {
    let dir = TestDir::new();
    let slow_merge: PrepareBlockCallback =
        Arc::new(|_: &mut Vec<u8>, _: &mut Vec<Item>| std::thread::sleep(Duration::from_millis(1)));
    let options = Options {
        flush_interval: Duration::from_secs(3600),
        flush_callback: None,
        flush_callback_interval: Duration::ZERO,
        prepare_block: Some(slow_merge),
        is_read_only: Arc::default(),
        raw_items: RawItemsConfig { shards: 2, max_blocks_per_shard: 2 },
    };
    let tb = Table::must_open_with(&dir.path("table"), options);
    let items_added = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for n in 0..4 {
            let (tb, items_added) = (&tb, &items_added);
            s.spawn(move || {
                for i in 0..400 {
                    let mut item = format!("item {n} {i} ").into_bytes();
                    item.resize(MAX_INMEMORY_BLOCK_SIZE / 3, b'x');
                    tb.add_items([item.as_slice()]);
                    items_added.fetch_add(1, Ordering::Release);
                    if n > 0 || i % 4 > 0 {
                        continue;
                    }
                    let want = items_added.load(Ordering::Acquire) as u64;
                    tb.flush_to_files();
                    let got: u64 = tb.inner.parts.lock().file.iter().map(|pw| pw.p.ph.items_count).sum();
                    assert!(got >= want, "flush {i}: got {got} items in files; want at least {want}");
                }
            });
        }
    });
    tb.must_close();
}

#[test]
fn cancelled_snapshot_returns_the_error() {
    let dir = TestDir::new();
    let tb = open_table(&dir.path("table"), None);
    tb.add_items([&b"foo"[..]]);
    let err = tb.create_snapshot_at(dir.path("snapshot"), || anyhow::bail!("context canceled")).unwrap_err();
    assert_eq!(err.to_string(), "context canceled");
}

#[test]
fn table_must_merge_inmemory_parts_final_pws_ref_count() {
    let dir = TestDir::new();
    let tb = open_table(&dir.path("table"), None);

    let generate_part_wrappers = |n: usize| -> Parts {
        let new_part = |i| {
            let mut ib = InmemoryBlock::default();
            assert!(ib.add(&[i as u8; 1024]));
            tb.inner.create_inmemory_part(vec![ib]).unwrap()
        };
        (0..n).map(new_part).collect()
    };
    // Weak references don't affect the ref count.
    let downgrade = |pws: &Parts| pws.iter().map(Arc::downgrade).collect::<Vec<_>>();
    let assert_ref_count = |pws: &[Weak<PartWrapper>], want: usize| {
        assert!(pws.iter().all(|pw| pw.strong_count() == want), "unexpected inmemory part wrapper ref count");
    };

    // single source part wrapper
    let pws = generate_part_wrappers(1);
    let refs = downgrade(&pws);
    assert_ref_count(&refs, 1);
    let pw_final = tb.inner.must_merge_inmemory_parts_final(pws);
    assert!(std::ptr::eq(Arc::as_ptr(&pw_final), refs[0].as_ptr()), "must return the original wrapper");
    assert_ref_count(&refs, 1);

    // many source part wrappers
    let pws = generate_part_wrappers(100);
    let refs = downgrade(&pws);
    assert_ref_count(&refs, 1);
    let pw_final = tb.inner.must_merge_inmemory_parts_final(pws);
    assert_ref_count(&refs, 0);
    assert_eq!(Arc::strong_count(&pw_final), 1);
    assert_eq!(pw_final.p.ph.items_count, 100);
}

/// Items become visible and then reach the disk without explicit flushes.
#[test]
fn background_flushers_store_items() {
    let dir = TestDir::new();
    let (flushes, flush_callback) = counting_callback();
    let interval = Duration::from_secs(1);
    let tb = Table::must_open(dir.path("table"), interval, Some(flush_callback), interval, None, Arc::default());
    tb.add_items([&b"foo"[..], b"bar"]);
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let mut m = TableMetrics::default();
        tb.update_metrics(&mut m);
        if m.file_items_count == 2 && flushes.load(Ordering::Relaxed) > 0 {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "items aren't flushed: {m:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut ts = TableSearch::new(&tb, false);
    assert!(ts.first_item_with_prefix(b"foo").unwrap());
}

/// Adding is paused when there are too many in-memory parts, and resumes after they are merged.
#[test]
fn too_many_inmemory_parts_pause_ingestion() {
    let dir = TestDir::new();
    let read_only = Arc::new(AtomicBool::new(true));
    let hour = Duration::from_secs(3600);
    let tb = Table::must_open(dir.path("table"), hour, None, hour, None, read_only.clone());
    let add_part = |i: usize| {
        tb.add_items([format!("item {i}").as_bytes()]);
        tb.debug_flush();
    };
    (0..MAX_INMEMORY_PARTS).for_each(add_part);
    std::thread::scope(|s| {
        let blocked = s.spawn(|| add_part(MAX_INMEMORY_PARTS));
        std::thread::sleep(Duration::from_millis(100));
        assert!(!blocked.is_finished());
        read_only.store(false, Ordering::Relaxed);
        tb.notify_read_write_mode();
        blocked.join().unwrap();
    });
    let mut m = TableMetrics::default();
    tb.update_metrics(&mut m);
    assert_eq!(m.inmemory_parts_limit_reached_count, 1);
    assert_eq!(m.total_items_count(), MAX_INMEMORY_PARTS as u64 + 1);
}

/// A crash may leave directories which aren't listed in parts.json.
#[test]
fn unlisted_parts_are_deleted_and_missing_list_is_restored() {
    let dir = TestDir::new();
    let path = dir.path("table");
    let tb = open_table(&path, None);
    tb.add_items([&b"foo"[..]]);
    tb.must_close();

    let garbage = path.join("0000000000000001");
    std::fs::create_dir(&garbage).unwrap();
    let tb = open_table(&path, None);
    assert!(!garbage.exists());
    assert_eq!(total_items_count(&tb), 1);
    tb.must_close();

    // Versions prior to v1.90.0 had no parts.json.
    let parts_file = path.join("parts.json");
    let list = std::fs::read(&parts_file).unwrap();
    std::fs::remove_file(&parts_file).unwrap();
    for name in ["txn", "tmp", "snapshots", "cache"] {
        std::fs::create_dir(path.join(name)).unwrap();
    }
    let tb = open_table(&path, None);
    assert_eq!(total_items_count(&tb), 1);
    tb.must_close();
    assert_eq!(std::fs::read(&parts_file).unwrap(), list);
}

/// Items taken by the periodic flusher are neither in the raw items nor in the parts for a while. Explicit flushes wait
/// for them with the help of the lock.
#[test]
fn periodic_flusher_locks_moved_items() {
    let dir = TestDir::new();
    let tb = open_table(&dir.path("table"), None);
    // Suspend the flusher before it registers the new part.
    let parts = tb.inner.parts.lock();
    tb.add_items([&b"foo"[..]]);
    let start = std::time::Instant::now();
    while tb.inner.raw_items.len() > 0 {
        assert!(start.elapsed() < Duration::from_secs(60), "the items aren't flushed");
        std::thread::sleep(Duration::from_millis(1));
    }
    let is_locked = tb.inner.raw_items_moves.try_write().is_none();
    drop(parts);
    assert!(is_locked);

    tb.debug_flush();
    assert_eq!(total_items_count(&tb), 1);
    tb.must_close();
}

/// `Path::join` with an absolute name replaces the base, and `..` leaves it.
#[test]
fn part_names_with_a_path_are_rejected() {
    let dir = TestDir::new();
    let path = dir.path("table");
    let tb = open_table(&path, None);
    tb.add_items([&b"foo"[..]]);
    tb.must_close();
    let part = std::fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()).find(|p| p.is_dir()).unwrap();
    let outside = dir.path("outside");
    std::fs::rename(&part, &outside).unwrap();
    for name in [outside.to_str().unwrap(), "../outside", "", ".", "..", "./a", "a/", "a/b"] {
        std::fs::write(path.join("parts.json"), serde_json::to_vec(&[name]).unwrap()).unwrap();
        let err = std::panic::catch_unwind(|| open_table(&path, None).must_close()).expect_err(name);
        let err = err.downcast_ref::<String>().unwrap();
        assert!(err.contains("FATAL") && err.contains("invalid part name"), "{name:?}: {err}");
    }
    assert!(outside.is_dir());
}
