use super::*;
use crate::storage::MetricRow;
use crate::storage::time::{MAX_UNIX_MILLI, TimeRange};

const FAR_FUTURE: Duration = Duration::from_nanos(i64::MAX as u64);

/// Calls `op` for various time ranges: 1h, 1d, 1m, etc.
pub(in crate::storage) fn for_various_time_ranges(op: impl Fn(&str, TimeRange) + Sync) {
    let hour = 3600 * 1000;
    let now = esm_runtime::clock::now_millis();
    let (year, month, day) = civil(now);
    let next_hour = now / hour * hour + hour;
    let ranges = [
        ("1h", time_range(date(2000, 1, 1), date(2000, 1, 1) + hour)),
        ("1d", days((2000, 1, 1), (2000, 1, 1))),
        ("1m", days((2000, 1, 1), (2000, 1, 31))),
        ("1y", days((2000, 1, 1), (2000, 12, 31))),
        ("future-1h", time_range(next_hour, next_hour + hour - 1)),
        ("future-1d", time_range(date(year, month, day + 1) + hour, date(year, month, day + 2) + hour - 1)),
        ("future-1m", time_range(date(year, month + 1, 1), date(year, month + 2, 1) - 1)),
        ("future-1y", time_range(date(year + 1, 1, 1), date(year + 2, 1, 1) - 1)),
        ("future-limit", time_range(MAX_UNIX_MILLI - 24 * hour, MAX_UNIX_MILLI)),
    ];
    for (name, tr) in ranges {
        op(name, tr);
    }
}

/// Adds `N` rows created by `new_row` for timestamps evenly spread over various time ranges, and calls `check`.
fn check_various_time_ranges(
    new_row: impl Fn(usize, i64) -> MetricRow + Sync,
    check: impl Fn(&Storage, &str, TimeRange) + Sync,
) {
    const N: i64 = 10000;
    for_various_time_ranges(|name, tr| {
        let step = (tr.max_timestamp - tr.min_timestamp) / N;
        let mrs: Vec<_> = (0..N).map(|i| new_row(i as usize, tr.min_timestamp + i * step)).collect();
        let dir = tempfile::tempdir().unwrap();
        let s = Storage::must_open(dir.path(), OpenOptions { future_retention: FAR_FUTURE, ..OpenOptions::default() });
        s.add_rows(&mrs, DEFAULT_PRECISION_BITS);
        s.debug_flush();
        check(&s, name, tr);
        s.must_close();
    });
}

fn names(prefix: &str) -> Vec<String> {
    sorted((0..10000).map(|i| format!("{prefix}{i}")).collect())
}

#[test]
fn storage_search_metric_names_various_time_ranges() {
    check_various_time_ranges(
        |i, timestamp| metric_row(&format!("metric_{i}"), &[], timestamp, i as f64),
        |s, name, tr| assert!(search_metric_groups(s, ".*", tr) == names("metric_"), "unexpected names for {name}"),
    );
}

#[test]
fn storage_search_label_names_various_time_ranges() {
    let mut want = names("label_");
    want.push("__name__".to_owned());
    let want = sorted(want);
    check_various_time_ranges(
        |i, timestamp| metric_row("metric", &[(&format!("label_{i}"), "value")], timestamp, i as f64),
        |s, name, tr| assert!(search_label_names(s, &[], tr) == want, "unexpected label names for {name}"),
    );
}

#[test]
fn storage_search_label_values_various_time_ranges() {
    check_various_time_ranges(
        |i, timestamp| metric_row("metric", &[("label", &format!("value_{i}"))], timestamp, i as f64),
        |s, name, tr| {
            let got = search_label_values(s, "label", &[], tr);
            assert!(got == names("value_"), "unexpected label values for {name}");
        },
    );
}

fn padded_names(prefix: &str) -> Vec<String> {
    (0..10000).map(|i| format!("{prefix}{i:04}")).collect()
}

#[test]
fn storage_search_tag_value_suffixes_various_time_ranges() {
    check_various_time_ranges(
        |i, timestamp| metric_row(&format!("prefix.metric{i:04}"), &[], timestamp, i as f64),
        |s, name, tr| {
            let got = search_tag_value_suffixes(s, "prefix.", tr);
            assert!(got == padded_names("metric"), "unexpected suffixes for {name}");
        },
    );
}

#[test]
fn storage_search_graphite_paths_various_time_ranges() {
    check_various_time_ranges(
        |i, timestamp| metric_row(&format!("prefix.metric{i:04}"), &[], timestamp, i as f64),
        |s, name, tr| {
            let got = search_graphite_paths(s, "*.*", tr);
            assert!(got == padded_names("prefix.metric"), "unexpected paths for {name}");
        },
    );
}
