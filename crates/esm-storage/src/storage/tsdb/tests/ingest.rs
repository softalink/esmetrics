use super::*;
use crate::storage::time::MAX_UNIX_MILLI;
use crate::storage::{MetricRow, partition::PartitionMetrics};

#[test]
fn storage_open_close() {
    let dir = tempfile::tempdir().unwrap();
    for _ in 0..10 {
        // Go's retention is -1. A `Duration` can't be negative; zero means the same, the maximum retention.
        let opts = OpenOptions {
            retention: Duration::ZERO,
            max_hourly_series: 100_000,
            max_daily_series: 1_000_000,
            ..OpenOptions::default()
        };
        Storage::must_open(dir.path(), opts).must_close();
    }
}

#[test]
fn storage_rand_timestamps() {
    let dir = tempfile::tempdir().unwrap();
    let opts = OpenOptions { retention: 10 * RETENTION_31_DAYS, ..OpenOptions::default() };
    let mut s = Storage::must_open(dir.path(), opts.clone());
    // serial
    for _ in 0..3 {
        check_rand_timestamps(&s);
        s.must_close();
        s = Storage::must_open(dir.path(), opts.clone());
    }
    // concurrent
    run_concurrently(|_| (0..2).for_each(|_| check_rand_timestamps(&s)));
    s.must_close();
}

fn check_rand_timestamps(s: &Storage) {
    let current_time = esm_runtime::clock::now_millis();
    let mut rng = Rand::new(1);
    let tags = [("job", "webservice"), ("instance", "1.2.3.4")];
    for _ in 0..3 {
        let new_row = |_| {
            let group = format!("metric_{}", rng.intn(100));
            let timestamp = current_time - ((rng.float64() - 0.2) * (2 * s.retention_msecs) as f64) as i64;
            let value = rng.norm_float64() * 1e11;
            metric_row(&group, &tags, timestamp, value)
        };
        let mrs: Vec<_> = (0..5000).map(new_row).collect();
        s.add_rows(&mrs, DEFAULT_PRECISION_BITS);
    }
    // Verify the storage contains rows.
    assert!(metrics(s).table_metrics.total.total_rows_count() > 0, "expecting at least one row in storage");
}

#[test]
fn storage_register_metric_names_serial() {
    let dir = tempfile::tempdir().unwrap();
    let s = open(dir.path());
    check_register_metric_names(&s);
    s.must_close();
}

#[test]
fn storage_register_metric_names_concurrent() {
    let dir = tempfile::tempdir().unwrap();
    let s = open(dir.path());
    run_concurrently(|_| check_register_metric_names(&s));
    s.must_close();
}

fn check_register_metric_names(s: &Storage) {
    const METRICS_PER_ADD: usize = 1000;
    const ADDS_COUNT: usize = 10;
    let add_ids: Vec<_> = (0..ADDS_COUNT).map(|i| i.to_string()).collect();
    for add_id in &add_ids {
        let now = esm_runtime::clock::now_millis();
        let tags = [("job", "webservice"), ("instance", "1.2.3.4"), ("add_id", &add_id[..])];
        let mrs: Vec<_> = (0..METRICS_PER_ADD).map(|j| metric_row(&format!("metric_{j}"), &tags, now, 0.0)).collect();
        s.register_metric_names(&no_trace(), &mrs);
    }

    // Verify the storage contains the added metric names.
    s.debug_flush();
    let now = esm_runtime::clock::now_millis();
    let tr = time_range(now - 24 * 3600 * 1000, now + 60 * 1000);
    let other_tenant = tenant_with_ids(13, 35);
    for tr in [time_range(0, i64::MAX), tr] {
        let names = s.search_label_names(NO_DEADLINE, &no_trace(), tenant(), &[], tr, 100, NO_LIMIT).unwrap();
        assert_eq!(sorted_strings(names), ["__name__", "add_id", "instance", "job"]);
        let max_values = ADDS_COUNT + 100;
        let values =
            s.search_label_values(NO_DEADLINE, &no_trace(), tenant(), b"add_id", &[], tr, max_values, NO_LIMIT);
        assert_eq!(sorted_strings(values.unwrap()), add_ids);

        if HAS_TENANTS {
            // Other tenants have no labels.
            let names = s.search_label_names(NO_DEADLINE, &no_trace(), other_tenant, &[], tr, 100, NO_LIMIT);
            assert_eq!(names.unwrap(), [b""; 0]);
            let values =
                s.search_label_values(NO_DEADLINE, &no_trace(), other_tenant, b"add_id", &[], tr, max_values, NO_LIMIT);
            assert_eq!(values.unwrap(), [b""; 0]);
        }
    }

    // Verify that search_metric_names returns correct result.
    let tfss = [tag_filters(&[("add_id", "0", false, false)])];
    let max_metrics = METRICS_PER_ADD * ADDS_COUNT * 100 + 100;
    let names = s.search_metric_names(NO_DEADLINE, &no_trace(), &tfss, tr, max_metrics).unwrap();
    assert!(names.len() >= METRICS_PER_ADD, "unexpected number of names: {}", names.len());
    let mut mn = crate::storage::metric_name::MetricName::default();
    for name in names {
        mn.unmarshal(&name).unwrap();
        assert_eq!(mn.get_tag_value("add_id"), Some(&b"0"[..]));
        assert_eq!(mn.get_tag_value("job"), Some(&b"webservice"[..]));
    }
    if HAS_TENANTS {
        let tfss = [tenant_tag_filters(other_tenant, &[("add_id", "0", false, false)])];
        let names = s.search_metric_names(NO_DEADLINE, &no_trace(), &tfss, tr, max_metrics).unwrap();
        assert!(names.is_empty(), "unexpected names of another tenant: {names:?}");
    }
}

