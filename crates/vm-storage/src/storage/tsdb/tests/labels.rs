use super::*;
use crate::storage::MetricRow;
use crate::storage::time::MSEC_PER_DAY;
use crate::testutil::tenant;

#[test]
fn storage_search_metric_names_too_many_timeseries() {
    const NUM_DAYS: i64 = 100;
    const NUM_ROWS: usize = 10;
    let mut rng = Rand::new(1);
    // In Go the last argument of time.Date is in nanoseconds, so days end at 23:59:59.000.
    let day_trs: Vec<_> =
        (0..NUM_DAYS).map(|i| time_range(date(2000, 1, i + 1), date(2000, 1, i + 2) - 1000)).collect();
    let mut mrs: Vec<MetricRow> = Vec::new();
    for (i, &tr) in day_trs.iter().enumerate() {
        for prefix in ["metric1", "metric2"] {
            mrs.extend(generate_metric_rows(&mut rng, NUM_ROWS, &format!("{prefix}_{i}"), tr));
        }
    }

    let f = |path: &str, filters: &[&str], last_day: usize, max_metrics: usize, want: Option<usize>| {
        let dir = tempfile::tempdir().unwrap();
        let s = open(dir.path());
        s.add_rows(&mrs, DEFAULT_PRECISION_BITS);
        s.debug_flush();
        let tfss: Vec<_> = filters.iter().flat_map(|filter| name_filter(&format!("{filter}.*"))).collect();
        let tr = time_range(day_trs[0].min_timestamp, day_trs[last_day].max_timestamp);
        let names = s.search_metric_names(NO_DEADLINE, &no_trace(), &tfss, tr, max_metrics);
        assert_eq!(names.ok().map(|names| names.len()), want, "{path}");
        s.must_close();
    };

    // The search must succeed if the limit is equal to the number of series matching the filters within the time range,
    // and it must fail if the limit is smaller.
    let (one, two) = (&["metric1"][..], &["metric1", "metric2"][..]);
    f("OneDay/OneTagFilter/MaxMetricsNotExeeded", one, 0, NUM_ROWS, Some(NUM_ROWS));
    f("OneDay/OneTagFilter/MaxMetricsExeeded", one, 0, NUM_ROWS - 1, None);
    f("OneDay/TwoTagFilters/MaxMetricsNotExeeded", two, 0, NUM_ROWS * 2, Some(NUM_ROWS * 2));
    f("OneDay/TwoTagFilters/MaxMetricsExeeded", two, 0, NUM_ROWS * 2 - 1, None);
    f("TwoDays/OneTagFilter/MaxMetricsNotExeeded", one, 1, NUM_ROWS * 2, Some(NUM_ROWS * 2));
    f("TwoDays/OneTagFilter/MaxMetricsExeeded", one, 1, NUM_ROWS * 2 - 1, None);
    f("TwoDays/TwoTagFilters/MaxMetricsNotExeeded", two, 1, NUM_ROWS * 4, Some(NUM_ROWS * 4));
    f("TwoDays/TwoTagFilters/MaxMetricsExeeded", two, 1, NUM_ROWS * 4 - 1, None);
    f("40Days/OneTagFilter/MaxMetricsNotExeeded", one, 40, NUM_ROWS * 41, Some(NUM_ROWS * 41));
    f("40Days/OneTagFilter/MaxMetricsNotExeeded", one, 41, NUM_ROWS * 42, Some(NUM_ROWS * 42));
}

#[test]
fn storage_search_label_values_single_filter_on_label_name() {
    const N: usize = 1000;
    let tr = days((2024, 1, 15), (2024, 12, 15));
    let step = (tr.max_timestamp - tr.min_timestamp) / N as i64;
    let names: Vec<_> = (0..N).map(|i| format!("metric_{i:03}")).collect();
    let values: Vec<_> = (0..N).map(|i| format!("value_{i:03}")).collect();
    let new_row =
        |i: usize| metric_row(&names[i], &[("label", &values[i])], tr.min_timestamp + i as i64 * step, i as f64);
    let mrs: Vec<_> = (0..N).map(new_row).collect();
    let dir = tempfile::tempdir().unwrap();
    let s = open(dir.path());
    s.add_rows(&mrs, DEFAULT_PRECISION_BITS);
    s.debug_flush();

    let f = |label: &str, key: &str, re: &str, want: &[String]| {
        let tfss = [tag_filters(&[(key, re, false, true)])];
        let got = s
            .search_label_values(NO_DEADLINE, &no_trace(), tenant(), label.as_bytes(), &tfss, tr, N + 1, N + 1)
            .unwrap();
        assert_eq!(sorted_strings(got), want, "label={label:?}, key={key:?}, re={re:?}");
    };
    f("", "", "metric_.*", &names);
    f("__name__", "", "metric_.*", &names);
    f("label", "label", "value_.*", &values);

    let every_10th = |items: &[String]| items.iter().step_by(10).cloned().collect::<Vec<_>>();
    f("", "", "metric_[0-9]{2}0", &every_10th(&names));
    f("__name__", "", "metric_[0-9]{2}0", &every_10th(&names));
    f("label", "label", "value_[0-9]{2}0", &every_10th(&values));
    s.must_close();
}

