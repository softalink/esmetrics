//! Ports of `file_test.go`.
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use super::*;

fn get(c: &Cache, k: &[u8]) -> Vec<u8> {
    let mut dst = Vec::new();
    c.get(&mut dst, k);
    dst
}

fn stats(c: &Cache) -> Stats {
    let mut s = Stats::default();
    c.update_stats(&mut s);
    s
}

#[test]
fn save_load_small() {
    let tmp = tempfile::tempdir().unwrap();
    let file_path = tmp.path().join("TestSaveLoadSmall.fastcache");

    let c = Cache::new(1);
    let (key, value) = (b"foobar", b"abcdef");
    c.set(key, value);
    c.save_to_file(&file_path).unwrap();

    let c1 = Cache::load_from_file(&file_path).unwrap();
    assert_eq!(get(&c1, key), value);

    // Verify that key can be overwritten.
    let new_value = b"234fdfd";
    c1.set(key, new_value);
    assert_eq!(get(&c1, key), new_value);
}

#[test]
fn load_file_not_exist() {
    let err = Cache::load_from_file("non-existing-file").err().expect("load_from_file must return an error");
    let io_err = err.downcast_ref::<io::Error>().expect("an io error");
    assert_eq!(io_err.kind(), io::ErrorKind::NotFound, "unexpected error: {err:#}");
}

fn set_and_check(c: &Cache, prefix: &str, items_count: u64) {
    for i in 0..items_count {
        let (k, v) = (format!("{prefix}key {i}"), format!("{prefix}value {i}"));
        c.set(k.as_bytes(), v.as_bytes());
        assert_eq!(get(c, k.as_bytes()), v.as_bytes(), "unexpected cache value for k={k:?}");
    }
}

fn check(c: &Cache, prefix: &str, items_count: u64) {
    for i in 0..items_count {
        let (k, v) = (format!("{prefix}key {i}"), format!("{prefix}value {i}"));
        assert_eq!(get(c, k.as_bytes()), v.as_bytes(), "unexpected cache value for k={k:?}");
    }
}

#[test]
fn save_load_file() {
    for concurrency in [0, 1, 2, 4, 10] {
        check_save_load_file(concurrency);
    }
}

fn check_save_load_file(concurrency: usize) {
    let tmp = tempfile::tempdir().unwrap();
    let file_path = tmp.path().join(format!("TestSaveLoadFile.{concurrency}.fastcache"));

    const ITEMS_COUNT: u64 = 10000;
    const MAX_BYTES: usize = BUCKETS_COUNT * CHUNK_SIZE * 2;
    let c = Cache::new(MAX_BYTES);
    set_and_check(&c, "", ITEMS_COUNT);
    if concurrency == 1 {
        c.save_to_file(&file_path).unwrap();
    } else {
        c.save_to_file_concurrent(&file_path, concurrency).unwrap();
    }
    assert_eq!(stats(&c).entries_count, ITEMS_COUNT);
    c.reset();

    // Verify load_from_file
    let c = Cache::load_from_file(&file_path).unwrap();
    assert_eq!(stats(&c).entries_count, ITEMS_COUNT);
    check(&c, "", ITEMS_COUNT);
    c.reset();

    // Verify load_from_file_or_new
    let c = Cache::load_from_file_or_new(&file_path, MAX_BYTES);
    assert_eq!(stats(&c).entries_count, ITEMS_COUNT);
    check(&c, "", ITEMS_COUNT);
    c.reset();

    // Overwrite existing keys
    set_and_check(&c, "", ITEMS_COUNT);
    // Add new keys
    set_and_check(&c, "new ", ITEMS_COUNT);
    // Verify all the keys exist
    check(&c, "", ITEMS_COUNT);
    check(&c, "new ", ITEMS_COUNT);

    // Verify incorrect maxBytes passed to load_from_file_or_new
    let c = Cache::load_from_file_or_new(&file_path, MAX_BYTES * 10);
    assert_eq!(stats(&c).entries_count, 0);
}

#[test]
fn save_load_concurrent() {
    let c = Cache::new(1024);
    c.set(b"foo", b"bar");

    let stop = AtomicBool::new(false);
    let tmp = tempfile::tempdir().unwrap();
    std::thread::scope(|s| {
        // Concurrent workers running get and set on c.
        for _ in 0..5 {
            s.spawn(|| {
                let mut j = 0;
                loop {
                    let (k, v) = (format!("key {j}"), format!("value {j}"));
                    c.set(k.as_bytes(), v.as_bytes());
                    assert_eq!(get(&c, k.as_bytes()), v.as_bytes(), "unexpected value for key {k:?}");
                    j += 1;
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                }
            });
        }

        // Concurrent save and load calls.
        let savers: Vec<_> = (0..4)
            .map(|i| {
                let file_path = tmp.path().join(format!("TestSaveLoadFile.{i}.fastcache"));
                let c = &c;
                s.spawn(move || check_saves(c, &file_path))
            })
            .collect();
        let results: Vec<_> = savers.into_iter().map(|h| h.join()).collect();
        stop.store(true, Ordering::Relaxed);
        assert!(results.iter().all(Result::is_ok), "a saver failed");
    });
}

fn check_saves(c: &Cache, file_path: &Path) {
    for _ in 0..3 {
        c.save_to_file_concurrent(file_path, 3).unwrap();
        let cc = Cache::load_from_file(file_path).unwrap();
        assert!(stats(&cc).entries_count > 0, "unexpected empty cache loaded from {file_path:?}");
    }
}
