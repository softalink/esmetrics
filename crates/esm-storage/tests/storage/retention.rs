//! Historical and future retention.
use esm_storage::storage::time::{MSEC_PER_DAY, MSEC_PER_HOUR, TimeRange, timestamp_to_partition_name};

use super::*;

fn check_rows(s: &Storage, tr: TimeRange, want: &[MetricRow]) {
    check_search_result(s, tr, &name_filter(".*"), want)
        .unwrap_or_else(|e| panic!("[now: {} tr: {tr}] search failed unexpectedly: {e:#}", clock::now_secs()));
}

#[test]
fn storage_future_and_historical_retention() {
    let clock = Clock::new();
    let opts = OpenOptions { retention: 180 * DAY, future_retention: 180 * DAY, ..OpenOptions::default() };
    let dir = tempfile::tempdir().unwrap();
    let mut s = open(&dir, opts.clone());

    // Ingest samples for previous and future year. 10 samples per day.
    let end = date(2001, 1, 1);
    let mut rng = Rand::new(1);
    let mut data = Vec::new();
    for day in (date(1999, 1, 1)..end).step_by(MSEC_PER_DAY as usize) {
        let tr = time_range(day, day + MSEC_PER_DAY - 1);
        let (y, m, d) = civil(day);
        let mrs = generate_metric_rows(&mut rng, 10, &format!("metric_{y}_{m}_{d}"), tr);
        s.add_rows(&mrs, DEFAULT_PRECISION_BITS);
        data.push((day, tr, mrs));
    }
    s.debug_flush();

    // Advance time one partition at a time. Before each time advancement, check the query results for each day
    // between the original start and end time.
    //
    // This is to test how historical and future retentions affect the stored data over time.
    let mut now = clock::now_millis();
    let data_end = now + millis(180 * DAY) - MSEC_PER_DAY;
    while now < end {
        let data_start = now - millis(180 * DAY);
        for (day, tr, mrs) in &data {
            let is_stored = (data_start..=data_end).contains(day);
            check_rows(&s, *tr, if is_stored { mrs } else { &[] });
        }

        s.must_close();
        let (year, month, _) = civil(now);
        let next_month = date(year, month + 1, 1);
        clock.sleep_without_storage(Duration::from_millis((next_month - now) as u64));
        now = next_month;
        s = open(&dir, opts.clone());
    }
    s.must_close();
}

#[test]
fn storage_default_future_retention() {
    let _clock = Clock::new();
    let dir = tempfile::tempdir().unwrap();
    let s = open(&dir, OpenOptions::default());

    // Ingest samples for this and several days in the future. 10 samples per hour.
    let start = clock::now_millis();
    let mut rng = Rand::new(1);
    let mut data = Vec::new();
    for ts in (start..start + 10 * MSEC_PER_DAY).step_by(MSEC_PER_HOUR as usize) {
        let tr = time_range(ts, ts + MSEC_PER_HOUR - 1);
        let mrs = generate_metric_rows(&mut rng, 10, &format!("metric_{}", ts / MSEC_PER_HOUR), tr);
        s.add_rows(&mrs, DEFAULT_PRECISION_BITS);
        data.push((ts, tr, mrs));
    }
    s.debug_flush();

    let data_end = start + 2 * MSEC_PER_DAY - MSEC_PER_HOUR;
    for (ts, tr, mrs) in &data {
        check_rows(&s, *tr, if *ts <= data_end { mrs } else { &[] });
    }
    s.must_close();
}

#[test]
fn storage_partitions_outside_retention_are_removed() {
    let clock = Clock::new();
    let dir = tempfile::tempdir().unwrap();
    let open =
        |retention, future_retention| open(&dir, OpenOptions { retention, future_retention, ..OpenOptions::default() });
    // Checks that only partitions from the given range of months relative to 2000-01 exist.
    let check_partitions = |first: i64, last: i64| {
        for month in -4..=6 {
            let name = timestamp_to_partition_name(date(2000, 1 + month, 1));
            for kind in ["small", "big", "indexdb"] {
                let is_found = dir.path().join("data").join(kind).join(&name).exists();
                assert_eq!(is_found, (first..=last).contains(&month), "{kind}/{name}");
            }
        }
    };
    let s = open(80 * DAY, 180 * DAY);

    // Ingest samples with future timestamps that span the entire retention.
    // This should create the corresponding partitions.
    let now = clock::now_millis();
    let tr = time_range(now - millis(80 * DAY), now + millis(180 * DAY) - 1000);
    add_rows(&s, &generate_metric_rows(&mut Rand::new(1), 1000, "metric", tr));
    // 1999_10 .. 2000_06
    check_partitions(-3, 5);

    // Reopen storage with smaller future retention. Future partitions
    // outside the new future retention must be removed.
    s.must_close();
    let s = open(80 * DAY, 45 * DAY);
    // Wait for background task to remove future partitions.
    clock.sleep(&s, 2 * MINUTE);
    // 1999_10 .. 2000_02
    check_partitions(-3, 1);

    // Reopen storage with smaller retention. Historical partitions
    // outside the new retention must be removed.
    s.must_close();
    let s = open(45 * DAY, 45 * DAY);
    clock.sleep(&s, 2 * MINUTE);
    // 1999_11 .. 2000_02
    check_partitions(-2, 1);
    s.must_close();
}