#[test]
fn storage_search_label_values_empty_values_are_not_returned() {
    let tr = days((2024, 1, 1), (2024, 12, 31));
    let mut rng = Rand::new(1);
    let values: Vec<_> = (0..1000).map(|i| format!("value_{i:03}")).collect();
    let new_row = |(i, value): (usize, &String)| {
        let tags = [("label_with_empty_value", ""), ("label_with_non_empty_value", &value[..])];
        let timestamp = tr.min_timestamp + rng.int63n(tr.max_timestamp - tr.min_timestamp);
        metric_row(&format!("metric_{i:03}"), &tags, timestamp, i as f64)
    };
    let mrs: Vec<_> = values.iter().enumerate().map(new_row).collect();
    let dir = tempfile::tempdir().unwrap();
    let s = open(dir.path());
    s.add_rows(&mrs, DEFAULT_PRECISION_BITS);
    s.debug_flush();
    // First, ensure that non-empty label values are returned.
    assert_eq!(search_label_values(&s, "label_with_non_empty_value", &[], tr), values);
    // Now verify that empty label values are not returned.
    assert_eq!(search_label_values(&s, "label_with_empty_value", &[], tr), [""; 0]);
    s.must_close();
}

#[test]
fn storage_get_series_count() {
    const NUM_DAYS: i64 = 20;
    const NUM_METRICS: u64 = 100;
    // Inserts the same metrics for each day of the given months of 2024 and then gets the series count.
    let f = |months: &[i64], want: u64| {
        let mut rng = Rand::new(1);
        let dir = tempfile::tempdir().unwrap();
        let s = open(dir.path());
        for &month in months {
            for day in 1..=NUM_DAYS {
                let new_row = |i| {
                    let timestamp = date(2024, month, day) + rng.int63n(MSEC_PER_DAY - 1);
                    metric_row(&format!("metric_{i}"), &[], timestamp, i as f64)
                };
                s.add_rows(&(0..NUM_METRICS).map(new_row).collect::<Vec<_>>(), DEFAULT_PRECISION_BITS);
            }
        }
        s.debug_flush();
        assert_eq!(s.get_series_count(NO_DEADLINE, tenant()).unwrap(), want);
        s.must_close();
    };
    let per_month = NUM_METRICS * NUM_DAYS as u64;
    // no index inflation since the metrics are inserted only to one index
    f(&[1], per_month);
    // index inflation since the same metrics are inserted into multiple partitions.
    f(&[1, 2], per_month * 2);
    f(&[1, 2, 3, 4], per_month * 4);
}

#[test]
fn storage_search_tag_value_suffixes_max_tag_value_suffixes() {
    const NUM_METRICS: usize = 1000;
    let tr = days((2024, 1, 1), (2024, 1, 31));
    let dir = tempfile::tempdir().unwrap();
    let s = open(dir.path());
    s.add_rows(&generate_metric_rows(&mut Rand::new(1), NUM_METRICS, "metric.", tr), DEFAULT_PRECISION_BITS);
    s.debug_flush();
    let count = |max_suffixes| {
        s.search_tag_value_suffixes(NO_DEADLINE, &no_trace(), tenant(), tr, b"", b"metric.", b'.', max_suffixes)
            .unwrap()
            .len()
    };
    // First, check that all the suffixes are returned if the limit is higher than their number.
    assert_eq!(count(NUM_METRICS + 1), NUM_METRICS);
    // If the limit is smaller, then the result must contain exactly that many suffixes.
    assert_eq!(count(NUM_METRICS / 10), NUM_METRICS / 10);
    s.must_close();
}
