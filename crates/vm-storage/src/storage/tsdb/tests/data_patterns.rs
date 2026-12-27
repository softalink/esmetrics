use std::collections::{BTreeMap, BTreeSet};

use super::*;
use crate::storage::MetricRow;
use crate::storage::time::{MSEC_PER_DAY, TimeRange, timestamp_to_partition_name};
use crate::testutil::tenant;

#[test]
fn storage_register_metric_names_various_data_patterns() {
    check_concurrently(true, &|s, mrs| s.register_metric_names(&no_trace(), mrs));
}

#[test]
fn storage_add_rows_various_data_patterns() {
    check_concurrently(false, &|s, mrs| s.add_rows(mrs, DEFAULT_PRECISION_BITS));
}

type Op<'a> = &'a (dyn Fn(&Storage, &[MetricRow]) + Sync);

/// Tests different concurrency use cases when ingesting data of different patterns.
/// Each use case is considered with and without the per-day index.
fn check_concurrently(register_only: bool, op: Op<'_>) {
    const CONCURRENCY: usize = 4;
    for disable_per_day_index in [false, true] {
        // serial, concurrentRows, concurrentBatches
        for (concurrency, split_batches) in [(1, false), (CONCURRENCY, true), (CONCURRENCY, false)] {
            // Go runs different patterns in parallel.
            std::thread::scope(|scope| {
                for pattern in 0..16 {
                    let is_set = move |bit: u8| pattern & (1 << bit) != 0;
                    let opts = BatchOptions {
                        disable_per_day_index,
                        register_only,
                        same_batch_metric_names: is_set(3),
                        same_row_metric_names: is_set(2),
                        same_batch_dates: is_set(1),
                        same_row_dates: is_set(0),
                    };
                    scope.spawn(move || check_pattern(&opts, op, concurrency, split_batches));
                }
            });
        }
    }
}

fn check_pattern(opts: &BatchOptions, op: Op<'_>, concurrency: usize, split_batches: bool) {
    let (batches, want) = generate_batches(opts);
    let is_strict = concurrency == 1;
    let dir = tempfile::tempdir().unwrap();
    let s = Storage::must_open(
        dir.path(),
        OpenOptions { disable_per_day_index: opts.disable_per_day_index, ..OpenOptions::default() },
    );
    do_concurrently(&s, op, concurrency, split_batches, &batches);
    s.debug_flush();
    check_counts(&s, &want, want.rows_added_total, is_strict, opts);

    // Empty the cache to test the case when series are retrieved from the index.
    s.reset_and_save_tsid_cache();
    do_concurrently(&s, op, concurrency, split_batches, &batches);
    s.debug_flush();
    check_counts(&s, &want, 2 * want.rows_added_total, is_strict, opts);
    s.must_close();
}

/// Performs `op` on metric rows concurrently.
///
/// If `split_batches` is false, then each batch is processed in a separate thread. Otherwise, rows from a single batch
/// are spread across multiple threads.
fn do_concurrently(s: &Storage, op: Op<'_>, concurrency: usize, split_batches: bool, batches: &[Vec<MetricRow>]) {
    let (tx, rx) = crossbeam_channel::bounded::<&[MetricRow]>(0);
    std::thread::scope(|scope| {
        for _ in 0..concurrency {
            let rx = rx.clone();
            scope.spawn(move || rx.iter().for_each(|mrs| op(s, mrs)));
        }
        let n = if split_batches { concurrency } else { 1 };
        for batch in batches {
            for mrs in batch.chunks((batch.len() / n).max(1)) {
                tx.send(mrs).unwrap();
            }
        }
        drop(tx);
    });
}

struct Counts {
    rows_added_total: u64,
    new_timeseries_created: u64,
    /// The number of series by day.
    series_by_day: BTreeMap<i64, usize>,
}

