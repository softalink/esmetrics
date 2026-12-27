use super::*;
use crate::storage::index_db::{TopHeapEntry, TsdbStatus};
use crate::storage::time::{GLOBAL_INDEX_DATE, MSEC_PER_DAY};
use crate::testutil::tenant;

fn entries(want: &[(&str, u64)]) -> Vec<TopHeapEntry> {
    want.iter().map(|&(name, count)| TopHeapEntry { name: name.as_bytes().to_vec(), count }).collect()
}

fn check_empty(status: &TsdbStatus) {
    assert_eq!((status.total_series, status.total_label_value_pairs), (0, 0));
    for entries in [
        &status.series_count_by_metric_name,
        &status.series_count_by_label_name,
        &status.series_count_by_focus_label_value,
        &status.series_count_by_label_value_pair,
        &status.label_value_count_by_label_name,
    ] {
        assert_eq!(entries, &[]);
    }
    assert!(status.series_query_stats_by_metric_name.is_empty());
}

#[test]
fn storage_get_tsdb_status() {
    const NUM_LABEL_NAMES: u64 = 50;
    const NUM_LABEL_VALUES: u64 = 30;
    const NUM_METRIC_NAMES: u64 = NUM_LABEL_NAMES * NUM_LABEL_VALUES;
    /// Greatest common divisor
    const NAME_VALUE_REPEATS: u64 = 10;
    const VALUES_PER_NAME: u64 = NUM_LABEL_VALUES / NAME_VALUE_REPEATS;

    let min_timestamp = date(2025, 1, 13);
    let day = (min_timestamp / MSEC_PER_DAY) as u64;
    let mut rng = Rand::new(1);
    let new_row = |i| {
        let label_name = format!("label_{:04}", i % NUM_LABEL_NAMES);
        let label_value = format!("value_{:04}", i % NUM_LABEL_VALUES);
        let timestamp = min_timestamp + rng.int63n(MSEC_PER_DAY - 1000);
        metric_row(&format!("metric_{i:04}"), &[(&label_name, &label_value)], timestamp, i as f64)
    };
    let mrs: Vec<_> = (0..NUM_METRIC_NAMES).map(new_row).collect();
    let dir = tempfile::tempdir().unwrap();
    let s = open(dir.path());
    s.add_rows(&mrs, DEFAULT_PRECISION_BITS);
    s.debug_flush();
    let status = |date, focus_label: &str| {
        s.get_tsdb_status(NO_DEADLINE, &no_trace(), tenant(), &[], date, focus_label.as_bytes(), 6, NO_LIMIT).unwrap()
    };

    // Check the date on which there is no data.
    check_empty(&status(day - 1, ""));
    // With partition index we can no longer support zero date to report stats for the entire retention period.
    // Expect empty status.
    check_empty(&status(GLOBAL_INDEX_DATE, ""));

    // Check the date on which there is data.
    let got = status(day, "label_0000");
    assert_eq!(got.total_series, NUM_METRIC_NAMES);
    assert_eq!(got.total_label_value_pairs, NUM_METRIC_NAMES + NUM_LABEL_NAMES * NUM_LABEL_VALUES);
    assert_eq!(
        got.series_count_by_metric_name,
        entries(&[
            ("metric_0000", 1),
            ("metric_0001", 1),
            ("metric_0002", 1),
            ("metric_0003", 1),
            ("metric_0004", 1),
            ("metric_0005", 1)
        ])
    );
    let by_label_name = |count| {
        entries(&[
            ("__name__", NUM_METRIC_NAMES),
            ("label_0000", count),
            ("label_0001", count),
            ("label_0002", count),
            ("label_0003", count),
            ("label_0004", count),
        ])
    };
    assert_eq!(got.series_count_by_label_name, by_label_name(NUM_LABEL_VALUES));
    assert_eq!(
        got.series_count_by_focus_label_value,
        entries(&[
            ("value_0000", NAME_VALUE_REPEATS),
            ("value_0010", NAME_VALUE_REPEATS),
            ("value_0020", NAME_VALUE_REPEATS)
        ])
    );
    assert_eq!(
        got.series_count_by_label_value_pair,
        entries(&[
            ("label_0000=value_0000", NAME_VALUE_REPEATS),
            ("label_0000=value_0010", NAME_VALUE_REPEATS),
            ("label_0000=value_0020", NAME_VALUE_REPEATS),
            ("label_0001=value_0001", NAME_VALUE_REPEATS),
            ("label_0001=value_0011", NAME_VALUE_REPEATS),
            ("label_0001=value_0021", NAME_VALUE_REPEATS)
        ])
    );
    assert_eq!(got.label_value_count_by_label_name, by_label_name(VALUES_PER_NAME));
    assert!(got.series_query_stats_by_metric_name.is_empty());
    s.must_close();
}
