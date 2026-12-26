use std::path::Path;

use super::*;

/// Metric name, requests count, last request timestamp.
type Record = (&'static str, u64, u64);

fn records(records: &[Record]) -> Vec<StatRecord> {
    let mut result = StatsResult::default();
    result.records.extend(records.iter().map(|&(name, requests_count, last_request_ts)| StatRecord {
        metric_name: name.as_bytes().to_vec(),
        requests_count,
        last_request_ts,
    }));
    result.sort_by_metric_name();
    result.records
}

fn load(path: &Path, max_size_bytes: u64) -> Tracker {
    Tracker::load_from(path, max_size_bytes).unwrap()
}

/// 'i' registers an ingest request, 'r' - a query request.
fn apply(mt: &Tracker, account_id: u32, project_id: u32, op: char, metric_name: &str) {
    match op {
        'i' => mt.register_ingest_request(account_id, project_id, metric_name.as_bytes()),
        _ => mt.register_query_request(account_id, project_id, metric_name.as_bytes()),
    }
}

#[test]
fn metrics_tracker() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache").join("tracker");
    let ops = [
        (1, 1, 'i', "metric_1"),
        (1, 1, 'i', "metric_1"),
        (1, 1, 'r', "metric_1"),
        (1, 1, 'i', "metric_2"),
        (1, 1, 'r', "metric_2"),
        (1, 1, 'r', "metric_2"),
        (15, 15, 'i', "metric_1"),
        (15, 15, 'i', "metric_2"),
        (15, 15, 'i', "metric_3"),
        (15, 15, 'r', "metric_3"),
        (15, 15, 'r', "metric_2"),
    ];
    let f = |tenant: Option<Tenant>, match_pattern: &str, expected: &[Record]| {
        let check = |mt: &Tracker| {
            let mut got = match tenant {
                Some((account_id, project_id)) => {
                    mt.get_stats_for_tenant(account_id, project_id, 100, None, match_pattern)
                }
                None => mt.get_stats(100, None, match_pattern),
            };
            got.deduplicate_merge_records();
            assert_eq!((got.total_records, got.records), (5, records(expected)));
        };
        let mt = load(&path, 100_000);
        mt.test_ts.store(1, Relaxed);
        for (account_id, project_id, op, metric_name) in ops {
            apply(&mt, account_id, project_id, op, metric_name);
        }
        check(&mt);
        mt.must_save(&mt.store.read());
        check(&load(&path, 100_000));
        let mut is_called = false;
        mt.reset(|| is_called = true);
        assert!(is_called && mt.is_empty());
    };

    // query empty tenant
    f(Some((0, 0)), "", &[]);
    // query single tenant
    f(Some((1, 1)), "", &[("metric_1", 1, 1), ("metric_2", 2, 1)]);
    // query all tenants
    f(None, "", &[("metric_1", 1, 1), ("metric_2", 3, 1), ("metric_3", 1, 1)]);
    // test regex pattern
    f(None, "_1$", &[("metric_1", 1, 1)]);
    // test multiple match pattern
    f(None, "metric_1|metric_2|metric_3", &[("metric_1", 1, 1), ("metric_2", 3, 1), ("metric_3", 1, 1)]);
}

#[test]
fn metrics_tracker_concurrent() {
    const CONCURRENCY: u64 = 3;
    let f = |ops: &[(char, &str)], le: u64, expected: &[Record]| {
        let dir = tempfile::tempdir().unwrap();
        let mt = load(&dir.path().join("tracker"), 1024);
        mt.test_ts.store(1, Relaxed);
        let run = || ops.iter().for_each(|(op, metric_name)| apply(&mt, 0, 0, *op, metric_name));
        run();
        std::thread::scope(|s| {
            for _ in 0..CONCURRENCY {
                s.spawn(run);
            }
        });
        assert_eq!(mt.get_stats(100, Some(le), "").records, records(expected));
    };
    f(&[('i', "metric_1"), ('r', "metric_2"), ('r', "metric_1"), ('i', "metric_3")], 0, &[("metric_3", 0, 0)]);
    f(
        &[
            ('i', "metric_1"),
            ('i', "metric_2"),
            ('r', "metric_2"),
            ('r', "metric_2"),
            ('r', "metric_1"),
            ('i', "metric_3"),
        ],
        10,
        &[("metric_1", 1 + CONCURRENCY, 1), ("metric_2", 2 + 2 * CONCURRENCY, 1), ("metric_3", 0, 0)],
    );
}

#[test]
fn metrics_tracker_max_size() {
    let dir = tempfile::tempdir().unwrap();
    let mt = load(&dir.path().join("tracker"), STORE_OVERHEAD + 10 * 2);
    mt.test_ts.store(1, Relaxed);
    for (op, metric_name) in [
        ('i', "metric_1"),
        ('r', "metric_2"),
        ('r', "metric_1"),
        ('i', "metric_2"),
        ('i', "metric_3"),
        ('i', "metric_4"),
        ('r', "metric_1"),
        ('r', "metric_2"),
        ('r', "metric_2"),
        ('r', "metric_2"),
    ] {
        apply(&mt, 0, 0, op, metric_name);
    }
    assert_eq!(mt.get_stats(100, None, "").records, records(&[("metric_1", 2, 1), ("metric_2", 3, 1)]));
    assert_eq!(mt.get_stat_records_for_names(0, 0, &["foo", "metric_2"]), records(&[("metric_2", 3, 1)]));
}

