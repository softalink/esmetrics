//! Ports of `lib/storage/{storage,search}_synctest_test.go`.
//!
//! Go's `time.Sleep` + `synctest.Wait` are replaced with [`Clock::sleep`], which advances the fake clock and then
//! runs the due background tasks of the storage. The fake clock is process-wide, so this is a separate binary.
#[path = "../src/go_rand.rs"]
mod go_rand;
mod testutil;

mod storage {
    use std::sync::Arc;
    use std::time::Duration;

    use esm_runtime::clock::{self, FakeClock};
    use esm_storage::storage::{MetricRow, OpenOptions, Storage};
    use tempfile::TempDir;

    use super::go_rand::Rand;
    use super::testutil::*;

    mod corrupted_index;
    mod next_day;
    mod prefill;
    mod retention;

    const MINUTE: Duration = Duration::from_secs(60);
    const HOUR: Duration = Duration::from_secs(3600);
    const DAY: Duration = Duration::from_secs(24 * 3600);

    struct Clock(FakeClock);

    impl Clock {
        /// Starts at 2000-01-01T00:00:00Z as synctest does.
        fn new() -> Self {
            Self(FakeClock::install(date(2000, 1, 1) * 1_000_000))
        }

        /// Sleeps while there is no open storage.
        fn sleep_without_storage(&self, d: Duration) {
            self.0.advance(d);
        }

        /// Sleeps in small steps, so background tasks of the storage are run in the same order as in real life.
        fn sleep(&self, s: &Storage, d: Duration) {
            let step = (d / 100).max(Duration::from_secs(5));
            let mut remaining = d;
            while !remaining.is_zero() {
                let step = step.min(remaining);
                self.0.advance(step);
                s.run_due_tasks();
                remaining -= step;
            }
        }

        /// Returns the time to sleep until the given time after the start of the given day.
        fn until(&self, year: i64, month: i64, day: i64, d: Duration) -> Duration {
            let nanos = date(year, month, day) * 1_000_000 + d.as_nanos() as i64 - clock::now_nanos();
            Duration::from_nanos(u64::try_from(nanos).expect("the time is in the past"))
        }
    }

    fn millis(d: Duration) -> i64 {
        d.as_millis() as i64
    }

    fn open(dir: &TempDir, opts: OpenOptions) -> Arc<Storage> {
        Storage::must_open(dir.path(), opts)
    }

    fn add_rows(s: &Storage, mrs: &[MetricRow]) {
        s.add_rows(mrs, DEFAULT_PRECISION_BITS);
        s.debug_flush();
    }

    #[test]
    fn search_metric_names_indifferent_index_dbs() {
        const NUM_SERIES: usize = 10;
        let clock = Clock::new();
        let now = clock::now_millis();
        let tr = time_range(now, now + millis(23 * HOUR));
        let mut rng = Rand::new(1);
        let mrss =
            ["legacy_prev", "legacy_curr", "pt"].map(|prefix| generate_metric_rows(&mut rng, NUM_SERIES, prefix, tr));
        let dir = tempfile::tempdir().unwrap();
        let mut s = open(&dir, OpenOptions::default());
        for (i, mrs) in mrss.iter().enumerate() {
            add_rows(&s, mrs);
            if i < 2 {
                // Advance the time a bit before converting to legacy so that the
                // storage could use a different timestamp for a legacy index.
                clock.sleep(&s, Duration::from_secs(1));
                s = convert_to_legacy(s, false);
            }
            // The storage must also use a different timestamp for new parts of data and indexes.
            clock.sleep(&s, Duration::from_secs(1));
        }
        let mrs = mrss.concat();
        let check = || {
            check_search_result(&s, tr, &name_filter(".*"), &mrs).unwrap();
            assert_eq!(metrics(&s).table_metrics.total.index_db_metrics.missing_tsids_for_metric_id, 0);
        };

        // Search for the first time. If the search logic tracks missing metric names, then half of the ids will be
        // recorded as missing the name even though all the names are found. This is possible when ids from
        // the previous index are searched in the current index.
        check();

        // Sleep > 60 seconds to go past the time interval after which the
        // metrics will be considered `missing before` should they again participate in search.
        clock.sleep(&s, Duration::from_secs(61));

        // Search again. If the search logic tracks missing metric names, then the half of the ids will be deleted.
        // The search result must still be full.
        check();

        // Search again. Now that the ids have been deleted, the search result should only contain half of records.
        // This is not the case however, because the underlying search logic does not track missing metric names.
        // Should this logic start tracking them, it should be written so that this test does not fail.
        check();
        s.must_close();
    }

