//! Ports of `lib/workingsetcache/cache_synctest_test.go`.
//!
//! Go's `time.Sleep` + `synctest.Wait` are `FakeClock::advance` + `Cache::run_due_tasks`.

mod workingsetcache {
    use std::time::Duration;

    use esm_cache::fastcache::Stats;
    use esm_cache::workingsetcache::{CACHE_EXPIRE_DURATION, Cache, MODE_SPLIT, MODE_SWITCHING, MODE_WHOLE};
    use esm_runtime::clock::FakeClock;

    /// The fake clock is process-wide; installing it also serializes the tests.
    fn fake_clock() -> FakeClock {
        // 2000-01-01, as in synctest.
        FakeClock::install(946_684_800 * 1_000_000_000)
    }

    fn sleep(clock: &FakeClock, c: &Cache, d: Duration) {
        clock.advance(d);
        c.run_due_tasks();
    }

    fn expire_duration() -> Duration {
        *CACHE_EXPIRE_DURATION.get() + Duration::from_secs(60)
    }

    #[track_caller]
    fn assert_mode(c: &Cache, want: u32) {
        assert_eq!(c.mode(), want, "unexpected cache mode");
    }

    /// Checks all the stats except of BytesSize and MaxBytesSize.
    #[track_caller]
    fn assert_stats(c: &Cache, [entries_count, set_calls, get_calls, misses]: [u64; 4]) {
        let mut got = Stats::default();
        c.update_stats(&mut got);
        got.bytes_size = 0;
        got.max_bytes_size = 0;
        let want = Stats { entries_count, set_calls, get_calls, misses, ..Stats::default() };
        assert_eq!(got, want, "unexpected stats");
    }

    #[track_caller]
    fn assert_caches_max_size(c: &Cache, max_prev_size: u64, max_curr_size: u64) {
        let (curr, prev) = c.generations();
        let mut cs = Stats::default();
        prev.update_stats(&mut cs);
        assert_eq!(cs.max_bytes_size, max_prev_size, "unexpected prev cache maxSizeBytes");
        cs.reset();
        curr.update_stats(&mut cs);
        assert_eq!(cs.max_bytes_size, max_curr_size, "unexpected curr cache maxSizeBytes");
    }

    fn get(c: &Cache, k: &[u8]) -> Vec<u8> {
        let mut dst = Vec::new();
        c.get(&mut dst, k);
        dst
    }

    fn get_big(c: &Cache, k: &[u8]) -> Vec<u8> {
        let mut dst = Vec::new();
        c.get_big(&mut dst, k);
        dst
    }

