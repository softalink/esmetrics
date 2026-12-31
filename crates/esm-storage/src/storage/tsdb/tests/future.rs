use std::collections::BTreeSet;

use super::*;
use crate::storage::MetricRow;
use crate::storage::time::{MAX_UNIX_MILLI, TimeRange};

struct Data {
    mrs: Vec<MetricRow>,
    metric_names: BTreeSet<String>,
    label_names: BTreeSet<String>,
    label_values: BTreeSet<String>,
}

fn new_data(prefix: &str, tr: TimeRange) -> Data {
    const NUM_METRICS: usize = 1000;
    let names = |kind: &str| (0..NUM_METRICS).map(|i| format!("{kind}_{prefix}_{i:04}")).collect::<Vec<_>>();
    let (metric_names, mut label_names, label_values) = (names("metric"), names("label"), names("value"));
    let step = (tr.max_timestamp - tr.min_timestamp) / NUM_METRICS as i64;
    let new_row = |i: usize| {
        let tags = [(&label_names[i][..], "value"), ("label", &label_values[i])];
        metric_row(&metric_names[i], &tags, tr.min_timestamp + i as i64 * step, i as f64)
    };
    let mrs = (0..NUM_METRICS).map(new_row).collect();
    label_names.extend(["__name__".to_owned(), "label".to_owned()]);
    Data {
        mrs,
        metric_names: metric_names.into_iter().collect(),
        label_names: label_names.into_iter().collect(),
        label_values: label_values.into_iter().collect(),
    }
}

fn check(s: &Storage, tr: TimeRange, want: &Data) {
    let to_vec = |items: &BTreeSet<String>| items.iter().cloned().collect::<Vec<_>>();
    assert_eq!(search_metric_groups(s, ".*", tr), to_vec(&want.metric_names));
    assert_eq!(search_label_names(s, &[], tr), to_vec(&want.label_names));
    assert_eq!(search_label_values(s, "label", &[], tr), to_vec(&want.label_values));
    check_search_result(s, tr, &name_filter(".*"), &want.mrs).unwrap();
}

/// Samples with future timestamps can be ingested, searched, and deleted.
#[test]
fn storage_future_timestamps() {
    let opts = OpenOptions { future_retention: Duration::from_nanos(i64::MAX as u64), ..OpenOptions::default() };
    let f = |tr| {
        let mut want = new_data("batch1", tr);
        let dir = tempfile::tempdir().unwrap();
        let s = Storage::must_open(dir.path(), opts.clone());
        s.add_rows(&want.mrs, DEFAULT_PRECISION_BITS);
        s.debug_flush();
        check(&s, tr, &want);

        // Reopen storage.
        s.must_close();
        let s = Storage::must_open(dir.path(), opts.clone());
        check(&s, tr, &want);

        // Insert more data and force background merge tasks.
        let want2 = new_data("batch2", tr);
        s.add_rows(&want2.mrs, DEFAULT_PRECISION_BITS);
        s.debug_flush();
        s.force_merge_partitions("").unwrap();
        want.mrs.extend(want2.mrs);
        want.metric_names.extend(want2.metric_names);
        want.label_names.extend(want2.label_names);
        want.label_values.extend(want2.label_values);
        check(&s, tr, &want);

        // Delete all series.
        delete_series(&s, &name_filter(".*"));
        let nothing = Data {
            mrs: Vec::new(),
            metric_names: BTreeSet::new(),
            label_names: BTreeSet::new(),
            label_values: BTreeSet::new(),
        };
        check(&s, tr, &nothing);
        s.must_close();
    };

    let hour = 3600 * 1000;
    let now = esm_runtime::clock::now_millis();
    let (year, month, day) = civil(now);
    let next_hour = now / hour * hour + hour;
    // future-1h
    f(time_range(next_hour, next_hour + hour - 1));
    // future-1d
    f(time_range(date(year, month, day + 1) + hour, date(year, month, day + 2) + hour - 1));
    // future-1m
    f(time_range(date(year, month + 1, 1), date(year, month + 2, 1) - 1));
    // future-1y
    f(time_range(date(year + 1, 1, 1), date(year + 2, 1, 1) - 1));
    // future-10y
    f(time_range(date(year + 1, 1, 1), date(year + 11, 1, 1) - 1));
    // future-limit
    f(time_range(MAX_UNIX_MILLI - 24 * hour, MAX_UNIX_MILLI));
}