/// Go creates a partition for any timestamp here. Its time range overflows for the first and the last ones, so the next
/// series with the same timestamp makes Go panic, because the directory already exists. For years outside `0..=9999`
/// Go can't open the partition again.
#[test]
fn storage_register_metric_names_unsupported_timestamps() {
    use crate::storage::time::MIN_UNIX_MILLI;

    let too_small = [i64::MIN, i64::MIN + 1, -1_000_000_000_000_000, -1, 0, MIN_UNIX_MILLI - 1];
    let too_big = [MAX_UNIX_MILLI + 1, 1_000_000_000_000_000, i64::MAX - 1, i64::MAX];
    let supported = [MIN_UNIX_MILLI, MAX_UNIX_MILLI];
    let dir = tempfile::tempdir().unwrap();
    let s = open(dir.path());
    let count_partitions = || std::fs::read_dir(dir.path().join("data/small")).unwrap().count();
    let partitions_count = count_partitions();
    for timestamp in too_small.into_iter().chain(too_big) {
        // Every call used to create the partition again.
        for name in ["a", "b"] {
            s.register_metric_names(&no_trace(), &[metric_row(name, &[], timestamp, 0.0)]);
        }
    }
    assert_eq!(count_partitions(), partitions_count);
    let m = metrics(&s);
    assert_eq!(m.new_timeseries_created, 0);
    assert_eq!(m.too_small_timestamp_rows, 2 * too_small.len() as u64);
    assert_eq!(m.too_big_timestamp_rows, 2 * too_big.len() as u64);

    // They don't prevent from registering the other names of the same request.
    let mrs: Vec<_> = [i64::MIN, supported[0], 0, supported[0] + 1, i64::MAX, supported[1], supported[1] + 1]
        .into_iter()
        .enumerate()
        .map(|(i, timestamp)| metric_row(&format!("metric_{i}"), &[], timestamp, 0.0))
        .collect();
    s.register_metric_names(&no_trace(), &mrs);
    s.debug_flush();
    assert_eq!(metrics(&s).new_timeseries_created, 3);
    for (timestamp, expected) in [(supported[0], &["metric_1", "metric_3"][..]), (supported[1], &["metric_5"])] {
        let tr = time_range(timestamp, timestamp);
        let names =
            s.search_label_values(NO_DEADLINE, &no_trace(), tenant(), b"__name__", &[], tr, 100, NO_LIMIT).unwrap();
        assert_eq!(sorted_strings(names), expected);
    }
    s.must_close();
    open(dir.path()).must_close();
}

struct RowsNotAdded {
    name: &'static str,
    retention: Duration,
    max_backfill_age: Duration,
    mrs: Vec<MetricRow>,
    tr: crate::storage::time::TimeRange,
    want_invalid_raw_metric_names: u64,
    want_too_small: u64,
    want_too_big: u64,
}