    #[test]
    fn cache_mode_transition() {
        const CACHE_SIZE: u64 = 256 * 1024 * 1024;
        // fastcache.chunkSize * fastcache.bucketsCount
        const MIN_CACHE_SIZE: u64 = 64 * 1024 * 512;
        // check interval is ~1500ms with 10% jitter
        const CHECK_INTERVAL: Duration = Duration::from_millis(2000);

        let value = vec![0; 12096];
        let fill_cache_to_full = |c: &Cache| {
            let mut key = vec![0; 8096];
            for i in 0..12096 {
                key.truncate(8096);
                key.extend_from_slice(format!("idx_{i}").as_bytes());
                c.set(&key, &value);
            }
        };

        let clock = fake_clock();
        let tmp = tempfile::tempdir().unwrap();
        let c = Cache::load(tmp.path().join("cache"), CACHE_SIZE as usize);

        assert_mode(&c, MODE_SPLIT);
        assert_stats(&c, [0; 4]);

        c.run_due_tasks();
        assert_caches_max_size(&c, CACHE_SIZE / 2, CACHE_SIZE / 2);

        // fill curr cache up to 100% in order to transit it into modeSwitching
        fill_cache_to_full(&c);
        sleep(&clock, &c, CHECK_INTERVAL);

        assert_mode(&c, MODE_SWITCHING);

        // curr cache must use 100% of cache size during modeSwitching
        assert_caches_max_size(&c, CACHE_SIZE / 2, CACHE_SIZE);

        // reset cache concurrently, switching into modeWhole must not happen
        c.reset();
        assert_caches_max_size(&c, CACHE_SIZE / 2, CACHE_SIZE / 2);
        assert_mode(&c, MODE_SPLIT);

        sleep(&clock, &c, CHECK_INTERVAL);
        assert_mode(&c, MODE_SPLIT);

        // fill curr cache up to 100%, it should return back to modeSwitching
        fill_cache_to_full(&c);

        sleep(&clock, &c, CHECK_INTERVAL);
        assert_mode(&c, MODE_SWITCHING);

        // curr cache must use 100% of cache size during modeSwitching
        assert_caches_max_size(&c, CACHE_SIZE / 2, CACHE_SIZE);

        // fill cache up to 100% in order to transit into modeWhole
        fill_cache_to_full(&c);

        sleep(&clock, &c, CHECK_INTERVAL);
        assert_mode(&c, MODE_WHOLE);

        // curr cache must use 100% of cache size modeWhole
        // prev cache must use minimal amount of memory
        assert_caches_max_size(&c, MIN_CACHE_SIZE, CACHE_SIZE);

        // reset cache, it must return into modeSplit
        c.reset();
        assert_caches_max_size(&c, CACHE_SIZE / 2, CACHE_SIZE / 2);
        assert_mode(&c, MODE_SPLIT);

        // check if the expiration worker operates correctly: it must rotate prev and curr.
        // add an item to curr and check it at prev after rotation
        let (key, value1) = (b"key1", b"value1");
        c.set(key, value1);

        sleep(&clock, &c, Duration::from_secs(35 * 60));
        assert_mode(&c, MODE_SPLIT);
        assert_caches_max_size(&c, CACHE_SIZE / 2, CACHE_SIZE / 2);

        let (curr, prev) = c.generations();
        let mut result = Vec::new();
        prev.get(&mut result, key);
        assert_eq!(result, value1, "the key must exist at prev cache");
        result.clear();
        curr.get(&mut result, key);
        assert!(result.is_empty(), "the key must not exist at curr cache after rotation");
        drop((curr, prev));

        // check if the size watcher operates correctly after reset:
        // fill it and check the transition modes
        fill_cache_to_full(&c);
        sleep(&clock, &c, CHECK_INTERVAL);
        assert_mode(&c, MODE_SWITCHING);
        fill_cache_to_full(&c);
        sleep(&clock, &c, CHECK_INTERVAL);
        assert_mode(&c, MODE_WHOLE);

        assert_caches_max_size(&c, MIN_CACHE_SIZE, CACHE_SIZE);
    }

    #[test]
    fn set_get_stats_in_split_mode_new_inmemory_cache() {
        let clock = fake_clock();
        let c = Cache::new(1024);
        check_set_get_stats_in_split_mode(&clock, &c);
    }

    #[test]
    fn set_get_stats_in_split_mode_cache_loaded_from_empty_file() {
        let clock = fake_clock();
        let tmp = tempfile::tempdir().unwrap();
        let c = Cache::load(tmp.path().join("cache"), 1024);
        check_set_get_stats_in_split_mode(&clock, &c);
    }

    fn check_set_get_stats_in_split_mode(clock: &FakeClock, c: &Cache) {
        let (k1, v1) = (b"k1", b"v1");
        let (k2, v2) = (b"k2", b"v2");

        assert_mode(c, MODE_SPLIT);
        // entries_count, set_calls, get_calls, misses
        assert_stats(c, [0, 0, 0, 0]);

        c.set(k1, v1);
        assert_stats(c, [1, 1, 0, 0]);
        c.set(k2, v2);
        assert_stats(c, [2, 2, 0, 0]);

        get(c, k1);
        assert_stats(c, [2, 2, 1, 0]);

        get(c, b"absent");
        assert_stats(c, [2, 2, 2, 1]);

        // Wait until prev and curr cache are rotated: k1 and k2 are now in prev, curr is empty.
        sleep(clock, c, expire_duration());

        get(c, k1);
        assert_stats(c, [3, 3, 3, 1]);

        get(c, k1);
        assert_stats(c, [3, 3, 4, 1]);

        // Rotate again: k1 is now in prev, k2 is gone, curr is empty
        sleep(clock, c, expire_duration());

        get(c, k2);
        assert_stats(c, [1, 3, 5, 2]);

        // Rotate again: both caches should become empty.
        sleep(clock, c, expire_duration());

        get(c, k1);
        assert_stats(c, [0, 3, 6, 3]);
    }

