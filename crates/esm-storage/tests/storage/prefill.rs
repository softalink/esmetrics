//! Pre-filling of indexes for the next month and for the next day.
use esm_storage::storage::time::{MSEC_PER_DAY, TimeRange};

use super::*;

#[test]
fn storage_add_rows_next_index_db_prefill() {
    for disable_per_day_index in [false, true] {
        for (idb_prefill_start, prefill_start) in [
            // Verify an interval that is shorter than one hour.
            (30 * MINUTE, 30 * MINUTE),
            // Verify 1h interval (which is also the default).
            // The cache of series ids may be cleared because it will have two rotations (one every 30 mins).
            // This means that once the new month starts the series that weren't pre-populated will be re-created
            // instead of being re-populated.
            (Duration::ZERO, HOUR),
            (HOUR, HOUR),
            // Verify 2h interval. Same here, the cache may be cleared.
            (2 * HOUR, 2 * HOUR),
        ] {
            let opts = OpenOptions { disable_per_day_index, idb_prefill_start, ..OpenOptions::default() };
            check_next_index_db_prefill(opts, prefill_start);
        }
    }
}

fn check_next_index_db_prefill(opts: OpenOptions, prefill_start: Duration) {
    const NUM_SERIES: u64 = 1000;
    // Prefill of the next partition index happens during the (nextMonth-prefillStart, nextMonth] time interval.
    // Advance current time right before the beginning of that interval.
    let clock = Clock::new();
    clock.sleep_without_storage(31 * DAY - prefill_start);
    let dir = tempfile::tempdir().unwrap();
    let s = open(&dir, opts);
    let add_rows = || {
        let now = clock::now_millis();
        let tr = time_range(now - millis(prefill_start), now);
        s.add_rows(&generate_metric_rows(&mut Rand::new(1), NUM_SERIES as usize, "metric.", tr), 1);
        s.debug_flush();
        metrics(&s)
    };

    // Insert metrics into the empty storage right before the prefill interval starts.
    let m = add_rows();
    assert_eq!((m.new_timeseries_created, m.timeseries_pre_created), (NUM_SERIES, 0));

    // Sleep until half of the prefill interval has elapsed,
    // then verify that some time series have been pre-created.
    clock.sleep(&s, prefill_start / 2);
    assert!(add_rows().timeseries_pre_created > 0);

    // Sleep until a minute before the next partition transition, verify
    // that almost all time series have been pre-created.
    clock.sleep(&s, clock.until(2000, 2, 1, Duration::ZERO) - MINUTE);
    let m = add_rows();
    assert!(m.timeseries_pre_created > NUM_SERIES / 2, "{}", m.timeseries_pre_created);

    // Align the time with the start of the next month.
    clock.sleep(&s, MINUTE);
    // Sleep until the transition to the next partition is over, verify
    // that the rest of time series have been re-created
    clock.sleep(&s, prefill_start);
    let new_created = metrics(&s).new_timeseries_created;
    let m = add_rows();
    // If jump in time is bigger than 1h, the cache of series ids may be cleared and therefore the metrics will
    // not be repopulated. Instead, new metrics will be created.
    let (pre_created, repopulated) = (m.timeseries_pre_created, m.timeseries_repopulated);
    let new_created = m.new_timeseries_created - new_created;
    assert_eq!(pre_created + repopulated + new_created, NUM_SERIES, "{pre_created} + {repopulated} + {new_created}");
    s.must_close();
}

/// Tests gradual creation of per-day index entries of the next day during the last hour of the current day. This
/// is an optimization that mitigates the ingestion slowdown at the beginning of a day.
///
/// The entries are created gradually: the share of registered series grows from 0 to 100% during the hour. Only active
/// series are registered in the next day index. An active series is one for which at least one sample have been
/// received during the current hour and the timestamp of that sample must also fall within the current hour.
#[test]
fn storage_add_rows_next_day_index_prefill() {
    [false, true].into_iter().for_each(check_next_day_index_prefill);
}

