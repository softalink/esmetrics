//! Ports of `fastcache_test.go`, `bigcache_test.go` and `fastcache_gen_test.go`.
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::*;

fn get(c: &Cache, k: &[u8]) -> Vec<u8> {
    let mut dst = Vec::new();
    c.get(&mut dst, k);
    dst
}

fn has_get(c: &Cache, k: &[u8]) -> (Vec<u8>, bool) {
    let mut dst = Vec::new();
    let found = c.has_get(&mut dst, k);
    (dst, found)
}

fn key(i: u64) -> Vec<u8> {
    format!("key {i}").into_bytes()
}

fn value(i: u64) -> Vec<u8> {
    format!("value {i}").into_bytes()
}

#[test]
fn cache_small() {
    let c = Cache::new(1);

    assert_eq!(get(&c, b"aaa"), b"");
    assert_eq!(has_get(&c, b"aaa"), (vec![], false));

    c.set(b"key", b"value");
    assert_eq!(get(&c, b"key"), b"value");
    assert_eq!(get(&c, b""), b"");
    assert!(!has_get(&c, b"").1);
    assert_eq!(get(&c, b"aaa"), b"");

    c.set(b"aaa", b"bbb");
    assert_eq!(get(&c, b"aaa"), b"bbb");
    assert_eq!(has_get(&c, b"aaa"), (b"bbb".to_vec(), true));

    c.reset();
    assert_eq!(get(&c, b"aaa"), b"");
    assert_eq!(has_get(&c, b"aaa"), (vec![], false));

    // Test empty value
    let k = b"empty";
    c.set(k, b"");
    assert_eq!(get(&c, k), b"");
    assert_eq!(has_get(&c, k), (vec![], true), "cannot find empty entry");
    assert!(c.has(k), "cannot find empty entry");
    assert!(!c.has(b"foobar"), "non-existing entry found in the cache");
}

#[test]
fn cache_wrap() {
    let c = Cache::new(BUCKETS_COUNT * CHUNK_SIZE * 3 / 2);
    let calls: u64 = 5_000_000;

    for i in 0..calls {
        let (k, v) = (key(i), value(i));
        c.set(&k, &v);
        assert_eq!(get(&c, &k), v, "unexpected value for key {i}");
    }
    for i in 0..calls / 10 {
        let x = i * 10;
        let vv = get(&c, &key(x));
        assert!(vv.is_empty() || vv == value(x), "unexpected value for key {x}");
    }

    let mut s = Stats::default();
    c.update_stats(&mut s);
    assert_eq!(s.get_calls, calls + calls / 10);
    assert_eq!(s.set_calls, calls);
    assert!(s.misses > 0 && s.misses < calls / 10, "unexpected number of misses; got {}", s.misses);
    assert_eq!(s.collisions, 0);
    assert!(s.entries_count >= calls / 5, "unexpected number of items; got {}", s.entries_count);
    assert!(s.bytes_size >= 1024, "unexpected BytesSize; got {}", s.bytes_size);
    assert!(s.max_bytes_size >= 32 * 1024 * 1024, "unexpected MaxBytesSize; got {}", s.max_bytes_size);
}

#[test]
fn cache_del() {
    let c = Cache::new(1024);
    for i in 0..100 {
        let (k, v) = (key(i), value(i));
        c.set(&k, &v);
        assert_eq!(get(&c, &k), v);
        c.del(&k);
        assert_eq!(get(&c, &k), b"", "unexpected non-empty value for key {i}");
    }
}

#[test]
fn cache_big_key_value() {
    let c = Cache::new(1024);

    // Both key and value exceed 64Kb
    let k = vec![0; 90 * 1024];
    c.set(&k, &vec![0; 100 * 1024]);
    assert_eq!(get(&c, &k), b"");

    // len(key) + len(value) > 64Kb
    let k = vec![0; 40 * 1024];
    c.set(&k, &vec![0; 40 * 1024]);
    assert_eq!(get(&c, &k), b"");
}

fn check_get_set(c: &Cache, items_count: u64) {
    for i in 0..items_count {
        let (k, v) = (key(i), value(i));
        c.set(&k, &v);
        assert_eq!(get(c, &k), v, "unexpected value for key {i} after insertion");
    }
    let mut misses = 0;
    for i in 0..items_count {
        let v = get(c, &key(i));
        if v != value(i) {
            assert!(v.is_empty(), "unexpected value for key {i} after all insertions");
            misses += 1;
        }
    }
    assert!(misses < items_count / 100, "too many cache misses; got {misses}");
}

#[test]
fn cache_set_get_serial() {
    let items_count = 10000;
    check_get_set(&Cache::new(30 * items_count), items_count as u64);
}

#[test]
fn cache_get_set_concurrent() {
    let items_count = 10000;
    let goroutines = 10;
    let c = Cache::new(30 * items_count * goroutines);
    let start = Instant::now();
    std::thread::scope(|s| {
        for _ in 0..goroutines {
            s.spawn(|| check_get_set(&c, items_count as u64));
        }
    });
    assert!(start.elapsed() < Duration::from_secs(60), "timeout");
}