    /// Go's `TestMustSaveSelectsCacheInSplitMode`, one function per subtest.
    #[test]
    fn must_save_selects_cache_in_split_mode() {
        prefers_prev_cache_if_curr_is_rarely_visited();
        prefers_prev_cache_when_prev_is_still_useful();
        prefers_curr_cache_when_prev_is_cold();
        prefers_curr_cache_when_prev_hits_rate_is_low_after_rotation();
    }

    fn prefers_prev_cache_if_curr_is_rarely_visited() {
        let clock = fake_clock();
        let tmp = tempfile::tempdir().unwrap();
        let cache_path = tmp.path().join("cache");
        let (k, v) = (b"k", b"v");

        let c = Cache::load(&cache_path, 1024);
        c.set(k, v);
        for _ in 0..10 {
            get(&c, k);
        }

        // prev and curr were rotated, k is now in prev, curr is empty.
        sleep(&clock, &c, expire_duration());
        assert_mode(&c, MODE_SPLIT);

        c.must_save(&cache_path);
        c.stop();

        let c = Cache::load(&cache_path, 1024);
        assert_eq!(get(&c, k), v, "unexpected value loaded from saved cache");
    }

    fn prefers_prev_cache_when_prev_is_still_useful() {
        const KEYS_COUNT: usize = 10;
        let clock = fake_clock();
        let tmp = tempfile::tempdir().unwrap();
        let cache_path = tmp.path().join("cache");
        let v = b"v";
        let key = |i: usize| format!("prev_{i}").into_bytes();

        let c = Cache::load(&cache_path, 1024);
        for i in 0..KEYS_COUNT {
            c.set(&key(i), v);
        }

        // prev and curr were rotated, prev_0-prev_9 are now in prev, curr is empty.
        sleep(&clock, &c, expire_duration());
        assert_mode(&c, MODE_SPLIT);

        // all get calls are missed in curr cache, but can be served by prev cache.
        for i in 0..KEYS_COUNT {
            assert_eq!(get(&c, &key(i)), v, "unexpected value loaded from prev cache for key {i}");
        }

        c.must_save(&cache_path);
        c.stop();

        let c = Cache::load(&cache_path, 1024);
        for i in 0..KEYS_COUNT {
            assert_eq!(get(&c, &key(i)), v, "unexpected value loaded from saved cache for key {i}");
        }
    }

    fn prefers_curr_cache_when_prev_is_cold() {
        const KEYS_COUNT: usize = 10;
        let clock = fake_clock();
        let tmp = tempfile::tempdir().unwrap();
        let cache_path = tmp.path().join("cache");
        let v = b"v";

        let c = Cache::load(&cache_path, 1024);
        for i in 0..KEYS_COUNT {
            c.set(format!("prev_{i}").as_bytes(), v);
        }

        // prev and curr were rotated, prev_0-prev_9 are now in prev, curr is empty.
        sleep(&clock, &c, expire_duration());
        assert_mode(&c, MODE_SPLIT);

        // all get calls are missed in both curr and prev cache.
        for i in 0..KEYS_COUNT {
            get(&c, format!("new_{i}").as_bytes());
        }

        c.must_save(&cache_path);
        c.stop();

        let c = Cache::load(&cache_path, 1024);
        for i in 0..KEYS_COUNT {
            let got = get(&c, format!("prev_{i}").as_bytes());
            assert!(got.is_empty(), "unexpected prev value loaded from saved cache for key prev_{i}");
        }
    }