#[test]
fn storage_rows_not_added() {
    const NUM_ROWS: usize = 1000;
    let f = |opts: RowsNotAdded| {
        let dir = tempfile::tempdir().unwrap();
        let (retention, max_backfill_age) = (opts.retention, opts.max_backfill_age);
        let s = Storage::must_open(dir.path(), OpenOptions { retention, max_backfill_age, ..OpenOptions::default() });
        s.add_rows(&opts.mrs, DEFAULT_PRECISION_BITS);
        s.debug_flush();
        let m = metrics(&s);
        let name = opts.name;
        assert_eq!(count_all_metric_names(&s, opts.tr), 0, "{name}: unexpected metric name count");
        assert_eq!(m.rows_received_total, NUM_ROWS as u64, "{name}");
        assert_eq!(m.rows_added_total, 0, "{name}");
        assert_eq!(m.invalid_raw_metric_names, opts.want_invalid_raw_metric_names, "{name}");
        // Go sets these fields in the table, but doesn't check them.
        assert_eq!(m.too_small_timestamp_rows, opts.want_too_small, "{name}");
        assert_eq!(m.too_big_timestamp_rows, opts.want_too_big, "{name}");
        // Go looks for invalid names in the cache before parsing them.
        assert_eq!(m.slow_row_inserts, opts.want_invalid_raw_metric_names, "{name}");
        s.must_close();
    };
    let mut rng = Rand::new(1);
    let mut rows = |tr| generate_metric_rows(&mut rng, NUM_ROWS, "metric", tr);
    let now = esm_runtime::clock::now_millis();
    let two_days_ago = now - 49 * 3600 * 1000;
    let default = || RowsNotAdded {
        name: "",
        retention: Duration::ZERO,
        max_backfill_age: Duration::ZERO,
        mrs: Vec::new(),
        tr: time_range(0, 0),
        want_invalid_raw_metric_names: 0,
        want_too_small: 0,
        want_too_big: 0,
    };

    let tr = time_range(-1000, -1);
    f(RowsNotAdded { name: "NegativeTimestamps", mrs: rows(tr), tr, want_too_small: 1000, ..default() });

    let tr = time_range(two_days_ago, two_days_ago + 1000);
    f(RowsNotAdded {
        name: "TooSmallTimestamps",
        retention: 2 * DAY,
        mrs: rows(tr),
        tr,
        want_too_small: 1000,
        ..default()
    });

    let tr = time_range(MAX_UNIX_MILLI + 1, MAX_UNIX_MILLI + 1001);
    f(RowsNotAdded {
        name: "TooBigTimestamps",
        retention: 2 * DAY,
        mrs: rows(tr),
        tr,
        want_too_big: 1000,
        ..default()
    });

    let tr = time_range(two_days_ago, two_days_ago + 1000);
    f(RowsNotAdded {
        name: "TooSmallTimestampsForMaxBackfillAge",
        max_backfill_age: 2 * DAY,
        mrs: rows(tr),
        tr,
        want_too_small: 1000,
        ..default()
    });

    let tr = time_range(now, now + 1000);
    let mut mrs = rows(tr);
    mrs.iter_mut().for_each(|mr| mr.metric_name_raw = b"garbage".to_vec());
    f(RowsNotAdded { name: "InvalidMetricNameRaw", mrs, tr, want_invalid_raw_metric_names: 1000, ..default() });
}

