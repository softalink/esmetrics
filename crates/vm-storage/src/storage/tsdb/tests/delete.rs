use super::*;
use crate::storage::MetricRow;
use crate::storage::metric_row::split_metric_name_raw;
use crate::storage::partition::PartitionIndex;
use crate::storage::tag_filters::TagFilters;
use crate::storage::time::TimeRange;
use crate::storage::tsid_cache;

#[test]
fn storage_delete_pending_series() {
    const NUM_MONTHS: i64 = 10;
    let month = |i: i64| date(1971, 1 + i, 1);
    let middle = (NUM_MONTHS - 1) / 2;
    let dir = tempfile::tempdir().unwrap();
    let s = open(dir.path());
    let tfss = [tag_filters(&[("", "metric", false, false)])];

    let add_rows = |months: &mut dyn Iterator<Item = i64>| {
        for i in months {
            s.add_rows(&[metric_row("metric", &[("job", "job")], month(i), 1.0)], DEFAULT_PRECISION_BITS);
        }
    };
    let count_months_with_labels = || {
        let has_labels = |i: &i64| !search_label_names(&s, &[], time_range(month(*i), month(*i))).is_empty();
        (0..NUM_MONTHS).filter(has_labels).count() as i64
    };
    let count_rows = || count_rows(&s, time_range(month(0), i64::MAX), &tfss) as i64;

    // Verify no metrics exist
    assert_eq!(count_rows(), 0);

    // Add some rows and flush, so next delete_series() can delete them
    add_rows(&mut (0..=middle));
    s.debug_flush();

    // Add the rest of the rows – delete_series() won't see them since they are not flushed yet
    add_rows(&mut (middle + 1..NUM_MONTHS));
    assert_eq!(delete_series(&s, &tfss), 1);

    // Verify metrics are partially deleted
    s.debug_flush();
    assert_eq!(count_rows(), NUM_MONTHS / 2);

    // Verify all deleted TSIDs are recreated. TSIDs should be deleted only for some subset of months in the beginning.
    // Add rows in reverse order to ensure that cache is not leaking between partitions.
    add_rows(&mut (0..NUM_MONTHS).rev());
    s.debug_flush();
    assert_eq!(count_months_with_labels(), NUM_MONTHS);

    // Verify all metrics are present
    assert_eq!(count_rows(), NUM_MONTHS / 2 + NUM_MONTHS);
    s.must_close();
}

#[test]
fn storage_delete_series() {
    let tr = days((2026, 1, 15), (2026, 1, 15));
    for concurrency in [1, 4] {
        for disable_per_day_index in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let s = Storage::must_open(dir.path(), OpenOptions { disable_per_day_index, ..OpenOptions::default() });
            std::thread::scope(|scope| {
                for worker_num in 0..concurrency {
                    let s = &s;
                    scope.spawn(move || (0..10).for_each(|_| check_delete_series(worker_num, s, tr)));
                }
            });
            s.must_close();
        }
    }
}

fn count_metric_blocks(s: &Storage, tfs: &Arc<TagFilters>, tr: TimeRange) -> usize {
    let tfss = [Arc::clone(tfs)];
    let mut sr = crate::storage::Search::new(NO_DEADLINE, &no_trace(), s, &tfss, tr, 100_000).unwrap();
    let mut n = 0;
    while sr.next_metric_block(NO_DEADLINE).unwrap() {
        n += 1;
    }
    n
}