#[test]
fn deduplicate_records() {
    let f = |data_set: &[Record], expected: &[Record]| {
        let mut result = StatsResult { records: records(data_set), ..StatsResult::default() };
        result.deduplicate_merge_records();
        assert_eq!(result.records, records(expected));
    };
    // single record
    f(&[("mn1", 10, 1)], &[("mn1", 10, 1)]);
    // no duplicates
    f(
        &[("mn1", 10, 1), ("mn2", 12, 2), ("mn3", 13, 3), ("mn4", 15, 4)],
        &[("mn1", 10, 1), ("mn2", 12, 2), ("mn3", 13, 3), ("mn4", 15, 4)],
    );
    // 2 duplicates
    f(&[("mn1", 10, 1), ("mn1", 10, 1)], &[("mn1", 20, 1)]);
    // duplicates on start
    f(
        &[("mn1", 10, 1), ("mn1", 10, 1), ("mn2", 12, 2), ("mn3", 13, 3), ("mn4", 15, 4)],
        &[("mn1", 20, 1), ("mn2", 12, 2), ("mn3", 13, 3), ("mn4", 15, 4)],
    );
    // duplicates on end
    f(
        &[("mn1", 10, 1), ("mn2", 12, 2), ("mn3", 13, 3), ("mn4", 15, 4), ("mn4", 15, 4)],
        &[("mn1", 10, 1), ("mn2", 12, 2), ("mn3", 13, 3), ("mn4", 30, 4)],
    );
    // duplicates start end
    f(
        &[("mn1", 10, 1), ("mn1", 10, 1), ("mn2", 12, 2), ("mn3", 13, 3), ("mn4", 15, 4), ("mn4", 15, 4)],
        &[("mn1", 20, 1), ("mn2", 12, 2), ("mn3", 13, 3), ("mn4", 30, 4)],
    );
    // duplicates mixed
    f(
        &[
            ("mn1", 10, 1),
            ("mn1", 10, 1),
            ("mn2", 12, 2),
            ("mn3", 10, 2),
            ("mn3", 10, 3),
            ("mn3", 10, 3),
            ("mn4", 15, 4),
            ("mn4", 15, 4),
            ("mn5", 15, 4),
        ],
        &[("mn1", 20, 1), ("mn2", 12, 2), ("mn3", 30, 3), ("mn4", 30, 4), ("mn5", 15, 4)],
    );
}

#[test]
fn stats_result_merge() {
    let f = |left: &[Record], right: &[Record], expected: &[Record]| {
        let mut left = StatsResult { records: records(left), ..StatsResult::default() };
        left.merge(&StatsResult { records: records(right), ..StatsResult::default() });
        assert_eq!(left.records, records(expected));
    };
    // empty src
    f(&[("mn1", 10, 2)], &[], &[("mn1", 10, 2)]);
    // empty dst
    f(&[], &[("mn1", 10, 2)], &[("mn1", 10, 2)]);
    // all duplicates
    f(
        &[("mn1", 10, 2), ("mn2", 20, 2), ("mn3", 30, 2)],
        &[("mn1", 10, 2), ("mn2", 20, 2), ("mn3", 30, 2)],
        &[("mn1", 20, 2), ("mn2", 40, 2), ("mn3", 60, 2)],
    );
    // no duplicates
    f(
        &[("mn1", 10, 2), ("mn2", 20, 2), ("mn3", 30, 2)],
        &[("mn4", 10, 2), ("mn5", 20, 2), ("mn6", 30, 2)],
        &[("mn1", 10, 2), ("mn2", 20, 2), ("mn3", 30, 2), ("mn4", 10, 2), ("mn5", 20, 2), ("mn6", 30, 2)],
    );
    // mixed
    f(
        &[("mn1", 10, 2), ("mn3", 30, 2), ("mn4", 10, 2), ("mn5", 20, 2)],
        &[("mn1", 10, 2), ("mn2", 20, 2), ("mn5", 20, 2), ("mn6", 30, 2)],
        &[("mn1", 20, 2), ("mn2", 20, 2), ("mn3", 30, 2), ("mn4", 10, 2), ("mn5", 40, 2), ("mn6", 30, 2)],
    );
    // mixed
    f(
        &[("mn1", 10, 2), ("mn3", 30, 2), ("mn4", 10, 2), ("mn5", 20, 1), ("mn6", 30, 2)],
        &[("mn1", 10, 2), ("mn2", 20, 2), ("mn5", 20, 2)],
        &[("mn1", 20, 2), ("mn2", 20, 2), ("mn3", 30, 2), ("mn4", 10, 2), ("mn5", 40, 2), ("mn6", 30, 2)],
    );
}

/// The file written by Go v1.159.0 for a single record.
#[test]
fn json_format_is_the_same_as_in_go() {
    let dir = tempfile::tempdir().unwrap();
    let mt = load(&dir.path().join("tracker"), 1000);
    mt.creation_ts.store(123, Relaxed);
    mt.test_ts.store(456, Relaxed);
    mt.register_ingest_request(1, 2, b"foo");
    mt.register_query_request(1, 2, b"foo");
    let data = mt.marshal(&mt.store.read()).unwrap();
    let mut json = String::new();
    GzDecoder::new(&data[..]).read_to_string(&mut json).unwrap();
    let record = r#"{"AccountID":1,"ProjectID":2,"MetricName":"foo","RequestsCount":1,"LastRequestTs":456}"#;
    assert_eq!(json, format!("1000\n123\n{record}\n"));

    std::fs::write(dir.path().join("broken"), "foobar").unwrap();
    assert!(Tracker::load_from(&dir.path().join("broken"), 1000).is_err());
    assert!(Tracker::must_load_from(&dir.path().join("broken"), 1000).is_empty());
}