    fn prefers_curr_cache_when_prev_hits_rate_is_low_after_rotation() {
        const KEYS_COUNT: usize = 10;
        let clock = fake_clock();
        let tmp = tempfile::tempdir().unwrap();
        let cache_path = tmp.path().join("cache");
        let (prev_key, curr_key, v) = (b"prev", b"curr", b"v");

        let c = Cache::load(&cache_path, 1024);
        c.set(prev_key, v);
        // the curr cache hit all the requests.
        for _ in 0..KEYS_COUNT {
            get(&c, prev_key);
        }

        // prev and curr were rotated, prevKey is now in prev, whose cache hit ratio is 100%.
        sleep(&clock, &c, expire_duration());
        assert_mode(&c, MODE_SPLIT);

        c.set(curr_key, v);
        // the prev cache miss all the requests after the rotation
        for i in 0..KEYS_COUNT {
            get(&c, format!("new_{i}").as_bytes());
        }

        c.must_save(&cache_path);
        c.stop();

        let c = Cache::load(&cache_path, 1024);
        assert_eq!(get(&c, curr_key), v, "unexpected value loaded from saved cache");
        assert!(get(&c, prev_key).is_empty(), "unexpected prev value loaded from saved cache");
    }

    /// Go's `maxSubvalueLen`: an implementation detail of fastcache.
    const MAX_SUBVALUE_LEN: usize = 64 * 1024 - 16 - 4 - 1;

    /// `k1..k5` with values around the subvalue boundaries.
    fn big_items() -> [([u8; 2], Vec<u8>); 5] {
        let v = |seed: usize, size: usize| (0..size).map(|i| (i + seed) as u8).collect();
        [
            (*b"k1", v(1, MAX_SUBVALUE_LEN - 1)),
            (*b"k2", v(2, MAX_SUBVALUE_LEN)),
            (*b"k3", v(3, MAX_SUBVALUE_LEN + 1)),
            (*b"k4", v(4, 2 * MAX_SUBVALUE_LEN)),
            (*b"k5", v(5, 2 * MAX_SUBVALUE_LEN + 1)),
        ]
    }

    #[test]
    fn set_big_get_big_stats_in_split_mode_new_inmemory_cache() {
        let clock = fake_clock();
        let c = Cache::new(1024 * 1024);
        check_set_big_get_big_stats_in_split_mode(&clock, &c);
    }

    #[test]
    fn set_big_get_big_stats_in_split_mode_cache_loaded_from_empty_file() {
        let clock = fake_clock();
        let tmp = tempfile::tempdir().unwrap();
        let c = Cache::load(tmp.path().join("cache"), 1024 * 1024);
        check_set_big_get_big_stats_in_split_mode(&clock, &c);
    }

    fn check_set_big_get_big_stats_in_split_mode(clock: &FakeClock, c: &Cache) {
        let [(k1, v1), (k2, v2), (k3, v3), (k4, v4), (k5, v5)] = big_items();

        assert_mode(c, MODE_SPLIT);
        // entries_count, set_calls, get_calls, misses
        assert_stats(c, [0, 0, 0, 0]);

        // SetBig creates at least 2 entries per call.
        c.set_big(&k1, &v1);
        assert_stats(c, [2, 2, 0, 0]);
        c.set_big(&k2, &v2);
        assert_stats(c, [4, 4, 0, 0]);
        c.set_big(&k3, &v3);
        assert_stats(c, [7, 7, 0, 0]);
        c.set_big(&k4, &v4);
        assert_stats(c, [10, 10, 0, 0]);
        c.set_big(&k5, &v5);
        assert_stats(c, [14, 14, 0, 0]);
        get(c, &k1);
        assert_stats(c, [14, 14, 1, 0]);
        get(c, &k3);
        assert_stats(c, [14, 14, 2, 0]);
        get(c, b"absent");
        assert_stats(c, [14, 14, 3, 1]);

        // Wait until prev and curr cache are rotated: k1-5 are now in prev, curr is empty.
        sleep(clock, c, expire_duration());
        assert_stats(c, [14, 14, 3, 1]);

        get_big(c, &k1);
        assert_stats(c, [16, 16, 4, 1]);

        get_big(c, &k3);
        assert_stats(c, [19, 19, 5, 1]);

        get_big(c, &k5);
        assert_stats(c, [23, 23, 6, 1]);

        // Rotate again: k1,3,5 are now in prev, k2,4 are gone, curr is empty.
        sleep(clock, c, expire_duration());
        assert_stats(c, [9, 23, 6, 1]); // 14-2-3

        get_big(c, &k2);
        assert_stats(c, [9, 23, 7, 2]);

        get_big(c, &k4);
        assert_stats(c, [9, 23, 8, 3]);

        // Rotate again: both caches should become empty.
        sleep(clock, c, expire_duration());
        assert_stats(c, [0, 23, 8, 3]);

        get_big(c, &k1);
        assert_stats(c, [0, 23, 9, 4]);
    }