#[test]
fn cache_reset_update_stats_set_concurrent() {
    let c = Cache::new(12334);
    let stop = AtomicBool::new(false);
    std::thread::scope(|s| {
        for _ in 0..10 {
            s.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    c.reset();
                    std::thread::yield_now();
                }
            });
            s.spawn(|| {
                let mut st = Stats::default();
                while !stop.load(Ordering::Relaxed) {
                    c.update_stats(&mut st);
                    std::thread::yield_now();
                }
            });
        }
        let setters: Vec<_> = (0..10)
            .map(|_| {
                s.spawn(|| {
                    for j in 0..100 {
                        c.set(format!("key_{j}").as_bytes(), format!("value_{j}").as_bytes());
                        std::thread::yield_now();
                    }
                })
            })
            .collect();
        let results: Vec<_> = setters.into_iter().map(|setter| setter.join()).collect();
        stop.store(true, Ordering::Relaxed);
        assert!(results.iter().all(Result::is_ok), "a setter failed");
    });
}

fn create_value(size: usize, seed: usize) -> Vec<u8> {
    (0..size).map(|i| (i + seed) as u8).collect()
}

#[test]
fn set_get_big() {
    let c = Cache::new(256 * 1024 * 1024);
    const VALUES_COUNT: u64 = 10;
    let k64 = 1 << 16;
    for value_size in [1, 100, k64 - 1, k64, k64 + 1, 1 << 17, (1 << 17) + 1, (1 << 17) - 1, 1 << 19] {
        for seed in 0..3 {
            let mut m = HashMap::new();
            let mut buf = Vec::new();
            for i in 0..VALUES_COUNT {
                let k = key(i);
                let v = create_value(value_size, seed);
                c.set_big(&k, &v);
                buf.clear();
                c.get_big(&mut buf, &k);
                assert!(buf == v, "size={value_size} seed={seed}; unexpected value for key {i}; len={}", buf.len());
                m.insert(k, v);
            }
            let mut s = Stats::default();
            c.update_stats(&mut s);
            assert!(s.big.set_big_calls >= VALUES_COUNT);
            assert!(s.big.get_big_calls >= VALUES_COUNT);

            // Verify that values still exist
            for (k, v) in &m {
                buf.clear();
                c.get_big(&mut buf, k);
                assert!(&buf == v, "size={value_size} seed={seed}; unexpected value; len={}", buf.len());
            }
        }
    }
}

#[test]
fn generation_overflow() {
    let c = Cache::new(1); // each bucket has 64 * 1024 bytes capacity

    let get_val = |k: &[u8], expected: &[u8]| {
        assert!(get(&c, k) == expected, "the expected value was not returned for key {k:?}");
    };
    let gen_val = |expected: u64| assert_eq!(c.buckets[100].generation(), expected);

    // Initial generation is 1
    gen_val(1);

    // These two keys hash to the same bucket (100), so the generations can be pushed up much
    // faster. Every time they are pushed into the cache they completely fill the bucket.
    let key1 = b"26";
    let big_val1 = vec![1; 32 * 1024 - (key1.len() + 4)];
    let key2 = b"8";
    let big_val2 = vec![2; 32 * 1024 - (key2.len() + 5)];
    assert_eq!((hash(key1) % 512, hash(key2) % 512), (100, 100));

    // Do some initial Set/Get to demonstrate that this works
    for i in 0..10 {
        c.set(key1, &big_val1);
        c.set(key2, &big_val2);
        get_val(key1, &big_val1);
        get_val(key2, &big_val2);
        gen_val(1 + i);
    }

    // A hack to simulate calling set 2^24-3 times
    c.buckets[100].inner.write().generation = (1 << 24) - 2;

    c.set(key1, &big_val1);
    c.set(key2, &big_val2);

    get_val(key1, &big_val1);
    get_val(key2, &big_val2);

    gen_val((1 << 24) - 1);

    // This set creates an index where `idx | (generation << 40)` == 0, so the value is in the cache
    // but is unreadable.
    c.set(key1, &big_val1);

    // The generation has overflowed: key2 is still in the cache with a very large generation and
    // appears to be from the future.
    get_val(key2, &big_val2);

    c.set(key2, &big_val2);

    // Generation 2^24 is skipped, because the bucket avoids `generation == 0`.
    gen_val((1 << 24) + 1);

    get_val(key1, &big_val1);
    get_val(key2, &big_val2);

    // Do it a few more times to show that this bucket is still usable
    for i in 0..10 {
        c.set(key1, &big_val1);
        c.set(key2, &big_val2);
        get_val(key1, &big_val1);
        get_val(key2, &big_val2);
        gen_val((1 << 24) + 2 + i);
    }
}