#[test]
fn storage_deny_queries_outside_retention() {
    let _clock = Clock::new();
    let now = clock::now_millis();
    // Days relative to the current time.
    let tr = |min_day: i64, max_day: i64| time_range(now + min_day * MSEC_PER_DAY, now + max_day * MSEC_PER_DAY);
    let matches = tr(-30, 30);
    let contains = tr(-31, 31);
    let inside = tr(-29, 29);
    let overlaps_left = tr(-31, 29);
    let overlaps_right = tr(-29, 31);
    let outside_left = tr(-32, -31);
    let outside_right = tr(31, 32);
    let mr = metric_row("metric", &[], now, 123.0);

    let dir = tempfile::tempdir().unwrap();
    let opts = OpenOptions { retention: 30 * DAY, future_retention: 30 * DAY, ..OpenOptions::default() };
    let s = open(&dir, opts.clone());
    add_rows(&s, std::slice::from_ref(&mr));

    let tfss = name_filter(".*");
    // `want` is None if queries for data and metric names must fail.
    let check = |s: &Storage, tr, want: Option<&[&str]>, want_labels: &[&str]| {
        let rows = search_rows(s, tr, &tfss);
        let names = s.search_metric_names(NO_DEADLINE, &no_trace(), &tfss, tr, NO_LIMIT);
        match want {
            Some(want) => {
                assert_eq!(rows.unwrap(), if want.is_empty() { vec![] } else { vec![mr.clone()] }, "{tr}");
                assert_eq!(metric_groups(names.unwrap()), want, "{tr}");
            }
            None => {
                for err in [rows.unwrap_err(), names.unwrap_err()] {
                    let err = format!("{err:#}");
                    let want = "is outside the allowed -retentionPeriod=720h0m0s, -futureRetention=720h0m0s according to -denyQueriesOutsideRetention";
                    assert!(err.ends_with(&format!("the given time range {tr} {want}")), "{err}");
                }
            }
        }
        // The restriction does not apply to searching label names, label values,
        // tag value suffixes and graphite paths.
        let want_label_names: &[&str] = if want_labels.is_empty() { &[] } else { &["__name__"] };
        assert_eq!(search_label_names(s, &[], tr), want_label_names, "{tr}");
        assert_eq!(search_label_values(s, "__name__", &[], tr), want_labels, "{tr}");
        assert_eq!(search_tag_value_suffixes(s, "", tr), want_labels, "{tr}");
        assert_eq!(search_graphite_paths(s, "*", tr), want_labels, "{tr}");
    };
    let metric = &["metric"][..];
    for tr in [inside, matches, contains, overlaps_left, overlaps_right] {
        check(&s, tr, Some(metric), metric);
    }
    for tr in [outside_left, outside_right] {
        check(&s, tr, Some(&[]), &[]);
    }

    // Restart storage with the restriction on.
    s.must_close();
    let s = open(&dir, OpenOptions { deny_queries_outside_retention: true, ..opts });
    for tr in [inside, matches] {
        check(&s, tr, Some(metric), metric);
    }
    for tr in [contains, overlaps_left, overlaps_right] {
        check(&s, tr, None, metric);
    }
    for tr in [outside_left, outside_right] {
        check(&s, tr, None, &[]);
    }
    s.must_close();
}

#[test]
fn storage_add_rows_max_backfill_age() {
    let clock = Clock::new();
    let year = 365 * DAY;
    let msec = Duration::from_millis(1);
    let dir = tempfile::tempdir().unwrap();
    let check = |max_backfill_age, max_allowed_age| {
        let s = open(&dir, OpenOptions { retention: year, max_backfill_age, ..OpenOptions::default() });
        // The sample, which is 1ms older than the limit, is rejected, while the sample at the limit is accepted.
        for age in [max_allowed_age + msec, max_allowed_age] {
            add_rows(&s, &[metric_row("metric", &[], clock::now_millis() - millis(age), 123.0)]);
            assert_eq!(metrics(&s).too_small_timestamp_rows, 1);
        }
        s.must_close();
        // Names of parts are derived from the time of opening the storage, so it must not be opened
        // at the same nanosecond again.
        clock.sleep_without_storage(Duration::from_nanos(1));
    };
    // By default the limit must be the same as the retention.
    check(Duration::ZERO, year);
    // Go restarts with -1 here. A `Duration` can't be negative; zero means the same, as Go treats both as unset.
    check(Duration::ZERO, year);
    // The limit bigger than the retention must be the same as the retention.
    check(year + msec, year);
    // The limit is smaller than the retention.
    check(year - msec, year - msec);
}