#[test]
fn storage_rows_not_added_series_limit_exceeded() {
    const NUM_ROWS: u64 = 1000;
    for (max_hourly_series, max_daily_series) in [(500, 0), (0, 500)] {
        let mut rng = Rand::new(1);
        let now = esm_runtime::clock::now_millis();
        let tr = time_range(now, now + 1000);
        let mrs = generate_metric_rows(&mut rng, NUM_ROWS as usize, "metric", tr);
        let dir = tempfile::tempdir().unwrap();
        let opts = OpenOptions { max_hourly_series, max_daily_series, ..OpenOptions::default() };
        let add_and_check = |s: Arc<Storage>, path_name: &str| {
            s.add_rows(&mrs, DEFAULT_PRECISION_BITS);
            s.debug_flush();
            let m = metrics(&s);
            assert_eq!(m.rows_received_total, NUM_ROWS, "{path_name}");
            let (hourly, daily) = (m.hourly_series_limit_rows_dropped, m.daily_series_limit_rows_dropped);
            assert!(max_hourly_series == 0 || hourly > 0, "{path_name}: rows must be dropped by the hourly limit");
            assert!(max_daily_series == 0 || daily > 0, "{path_name}: rows must be dropped by the daily limit");
            let want = NUM_ROWS - (hourly + daily);
            assert_eq!(count_all_metric_names(&s, tr) as u64, want, "{path_name}: unexpected metric name count");
            assert_eq!(m.rows_added_total, want, "{path_name}");
            s.must_close();
        };
        // Insert metrics into the empty storage. The insertion will take the slow path.
        add_and_check(Storage::must_open(dir.path(), opts.clone()), "Slow Path");
        // Open the storage again and insert the same metrics again.
        // This time the cache should have the metric names and the fast path branch will be executed.
        add_and_check(Storage::must_open(dir.path(), opts.clone()), "Fast Path");
        // Open the storage again, drop the cache, and insert the same metrics again. This time the cache should not
        // have the metric names so they will be searched in index. Thus, the insertion takes the slower path.
        let s = Storage::must_open(dir.path(), opts);
        s.reset_and_save_tsid_cache();
        add_and_check(s, "Slower Path");
    }
}

#[test]
fn storage_add_rows_with_zero_date() {
    for disable_per_day_index in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let s = Storage::must_open(dir.path(), OpenOptions { disable_per_day_index, ..OpenOptions::default() });
        check_add_rows_with_zero_date(&s, disable_per_day_index);
        s.must_close();
    }
}

fn check_add_rows_with_zero_date(s: &Storage, disable_per_day_index: bool) {
    const NUM_DAYS: i64 = 4;
    const DAY_MSECS: i64 = 24 * 3600 * 1000;
    let new_row = |day| {
        let value = format!("value_{day:02}");
        let label_name = format!("label_{day:02}");
        let tags = [(&label_name[..], "value"), ("label", &value)];
        metric_row(&format!("metric_{day:02}"), &tags, day * DAY_MSECS, 0.0)
    };
    let mrs: Vec<_> = (0..NUM_DAYS).map(new_row).collect();
    s.add_rows(&mrs, DEFAULT_PRECISION_BITS);
    s.debug_flush();
    let m = metrics(s);
    assert_eq!(m.new_timeseries_created, NUM_DAYS as u64 - 1);
    assert_eq!(m.too_small_timestamp_rows, 1);

    let check = |tr, metric_names: &[&str], label_names: &[&str], label_values: &[&str], rows: &[MetricRow]| {
        let tfss = name_filter("metric_.*");
        assert_eq!(search_metric_groups(s, "metric_.*", tr), metric_names, "{tr}");
        assert_eq!(search_label_names(s, &tfss, tr), label_names, "{tr}");
        let value_tfss = [tag_filters(&[("label", "value_.*", false, true)])];
        assert_eq!(search_label_values(s, "label", &value_tfss, tr), label_values, "{tr}");
        check_search_result(s, tr, &tfss, rows).unwrap();
    };

    // Empty time range and the first day. Expect empty search results.
    check(time_range(0, 0), &[], &[], &[], &[]);
    check(time_range(0, DAY_MSECS - 1), &[], &[], &[], &[]);
    // The second day, and the first two days. Expect results on the second day only.
    for tr in [time_range(DAY_MSECS, 2 * DAY_MSECS - 1), time_range(0, 2 * DAY_MSECS - 1)] {
        if disable_per_day_index {
            // Expect index search results for all days if per-day index is disabled.
            check(
                tr,
                &["metric_01", "metric_02", "metric_03"],
                &["__name__", "label", "label_01", "label_02", "label_03"],
                &["value_01", "value_02", "value_03"],
                &mrs[1..2],
            );
        } else {
            check(tr, &["metric_01"], &["__name__", "label", "label_01"], &["value_01"], &mrs[1..2]);
        }
    }
}