    #[test]
    fn set_get_stats_in_whole_mode_cache_loaded_from_non_empty_file() {
        let clock = fake_clock();
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("cache");
        let (k1, v1) = (b"k1", b"v1");
        let (k2, v2) = (b"k2", b"v2");
        let k3 = b"k3";

        // Cache loaded from file operates in modeWhole only if the file was not empty.
        let c = Cache::load(&path, 1024);
        c.set(k1, v1);
        c.must_save(&path);
        c.stop();
        let c = Cache::load(&path, 1024);
        assert_mode(&c, MODE_WHOLE);
        // entries_count, set_calls, get_calls, misses
        assert_stats(&c, [1, 0, 0, 0]);

        c.set(k2, v2);
        assert_stats(&c, [2, 1, 0, 0]);

        get(&c, k1);
        assert_stats(&c, [2, 1, 1, 0]);
        get(&c, k2);
        assert_stats(&c, [2, 1, 2, 0]);

        get(&c, k3);
        assert_stats(&c, [2, 1, 3, 1]);

        // In modeWhole cache does not expire. Wait for expiration duration anyway to confirm that
        // data is still there.
        sleep(&clock, &c, expire_duration());

        get(&c, k1);
        assert_stats(&c, [2, 1, 4, 1]);

        get(&c, k1);
        assert_stats(&c, [2, 1, 5, 1]);

        sleep(&clock, &c, expire_duration());

        get(&c, k2);
        assert_stats(&c, [2, 1, 6, 1]);

        sleep(&clock, &c, expire_duration());

        get(&c, k1);
        assert_stats(&c, [2, 1, 7, 1]);
    }

    #[test]
    fn set_big_get_big_stats_in_whole_mode_cache_loaded_from_non_empty_file() {
        let clock = fake_clock();
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("cache");
        let [(k1, v1), (k2, v2), (k3, v3), (k4, v4), (k5, v5)] = big_items();

        // Cache loaded from file operates in modeWhole only if the file was not empty.
        let c = Cache::load(&path, 1024 * 1024);
        assert_mode(&c, MODE_SPLIT);
        c.set_big(&k1, &v1);
        // entries_count, set_calls, get_calls, misses
        assert_stats(&c, [2, 2, 0, 0]);
        c.must_save(&path);
        c.stop();
        let c = Cache::load(&path, 1024 * 1024);
        assert_mode(&c, MODE_WHOLE);
        assert_stats(&c, [2, 0, 0, 0]);

        c.set_big(&k2, &v2);
        assert_stats(&c, [4, 2, 0, 0]);
        c.set_big(&k3, &v3);
        assert_stats(&c, [7, 5, 0, 0]);
        c.set_big(&k4, &v4);
        assert_stats(&c, [10, 8, 0, 0]);
        c.set_big(&k5, &v5);
        assert_stats(&c, [14, 12, 0, 0]);
        get_big(&c, &k1);
        assert_stats(&c, [14, 12, 2, 0]);
        get_big(&c, &k3);
        assert_stats(&c, [14, 12, 5, 0]);
        get_big(&c, b"absent");
        assert_stats(&c, [14, 12, 6, 1]);

        // In modeWhole cache does not expire. Wait for expiration duration anyway to confirm that
        // data is still there.
        sleep(&clock, &c, expire_duration());
        assert_stats(&c, [14, 12, 6, 1]);
        get_big(&c, &k1);
        assert_stats(&c, [14, 12, 8, 1]);

        get_big(&c, &k3);
        assert_stats(&c, [14, 12, 11, 1]);

        get_big(&c, &k5);
        assert_stats(&c, [14, 12, 15, 1]);

        sleep(&clock, &c, expire_duration());
        assert_stats(&c, [14, 12, 15, 1]);

        get_big(&c, &k2);
        assert_stats(&c, [14, 12, 17, 1]);

        get_big(&c, &k4);
        assert_stats(&c, [14, 12, 20, 1]);

        sleep(&clock, &c, expire_duration());

        get_big(&c, &k1);
        assert_stats(&c, [14, 12, 22, 1]);
    }
}
