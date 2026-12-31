use std::collections::HashSet;
use std::time::Duration;

use anyhow::{Result, ensure};
use esm_testutil::with_go_timeout;

use super::*;
use crate::storage::rotating_cache::Shard;

type TestShard = Shard<DateMetricIds>;

#[test]
fn date_metric_id_cache_shard_serial() {
    check_shard(&Shard::new(), false).unwrap();
}

#[test]
fn date_metric_id_cache_shard_concurrent() {
    let c = Shard::new();
    with_go_timeout(Duration::from_secs(5), || {
        std::thread::scope(|s| {
            let threads: Vec<_> = (0..5).map(|_| s.spawn(|| check_shard(&c, true))).collect();
            threads.into_iter().for_each(|t| t.join().unwrap().unwrap());
        });
    });
}

fn check_shard(c: &TestShard, concurrent: bool) -> Result<()> {
    let mut m = HashSet::new();
    for i in 0..100_000_u64 {
        let key = (i % 2, i % 1237);
        if !concurrent && c.has(key) {
            ensure!(m.contains(&key), "c.has({key:?}) must return false, but returned true");
            continue;
        }
        c.set(key);
        m.insert(key);
        ensure!(concurrent || c.has(key), "c.has({key:?}) must return true, but returned false");
        if i % 11234 == 0 {
            c.sync();
        }
        if i % 34323 == 0 {
            // Two rotations are needed to clear the cache.
            c.rotate();
            c.rotate();
            m.clear();
        }
    }

    // Verify fast path after sync.
    let keys = || (0..100_000_u64).map(|i| (i % 2, i % 123));
    keys().for_each(|key| c.set(key));
    c.sync();
    for key in keys() {
        ensure!(concurrent || c.has(key), "c.has({key:?}) must return true after sync");
    }

    // Verify that cache becomes empty after two rotations.
    let n = c.stats().size;
    ensure!(concurrent || n >= 123, "the size must be at least 123; got {n}");
    c.rotate();
    let n = c.stats().size;
    ensure!(concurrent || n >= 123, "the size must be at least 123; got {n}");
    c.rotate();
    let n = c.stats().size;
    ensure!(concurrent || n == 0, "the size must be 0 after reset; got {n}");
    Ok(())
}

#[test]
fn date_metric_id_cache_is_consistent() {
    const DATE: u64 = 1;
    const CONCURRENCY: u64 = 2;
    const NUM_METRICS: u64 = 100_000;
    let dmc = DateMetricIdCache::new();
    std::thread::scope(|s| {
        for i in 0..CONCURRENCY {
            let dmc = &dmc;
            s.spawn(move || {
                for id in i * NUM_METRICS..(i + 1) * NUM_METRICS {
                    dmc.set(DATE, id);
                    assert!(dmc.has(DATE, id), "unexpected cache miss after adding the entry to cache: {id}");
                }
            });
        }
    });
}

#[test]
fn date_metric_id_cache_size() {
    let dmc = DateMetricIdCache::new();
    let entries = || (0..100_000_u64).map(|i| (12345 + i % 30, i));
    for (date, metric_id) in entries() {
        dmc.set(date, metric_id);
        assert_eq!(dmc.stats().size, metric_id + 1);
    }

    // Retrieve all entries and check the cache size again.
    for (date, metric_id) in entries() {
        assert!(dmc.has(date, metric_id), "entry not in cache: (date={date}, metricID={metric_id})");
    }
    assert_eq!(dmc.stats().size, 100_000);
}

/// Only recently used dates and the last two dates survive a sync.
#[test]
fn sync_drops_old_dates() {
    let c = TestShard::new();
    let set_and_sync = |dates: &[u64]| {
        dates.iter().for_each(|&date| c.set((date, date)));
        c.sync();
    };
    set_and_sync(&[1, 2, 3, 4]);
    set_and_sync(&[2]);
    let cached = || (1..=9).filter(|&date| c.has((date, date))).collect::<Vec<_>>();
    assert_eq!(c.stats().size, 3);
    assert_eq!(cached(), [2, 3, 4]);

    let c = TestShard::new();
    c.set((1, 1));
    c.sync();
    c.set((2, 2));
    c.sync();
    assert_eq!(c.stats().size, 2);
}