/// Concurrent threads must be able to read their own writes.
///
/// This test focuses on reading the index. For reading the data see
/// `storage_add_flush_search_data_concurrently` in tests for the search.
#[test]
fn storage_add_flush_search_metric_names_concurrently() {
    let dir = tempfile::tempdir().unwrap();
    let s = open(dir.path());
    let check = |worker_id: usize, tr: crate::storage::time::TimeRange| {
        const NUM_METRICS: i64 = 100;
        let step = (tr.max_timestamp - tr.min_timestamp) / NUM_METRICS;
        let timestamps = (0..NUM_METRICS).map(|i| tr.min_timestamp + i * step);
        let (names, mrs): (Vec<_>, Vec<_>) = timestamps
            .map(|timestamp| {
                let name = format!("metric_{worker_id:04}_{timestamp}");
                let mr = metric_row(&name, &[], timestamp, 0.0);
                (name, mr)
            })
            .unzip();
        s.add_rows(&mrs, DEFAULT_PRECISION_BITS);
        s.debug_flush();
        let got = search_metric_groups(&s, &format!("metric_{worker_id:04}.*"), tr);
        assert_eq!(got, names, "worker {worker_id} failed on tr={tr}");
    };
    std::thread::scope(|scope| {
        for worker_id in 0..20 {
            let check = &check;
            scope.spawn(move || {
                for month in 1..=12 {
                    // As in Go, the last day of the month isn't included.
                    check(worker_id, time_range(date(2025, month, 1), date(2025, month + 1, 0) - 1));
                }
            });
        }
    });
    s.must_close();
}

/// The shared-prefix API must give the same result as adding separate rows.
#[test]
fn rows_inserter_is_equal_to_add_rows() {
    use crate::storage::Sample;
    use crate::storage::metric_name::{marshal_metric_group_raw, marshal_metric_name_raw};

    let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let storages = dirs.each_ref().map(|dir| open(dir.path()));
    let start = date(2025, 1, 30);
    let mut rng = Rand::new(1);
    // It covers series created in the middle of the row, multiple days and partitions, rows with different sets
    // of metrics, repeated metrics, invalid and special values.
    for round in 0..40 {
        let mut mrs = Vec::new();
        let mut inserter = storages[1].rows_inserter(64);
        for host in 0..30 {
            let labels = if host == 0 { vec![] } else { vec![("host".to_owned(), format!("host_{host}"))] };
            let mut prefix = Vec::new();
            marshal_metric_name_raw(&mut prefix, tenant(), labels.iter().map(|(k, v)| (k.as_bytes(), v.as_bytes())));
            let timestamp = start + round * 3 * 3600 * 1000 + host;
            let samples: Vec<_> = (0..rng.intn(15))
                .map(|i| {
                    let group = format!("cpu_{}", if rng.intn(5) == 0 { rng.intn(20) } else { i });
                    let timestamp = if rng.intn(20) == 0 { timestamp - rng.int63n(1 << 45) } else { timestamp };
                    let value = if rng.intn(20) == 0 { f64::NAN } else { rng.intn(100) as f64 };
                    (group, timestamp, value)
                })
                .collect();
            for (group, timestamp, value) in &samples {
                let mut metric_name_raw = prefix.clone();
                marshal_metric_group_raw(&mut metric_name_raw, group.as_bytes());
                mrs.push(MetricRow { metric_name_raw, timestamp: *timestamp, value: *value });
            }
            let samples: Vec<_> = samples
                .iter()
                .map(|(group, timestamp, value)| Sample {
                    metric_group: group.as_bytes(),
                    timestamp: *timestamp,
                    value: *value,
                })
                .collect();
            inserter.add(&prefix, &samples);
        }
        drop(inserter);
        storages[0].add_rows(&mrs, 64);
    }
    let [a, b] = storages.each_ref().map(|s| {
        s.debug_flush();
        let m = metrics(s);
        let PartitionMetrics { pending_rows, .. } = m.table_metrics.total;
        assert_eq!(pending_rows, 0);
        (
            search_rows(s, time_range(0, i64::MAX), &name_filter(".*")).unwrap(),
            (m.rows_received_total, m.rows_added_total, m.too_small_timestamp_rows, m.new_timeseries_created),
            (m.slow_row_inserts, m.slow_per_day_index_inserts, m.timeseries_repopulated),
            (m.tsid_cache.misses, m.tsid_cache.size),
        )
    });
    assert!(a.0.len() > 5000, "{}", a.0.len());
    assert_eq!(a.1.1, a.0.len() as u64);
    assert_eq!((a.1, a.2, a.3), (b.1, b.2, b.3));
    assert!(a.0 == b.0, "unexpected rows");
    storages.iter().for_each(|s| s.must_close());
}
