//! Rows with invalid names.
use crate::storage::{MetricRow, OpenOptions, Sample, Storage};
use crate::testutil::*;

/// The bytes of a metric group mustn't be taken for the tenant if the labels are too short.
#[test]
fn rows_without_tenant_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let s = Storage::must_open(dir.path(), OpenOptions::default());
    let timestamp = date(2025, 3, 10);
    // The marshaled group looks like the tenant 4:1633837924 followed by an empty name.
    let sample = |metric_group| Sample { metric_group, timestamp, value: 1.0 };
    let mut invalid = 0;
    for labels in [&b""[..], &[0], &[0; 7]] {
        s.rows_inserter(64).add(labels, &[sample(b"abcd"), sample(b"cpu")]);
        invalid += 2;
        let row = MetricRow { metric_name_raw: labels.to_vec(), timestamp, value: 1.0 };
        s.add_rows(std::slice::from_ref(&row), 64);
        invalid += 1;
        let m = metrics(&s);
        assert_eq!((m.new_timeseries_created, m.invalid_raw_metric_names), (0, invalid), "{labels:?}");
        s.register_metric_names(&no_trace(), &[row]);
        invalid += 1;
        let m = metrics(&s);
        assert_eq!((m.new_timeseries_created, m.invalid_raw_metric_names), (0, invalid), "{labels:?}");
    }
    s.debug_flush();
    assert!(s.search_tenants(NO_DEADLINE, &no_trace(), time_range(0, i64::MAX)).unwrap().is_empty());
    s.must_close();
}
