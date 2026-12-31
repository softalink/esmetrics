//! Port of `lib/storage/{metric_id,date_metric_id}_cache_synctest_test.go`.
//!
//! Go's `time.Sleep` + `synctest.Wait` are `FakeClock::advance` + `run_due_rotations`.

mod storage {
    use std::time::Duration;

    use esm_runtime::clock::FakeClock;
    use esm_storage::storage::date_metric_id_cache::DateMetricIdCache;
    use esm_storage::storage::metric_id_cache::MetricIdCache;

    const SHARDS_COUNT: u64 = 16;
    const NUM_METRIC_IDS: u64 = 16 * 65536;

    /// 2000-01-01, as in synctest.
    fn fake_clock() -> FakeClock {
        FakeClock::install(946_684_800 * 1_000_000_000)
    }

    macro_rules! synctests {
        ($cleared_when_unused:ident, $stats:ident, $cache:ident, ($($date:literal)?)) => {
            #[test]
            fn $cleared_when_unused() {
                let clock = fake_clock();
                let sleep = |c: &$cache, full_rotations: u32| {
                    clock.advance(full_rotations * c.full_rotation_period());
                    c.run_due_rotations();
                };

                // Entries that are added to the cache but then never retrieved will be eventually removed from it.
                let c = $cache::new();
                c.set($($date,)? 456);
                // It takes 3 full rotation cycles for an entry to be evicted from the cache:
                // [in next] -rotation1-> [in curr] -rotation2-> [in prev] -rotation3-> evicted.
                sleep(&c, 3);
                assert!(!c.has($($date,)? 456), "entry is still in cache");

                // Entries that are added to the cache and retrieved but then never retrieved again
                // will be eventually removed from it.
                let c = $cache::new();
                c.set($($date,)? 456);
                sleep(&c, 1);
                assert!(c.has($($date,)? 456), "entry not in cache");
                sleep(&c, 3);
                assert!(!c.has($($date,)? 456), "entry is still in cache");

                // Entries that are added to the cache and then periodically retrieved,
                // will remain in cache indefinitely.
                let c = $cache::new();
                c.set($($date,)? 456);
                for _ in 0..10_000 {
                    sleep(&c, 1);
                    assert!(c.has($($date,)? 456), "entry not in cache");
                }
            }

            #[test]
            fn $stats() {
                let clock = fake_clock();
                let c = $cache::new();
                // Size, syncs and rotations.
                let assert_stats = |want: (u64, u64, u64)| {
                    let stats = c.stats();
                    assert_eq!((stats.size, stats.syncs_count, stats.rotations_count), want);
                };

                // Check stats right after the creation.
                assert_stats((0, 0, 0));

                // Add metricIDs and check stats. At this point, all metricIDs are in next.
                (0..NUM_METRIC_IDS).for_each(|metric_id| c.set($($date,)? metric_id));
                assert_stats((NUM_METRIC_IDS, 0, 0));

                // Get all metricIDs and check stats. All metricIDs will be sync'ed from next to curr.
                for metric_id in 0..NUM_METRIC_IDS {
                    assert!(c.has($($date,)? metric_id), "metricID not in cache: {metric_id}");
                }
                assert_stats((NUM_METRIC_IDS, SHARDS_COUNT, 0));

                // Wait until all groups are rotated. curr metricIDs will be moved to prev.
                clock.advance(c.full_rotation_period() + Duration::from_secs(1));
                c.run_due_rotations();
                assert_stats((NUM_METRIC_IDS, SHARDS_COUNT, SHARDS_COUNT));

                // Wait until all groups are rotated. The cache now should be empty.
                clock.advance(c.full_rotation_period());
                c.run_due_rotations();
                assert_stats((0, SHARDS_COUNT, 2 * SHARDS_COUNT));
            }
        };
    }

    synctests!(metric_id_cache_cleared_when_unused, metric_id_cache_stats, MetricIdCache, ());
    synctests!(date_metric_id_cache_cleared_when_unused, date_metric_id_cache_stats, DateMetricIdCache, (123));

    /// Caches are rotated by the background thread, which serves caches created at any time.
    #[test]
    fn background_rotation() {
        let clock = fake_clock();
        let caches = [MetricIdCache::new(), MetricIdCache::new()];
        let start = std::time::Instant::now();
        while caches.iter().any(|c| c.stats().rotations_count < 2 * SHARDS_COUNT) {
            assert!(start.elapsed() < Duration::from_secs(30), "caches aren't rotated");
            clock.advance(Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}