    #[test]
    fn storage_add_rows_curr_hour_metric_ids() {
        for disable_per_day_index in [false, true] {
            let _clock = Clock::new();
            let dir = tempfile::tempdir().unwrap();
            let s = open(&dir, OpenOptions { disable_per_day_index, ..OpenOptions::default() });
            let hour_msecs = millis(HOUR);
            let start = clock::now_millis() / hour_msecs * hour_msecs;
            let curr_hour_tr = time_range(start, start + hour_msecs - 1);
            let prev_hour_tr = time_range(start - hour_msecs, start - 1);
            let mut rng = Rand::new(1);
            let mut add_and_check = |prefix, tr, want: usize| {
                add_rows(&s, &generate_metric_rows(&mut rng, 1000, prefix, tr));
                s.update_curr_hour_metric_ids((start / hour_msecs) as u64);
                assert_eq!(s.curr_hour_metric_ids().metric_ids.len(), want, "{prefix} {tr}");
            };

            // Test current hour ids population when data ingestion takes the slow path. The database is empty,
            // therefore neither the index nor the cache contain the series.
            add_and_check("slow_path", curr_hour_tr, 1000);

            // Test current hour ids population when data ingestion takes the fast path (when the series are found
            // in the cache). First insert samples to populate the cache. The samples belong to the previous hour,
            // therefore the ids won't be added to the current hour.
            add_and_check("fast_path", prev_hour_tr, 1000);
            // Now ingest the same metrics. This time the series will be found in the cache.
            add_and_check("fast_path", curr_hour_tr, 2000);

            // Test current hour ids population when data ingestion takes the slower path (when the series are
            // not found in the cache but found in the index).
            add_and_check("slower_path", prev_hour_tr, 2000);
            // Inserted samples were also added to the cache. Drop it to enforce the fallback to index search.
            s.reset_and_save_tsid_cache();
            add_and_check("slower_path", curr_hour_tr, 3000);
            s.must_close();
        }
    }

    #[test]
    fn storage_last_partition_metrics() {
        let clock = Clock::new();
        // Advance current time to 2h before the next month, 2000-01-31T22:00:00Z.
        clock.sleep_without_storage(31 * DAY - 2 * HOUR);
        let now = clock::now_millis();
        let dir = tempfile::tempdir().unwrap();
        // Open the storage, make sure current partition is empty.
        let s = open(&dir, OpenOptions { future_retention: 2 * 365 * DAY, ..OpenOptions::default() });
        // The number of small parts and the number of blocks in files of the index.
        let last_partition = || {
            let m = metrics(&s).table_metrics.last_partition;
            (m.small_parts_count, m.index_db_metrics.table_metrics.file_blocks_count)
        };
        // Waits until background flushers store the data to files. They notice the new time in up to 2 seconds.
        // The time must go on while waiting: the first flush is scheduled when the thread of the flusher starts,
        // and on a busy machine this may happen after the sleep. Then it isn't due if the time stands still.
        // 30 seconds of waiting are 25 minutes of the fake time, so the current month doesn't end.
        let wait_for_files = |tr| {
            clock.sleep(&s, MINUTE);
            let start = std::time::Instant::now();
            loop {
                let ptws = s.table().get_partitions(tr);
                assert!(!ptws.is_empty());
                let is_flushed = ptws.iter().all(|ptw| {
                    let mut m = Default::default();
                    ptw.pt().update_metrics(&mut m);
                    m.small_parts_count > 0 && m.index_db_metrics.table_metrics.file_blocks_count > 0
                });
                if is_flushed {
                    return;
                }
                assert!(start.elapsed() < Duration::from_secs(30), "the data isn't flushed to files");
                std::thread::sleep(Duration::from_millis(100));
                clock.sleep(&s, Duration::from_secs(5));
            }
        };
        let add_rows = |prefix, tr| {
            const NUM_SERIES: usize = 1000;
            let want = metrics(&s).new_timeseries_created + NUM_SERIES as u64;
            add_rows(&s, &generate_metric_rows(&mut Rand::new(1), NUM_SERIES, prefix, tr));
            assert_eq!(metrics(&s).new_timeseries_created, want);
            wait_for_files(tr);
        };
        assert_eq!(last_partition(), (0, 0));

        // Insert rows with future timestamps. Current partition must be empty.
        add_rows("future", time_range(now + millis(365 * DAY), now + millis(366 * DAY)));
        assert_eq!(last_partition(), (0, 0));

        // Insert rows with timestamps within current partition. Current partition must be not empty.
        add_rows("current", time_range(now, now + millis(HOUR)));
        let (small_parts, file_blocks) = last_partition();
        assert!(small_parts > 0 && file_blocks > 0, "({small_parts}, {file_blocks})");

        // Advance current time to the next month, 2000-02-01T00:30:00Z.
        // last partition is now 2000-02 and it must be empty.
        clock.sleep(&s, 2 * HOUR + 30 * MINUTE);
        assert_eq!(last_partition(), (0, 0));
        s.must_close();
    }
}