fn check_delete_series(worker_num: usize, s: &Storage, tr: TimeRange) {
    const ROWS_PER_METRIC: usize = 100;
    const METRICS_COUNT: usize = 30;
    let tenant = tenant_with_ids(worker_num as u32, 123);
    let mut rng = Rand::new(1);
    let worker_tag = format!("workerTag_{worker_num}");
    let search_label_names = || s.search_label_names(NO_DEADLINE, &no_trace(), tenant, &[], tr, 100_000, NO_LIMIT);
    // Without tenants there are series of other workers.
    let check_no_label_names = || {
        if HAS_TENANTS {
            assert_eq!(search_label_names().unwrap(), [b""; 0]);
        }
    };
    check_no_label_names();
    for i in 0..METRICS_COUNT {
        let (job, instance) = (format!("job_{i}_{worker_num}"), format!("instance_{i}_{worker_num}"));
        let tags = [("job", &job[..]), ("instance", &instance), (&worker_tag, "foobar")];
        let new_row = |_| {
            let timestamp = tr.min_timestamp + rng.int63n(tr.max_timestamp - tr.min_timestamp);
            tenant_metric_row(tenant, &format!("metric_{i}_{worker_num}"), &tags, timestamp, rng.norm_float64() * 1e6)
        };
        let mrs: Vec<_> = (0..ROWS_PER_METRIC).map(new_row).collect();
        s.add_rows(&mrs, DEFAULT_PRECISION_BITS);
    }
    s.debug_flush();

    // Verify tag values and tag keys exist
    let search_worker_tag_values = || {
        s.search_label_values(NO_DEADLINE, &no_trace(), tenant, worker_tag.as_bytes(), &[], tr, 100_000, NO_LIMIT)
            .unwrap()
    };
    assert!(!search_worker_tag_values().is_empty(), "unexpected empty number of tag values for workerTag");
    let names = search_label_names().unwrap();
    for name in ["__name__", "job", "instance", &worker_tag] {
        assert!(names.iter().any(|got| got == name.as_bytes()), "cannot find {name} in {names:?}");
    }

    for i in 0..METRICS_COUNT {
        let job = format!("job_{i}_{worker_num}");
        let tfs = tenant_tag_filters(tenant, &[("", "metric_.+", false, true), ("job", &job, false, false)]);
        assert!(count_metric_blocks(s, &tfs, tr) > 0, "expecting non-zero number of metric blocks for {tfs}");
        let deleted_count = delete_series(s, &[Arc::clone(&tfs)]);
        s.debug_flush();
        assert!(deleted_count > 0, "expecting non-zero number of deleted metrics on iteration {i}");
        assert_eq!(count_metric_blocks(s, &tfs, tr), 0, "unexpected metric blocks after the deletion for {tfs}");

        // Try deleting empty tfss
        let deleted_count = delete_series(s, &[]);
        s.debug_flush();
        assert_eq!(deleted_count, 0);
    }

    // Make sure no more metrics left for the given worker
    let tfs = tenant_tag_filters(tenant, &[("", &format!("metric_.+_{worker_num}"), false, true)]);
    assert_eq!(count_metric_blocks(s, &tfs, tr), 0);
    assert_eq!(search_worker_tag_values(), [b""; 0]);
    check_no_label_names();
}

#[test]
fn storage_delete_series_empty_filters() {
    const NUM_METRICS: i64 = 10;
    let tr = days((2020, 1, 1), (2020, 12, 31));
    let step = (tr.max_timestamp - tr.min_timestamp) / NUM_METRICS;
    let names: Vec<_> = (0..NUM_METRICS).map(|i| format!("metric_{i:04}")).collect();
    let mrs: Vec<_> =
        names.iter().zip(0..).map(|(name, i)| metric_row(name, &[], tr.min_timestamp + i * step, i as f64)).collect();
    let dir = tempfile::tempdir().unwrap();
    let s = open(dir.path());
    s.add_rows(&mrs, DEFAULT_PRECISION_BITS);
    s.debug_flush();

    // Confirm that metric names have been written to the index.
    let all_names = || {
        let tfss = [tag_filters(&[("__name__", ".*", false, true)])];
        metric_groups(s.search_metric_names(NO_DEADLINE, &no_trace(), &tfss, tr, NO_LIMIT).unwrap())
    };
    assert_eq!(all_names(), names);
    assert_eq!(delete_series(&s, &[]), 0);
    // Ensure that metric names haven't been deleted.
    assert_eq!(all_names(), names);
    s.must_close();
}

#[test]
fn storage_delete_series_too_many_timeseries() {
    let f = |tr, want: Option<usize>| {
        let mrs = generate_metric_rows(&mut Rand::new(1), 1000, "metric", tr);
        let dir = tempfile::tempdir().unwrap();
        let s = open(dir.path());
        s.add_rows(&mrs, DEFAULT_PRECISION_BITS);
        s.debug_flush();
        let got = s.delete_series(NO_DEADLINE, &no_trace(), &name_filter("metric.*"), 999);
        assert_eq!(got.ok(), want, "{tr}");
        s.must_close();
    };
    // All ingested samples belong to a single month. In this case, an error is expected because the number of
    // metrics registered within a single partition index is 1000 while the number of metrics to delete at once is 999.
    f(time_range(date(2024, 1, 1), date(2024, 1, 31)), None);
    // All ingested samples belong to two months. In this case, the requested metrics must be deleted because the 1000
    // metrics is spread across two months and each month has roughly 500 metrics. The limit is applied per index.
    f(time_range(date(2024, 1, 1), date(2024, 2, 29)), Some(1000));
}