/// Compares various counts with the wanted ones.
///
/// Some counts can be greater than wanted values if `is_strict` isn't set, because duplicate metric ids
/// can be created when rows are inserted concurrently.
fn check_counts(s: &Storage, want: &Counts, rows_added_total: u64, is_strict: bool, opts: &BatchOptions) {
    let check = |name: &str, got: u64, want: u64| {
        let is_ok = if is_strict { got == want } else { got >= want };
        assert!(is_ok, "unexpected {name}: got {got}, want {want}; strict={is_strict}, {opts:?}");
    };
    let m = metrics(s);
    assert_eq!(m.rows_added_total, rows_added_total, "{opts:?}");
    check("new_timeseries_created", m.new_timeseries_created, want.new_timeseries_created);
    for (&day, &count) in &want.series_by_day {
        let tr = day_range(day);
        assert_eq!(count_all_metric_names(s, tr), count, "{tr}: unexpected metric name count; {opts:?}");
        check("metric id count", count_metric_ids(s, ".*", tr) as u64, count as u64);
        let date = (tr.min_timestamp / MSEC_PER_DAY) as u64;
        let status = s.get_tsdb_status(NO_DEADLINE, &no_trace(), tenant(), &[], date, b"", 10, 1_000_000).unwrap();
        check("total_series", status.total_series, count as u64);
    }
}

#[derive(Clone, Copy, Debug)]
struct BatchOptions {
    disable_per_day_index: bool,
    register_only: bool,
    same_batch_metric_names: bool,
    same_row_metric_names: bool,
    same_batch_dates: bool,
    same_row_dates: bool,
}

/// Returns the time range for the given day since 1971-01-01.
fn day_range(day: i64) -> TimeRange {
    // In Go the last argument of time.Date is in nanoseconds, so days end at 23:59:59.000.
    time_range(date(1971, 1, 1 + day), date(1971, 1, 2 + day) - 1000)
}

/// Generates batches of rows with various combinations of metric names and dates. Also returns the counts
/// that the storage is expected to report once the batches are ingested.
fn generate_batches(opts: &BatchOptions) -> (Vec<Vec<MetricRow>>, Counts) {
    const NUM_BATCHES: usize = 3;
    const NUM_ROWS_PER_BATCH: usize = 30;
    let mut rng = Rand::new(1);
    let mut day = 0;
    let mut names = BTreeSet::new();
    let mut names_by_day = BTreeMap::<i64, BTreeSet<String>>::new();
    // There is a separate index per partition.
    let mut names_by_month = BTreeMap::<String, BTreeSet<String>>::new();
    let month = |day| timestamp_to_partition_name(day_range(day).min_timestamp);

    let mut batches = Vec::new();
    for batch in 0..NUM_BATCHES {
        let batch_suffix = if opts.same_batch_metric_names { String::new() } else { format!("_batch{batch}") };
        let mut rows = Vec::new();
        for row in 0..NUM_ROWS_PER_BATCH {
            let row_suffix = if opts.same_row_metric_names { String::new() } else { format!("_row{row}") };
            let name = format!("metric{batch_suffix}{row_suffix}");
            let tr = day_range(day);
            let timestamp = rng.int63n(tr.max_timestamp - tr.min_timestamp) + tr.min_timestamp;
            rows.push(metric_row(&name, &[], timestamp, rng.norm_float64() * 1e6));
            names.insert(name.clone());
            names_by_day.entry(day).or_default().insert(name.clone());
            names_by_month.entry(month(day)).or_default().insert(name);
            if !opts.same_row_dates {
                day += 1;
            }
        }
        batches.push(rows);
        if opts.same_batch_dates {
            day = 0;
        } else if opts.same_row_dates {
            day += 1;
        }
    }

    let series_by_day = names_by_day
        .iter()
        .map(|(&day, names)| {
            let count = if opts.disable_per_day_index { names_by_month[&month(day)].len() } else { names.len() };
            (day, count)
        })
        .collect();
    let counts = Counts {
        // Only series are registered without adding samples in the register mode.
        rows_added_total: if opts.register_only { 0 } else { (NUM_BATCHES * NUM_ROWS_PER_BATCH) as u64 },
        new_timeseries_created: names.len() as u64,
        series_by_day,
    };
    (batches, counts)
}