fn check_next_day_index_prefill(disable_per_day_index: bool) {
    const NUM_SERIES: usize = 1000;
    let clock = Clock::new();
    let today = time_range(clock::now_millis(), clock::now_millis() + MSEC_PER_DAY - 1);
    let next_day = time_range(today.min_timestamp + MSEC_PER_DAY, today.max_timestamp + MSEC_PER_DAY);
    let mut rng = Rand::new(1);
    // Returns rows for the time range relative to the current time in minutes.
    let mut new_rows = |prefix, min: i64, max: i64| {
        let now = clock::now_millis();
        generate_metric_rows(&mut rng, NUM_SERIES, prefix, time_range(now + min * 60_000, now + max * 60_000))
    };
    // The global index returns the same results for all the days.
    let want_next_day = |want| if disable_per_day_index { NUM_SERIES } else { want };

    // Verify that prefill hasn't started yet. The prefill happens during the last hour of a day.
    // At exactly 23:00:00, however, it must not start yet.
    //
    // Advance the time 1m before the last hour.
    clock.sleep_without_storage(23 * HOUR - MINUTE); // 2000-01-01T22:59:00Z
    let mrs0 = new_rows("metric0", -15, 15);
    let dir = tempfile::tempdir().unwrap();
    let s = open(&dir, OpenOptions { disable_per_day_index, ..OpenOptions::default() });
    let count = |prefix: &str, tr: TimeRange| count_metric_ids(&s, &format!("{prefix}.*"), tr);
    add_rows(&s, &mrs0);
    assert_eq!((count("metric0", today), count("metric0", next_day)), (NUM_SERIES, want_next_day(0)));
    // Again, at 23:00:00 the prefill must not start yet even for timestamps beyond that time.
    clock.sleep(&s, MINUTE); // 2000-01-01T23:00:00Z
    add_rows(&s, &mrs0);
    assert_eq!((count("metric0", today), count("metric0", next_day)), (NUM_SERIES, want_next_day(0)));

    // At 23:15 the prefill must work.
    //
    // However, the mrs1 timestamps are not within the current hour and therefore the next day will not be prefilled
    // with the corresponding series.
    //
    // The mrs2 timestamps are within the current hour so some next day index entries will be created.
    clock.sleep(&s, 15 * MINUTE); // 2000-01-01T23:15:00Z
    let mrs1 = new_rows("metric1", -30, -15);
    let mrs2 = new_rows("metric2", -15, 0);
    s.add_rows(&mrs1, DEFAULT_PRECISION_BITS);
    add_rows(&s, &mrs2);
    assert_eq!((count("metric1", today), count("metric1", next_day)), (NUM_SERIES, want_next_day(0)));
    assert_eq!(count("metric2", today), NUM_SERIES);
    let got_15min = count("metric2", next_day);
    assert!(got_15min > 0);
    assert_eq!(got_15min, want_next_day(got_15min));

    clock.sleep(&s, 15 * MINUTE); // 2000-01-01T23:30:00Z
    add_rows(&s, &new_rows("metric3", -15, 0));
    assert_eq!(count("metric3", today), NUM_SERIES);
    let got_30min = count("metric3", next_day);
    assert!(got_30min >= got_15min, "{got_30min} {got_15min}");
    assert_eq!(got_30min, want_next_day(got_30min));

    clock.sleep(&s, 15 * MINUTE); // 2000-01-01T23:45:00Z
    add_rows(&s, &new_rows("metric4", -15, 0));
    let got_45min = count("metric4", next_day);
    assert!(got_45min >= got_30min, "{got_45min} {got_30min}");
    assert_eq!(got_45min, want_next_day(got_45min));

    // Sleep until the next day. Do not close storage, since the cache of (date, metric id) entries isn't persisted
    // on-disk, and it will result into slow inserts.
    clock.sleep(&s, 35 * MINUTE); // 2000-01-02T00:20:00Z

    // Ingest data for the next day, it must hit the cache and do not result into significant amount of slow inserts.
    let before = metrics(&s).slow_per_day_index_inserts;
    add_rows(&s, &new_rows("metric3", -5, 0));
    let slow_inserts = metrics(&s).slow_per_day_index_inserts - before;
    let want_slow_inserts = if disable_per_day_index { 0 } else { NUM_SERIES as u64 };
    assert!(slow_inserts <= want_slow_inserts, "unexpected amount of slow inserts: {slow_inserts}");
    if !disable_per_day_index {
        // The series registered in advance aren't registered again.
        assert_eq!(slow_inserts, (NUM_SERIES - got_30min) as u64);
    }
    s.must_close();
}