#[test]
fn storage_delete_series_add_again_in_one_batch() {
    let dir = tempfile::tempdir().unwrap();
    let s = open(dir.path());
    let tfss = [tag_filters(&[("", "metric", false, false)])];

    // Adds one row per month starting from the given month in a single batch.
    let add_rows = |from: i64, num_months: i64| {
        let mrs: Vec<_> =
            (from..from + num_months).map(|i| metric_row("metric", &[], date(1971, 1 + i, 1), 1.0)).collect();
        s.add_rows(&mrs, DEFAULT_PRECISION_BITS);
        s.debug_flush();
    };
    let count_rows = || count_rows(&s, time_range(date(1971, 1, 1), i64::MAX), &tfss);

    // Add rows for the last 36 of 60 months and delete them.
    add_rows(24, 36);
    assert_eq!(count_rows(), 36);
    assert_eq!(delete_series(&s, &tfss), 1);
    assert_eq!(count_rows(), 0);

    // Add rows for all 60 months in a single batch. The batch starts in partitions without the deleted series,
    // so the rows in partitions with the deleted series must get a new series instead of the deleted one.
    add_rows(0, 60);
    assert_eq!(count_rows(), 60);

    // Verify the deleted series wasn't reused.
    assert_eq!(metrics(&s).new_timeseries_created, 2);
    s.must_close();
}

/// Checks which filters are cached for every month, and the number of deleted series in every month.
struct Caches<'a> {
    s: &'a Storage,
    months: [TimeRange; 2],
    tfsss: [[Arc<TagFilters>; 1]; 5],
    rows: [&'a MetricRow; 3],
}

impl Caches<'_> {
    fn check(&self, cached: [[bool; 2]; 5], deleted: [usize; 2]) {
        // The deletion doesn't affect the cache of series ids.
        for mr in self.rows {
            let (labels, group) = split_metric_name_raw(&mr.metric_name_raw);
            assert!(self.s.tsid_cache.get(tsid_cache::hash(labels), labels, group, |_| ()).is_some(), "{mr}");
        }
        for (month, &tr) in self.months.iter().enumerate() {
            let ptws = self.s.table().get_partitions(tr);
            assert_eq!(ptws.len(), 1, "unexpected partitions count for {tr}");
            let idb = ptws[0].idb();
            for (tfss, cached) in self.tfsss.iter().zip(cached) {
                let (min_date, max_date) = tr.date_range();
                for date in min_date..=max_date {
                    let got = idb.has_cached_metric_ids(tfss, date);
                    assert_eq!(got, cached[month], "unexpected tag filters in cache: {} for {tr}", tfss[0]);
                }
            }
            assert_eq!(idb.deleted_metric_ids().len(), deleted[month], "unexpected number of deleted ids for {tr}");
        }
    }

    fn search(&self, filter: usize, month: usize, want_metric_count: usize) {
        let names =
            self.s.search_metric_names(NO_DEADLINE, &no_trace(), &self.tfsss[filter], self.months[month], 2).unwrap();
        assert_eq!(names.len(), want_metric_count);
    }

    fn delete(&self, filter: usize) {
        let got = self.s.delete_series(NO_DEADLINE, &no_trace(), &self.tfsss[filter], 2).unwrap();
        assert_eq!(got, 1, "unexpected deleted series count");
    }
}

#[test]
fn storage_delete_series_caches_are_updated_or_reset() {
    let months = [1, 2].map(|month| time_range(date(2024, month, 1), date(2024, month, 15)));
    let row = |name, month: usize, value| metric_row(name, &[], months[month].min_timestamp, value);
    let mrs = [row("metric1", 0, 123.0), row("metric2", 1, 456.0), row("metric3", 0, 789.0), row("metric3", 1, 987.0)];
    let dir = tempfile::tempdir().unwrap();
    let s = open(dir.path());
    s.add_rows(&mrs, DEFAULT_PRECISION_BITS);
    s.debug_flush();

    const METRIC1: usize = 0;
    const METRIC2: usize = 1;
    const METRIC3: usize = 2;
    const METRIC12: usize = 3;
    const METRIC123: usize = 4;
    let c = Caches {
        s: &s,
        months,
        tfsss: ["metric1", "metric2", "metric3", "metric(1|2)", "metric(1|2|3)"].map(name_filter),
        rows: [&mrs[0], &mrs[1], &mrs[2]],
    };
    let mut cached = [[false; 2]; 5];

    // The data is inserted but never queried or deleted. Expect all three metrics to be in the cache of series ids
    // and expect other caches to be empty.
    c.check(cached, [0, 0]);

    // The search result must be cached only for the requested filters and month, even if it is empty.
    for (filter, month, want_metric_count) in [
        (METRIC1, 0, 1),
        // month2 does not contain metric1, but the empty result is still cached for month2.
        (METRIC1, 1, 0),
        // month1 does not contain metric2, but the empty result is still cached for month1.
        (METRIC2, 0, 0),
        (METRIC2, 1, 1),
        // Both months contain metric3; however, the filters are cached only for the requested month.
        (METRIC3, 0, 1),
        (METRIC3, 1, 1),
        (METRIC12, 0, 1),
        (METRIC12, 1, 1),
        (METRIC123, 0, 2),
        (METRIC123, 1, 2),
    ] {
        c.search(filter, month, want_metric_count);
        cached[filter][month] = true;
        c.check(cached, [0, 0]);
    }

    // Delete metric1. Tag filters for month1 must be cleared but not for month2 because metric1 is in month1 only.
    c.delete(METRIC1);
    c.check([[false, true]; 5], [1, 0]);

    // Delete metric2. Tag filters for month2 must be cleared but created again for month1 (because searching for
    // metric ids happens across all indexes and causes re-population of the cache).
    c.delete(METRIC2);
    let mut cached = [[false; 2]; 5];
    cached[METRIC2][0] = true;
    c.check(cached, [1, 1]);

    // Delete metric3. Tag filters cache for both months must be cleared, because metric3 existed in both months.
    c.delete(METRIC3);
    c.check([[false; 2]; 5], [2, 2]);
    s.must_close();
}

#[test]
fn storage_delete_series_from_prev_and_curr_index_db() {
    const NUM_SERIES: usize = 100;
    let mut rng = Rand::new(1);
    let mrss = [("prev", 1), ("curr", 2), ("pt", 3)]
        .map(|(prefix, day)| generate_metric_rows(&mut rng, NUM_SERIES, prefix, days((2020, 1, day), (2020, 1, day))));
    let dir = tempfile::tempdir().unwrap();
    let mut s = open(dir.path());
    // The previous legacy index, the current legacy index and the index of the partition.
    for (i, mrs) in mrss.iter().enumerate() {
        s.add_rows(mrs, DEFAULT_PRECISION_BITS);
        s.debug_flush();
        assert_eq!(delete_series(&s, &name_filter(".*")), NUM_SERIES);
        assert_eq!(metrics(&s).deleted_metrics_count, ((i + 1) * NUM_SERIES) as u64);
        if i < 2 {
            s = convert_to_legacy(s, false);
        }
    }
    s.must_close();
}

/// The memoized registration in the per-day index mustn't outlive the series.
#[test]
fn deleted_series_are_registered_again_via_fast_path() {
    let dir = tempfile::tempdir().unwrap();
    let s = open(dir.path());
    let tr = days((2025, 1, 1), (2025, 1, 1));
    let mrs: Vec<_> = (0..100).map(|i| metric_row("m", &[("a", "b")], tr.min_timestamp + i * 1000, 1.0)).collect();
    for i in 1..=3 {
        for mr in &mrs {
            s.add_rows(std::slice::from_ref(mr), 64);
        }
        s.debug_flush();
        assert_eq!(count_rows(&s, tr, &name_filter("m")), 100);
        assert_eq!(metrics(&s).new_timeseries_created, i);
        assert_eq!(delete_series(&s, &name_filter("m")), 1);
    }
    s.must_close();
}
