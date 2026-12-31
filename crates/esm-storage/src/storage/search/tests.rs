use std::time::Duration;

use esm_encoding::decimal::STALE_NAN;
use esm_testutil::with_go_timeout;
use esm_util::regexutil;

use super::*;
use crate::storage::metric_name::{MetricName, marshal_metric_name_raw};
use crate::storage::tsdb::tests::for_various_time_ranges;
use crate::storage::{MetricRow, OpenOptions};
use crate::testutil::*;

fn open(dir: &tempfile::TempDir) -> Arc<Storage> {
    Storage::must_open(dir.path(), OpenOptions::default())
}

/// The rows belong to tenants with account ids `0..accounts_count`.
fn check_search(s: &Storage, tr: TimeRange, mrs: &[MetricRow], accounts_count: u32) {
    for i in 0..10 {
        // Prepare filters for search.
        let metric_group_re = format!(r"metric_\d*{i}{i}");
        let tenant = tenant_with_ids(i % accounts_count, 0);
        let tfss = [tenant_tag_filters(
            tenant,
            &[
                ("", &metric_group_re, false, true),
                ("job", "nonexisting-service", true, false),
                ("instance", ".*", false, true),
            ],
        )];

        // Build expected rows.
        let re = regexutil::compile(&format!("^{metric_group_re}$")).unwrap();
        let mut mn = MetricName::default();
        let mut is_expected = |mr: &&MetricRow| {
            mn.unmarshal_raw(&mr.metric_name_raw).unwrap();
            mn.tenant == tenant && tr.contains(mr.timestamp) && re.is_match(&mn.metric_group)
        };
        let expected: Vec<_> = mrs.iter().filter(&mut is_expected).cloned().collect();
        check_search_result(s, tr, &tfss, &expected).unwrap_or_else(|e| panic!("{metric_group_re} on {tr}: {e:#}"));
    }
}

#[test]
fn search() {
    const ROWS_COUNT: i64 = 20_000;
    const ROWS_PER_BLOCK: usize = 1000;
    const METRIC_GROUPS_COUNT: i64 = ROWS_COUNT / 5;
    const ACCOUNTS_COUNT: u32 = 2;
    let dir = tempfile::tempdir().unwrap();
    let st = open(&dir);
    let mut start_timestamp = clock::now_millis();
    start_timestamp -= start_timestamp % (1000 * 60 * 30);
    let tags = [("job", "super-service"), ("instance", "8.8.8.8:1234")];
    let mrs: Vec<_> = (0..ROWS_COUNT)
        .map(|i| {
            let tenant = tenant_with_ids(i as u32 % ACCOUNTS_COUNT, 0);
            let group = format!("metric_{}", i % METRIC_GROUPS_COUNT);
            tenant_metric_row(tenant, &group, &tags, start_timestamp + i, i as f64)
        })
        .collect();
    // Add rows to storage.
    mrs.chunks(ROWS_PER_BLOCK).for_each(|mrs| st.add_rows(mrs, DEFAULT_PRECISION_BITS));
    st.debug_flush();
    let end_timestamp = mrs[mrs.len() - 1].timestamp;

    // Run search.
    let tr = time_range(start_timestamp + ROWS_COUNT / 3, end_timestamp - ROWS_COUNT / 3);
    // serial
    check_search(&st, tr, &mrs, ACCOUNTS_COUNT);
    // concurrent
    with_go_timeout(Duration::from_secs(10), || {
        std::thread::scope(|s| {
            (0..3).for_each(|_| _ = s.spawn(|| check_search(&st, tr, &mrs, ACCOUNTS_COUNT)));
        });
    });
    st.must_close();
}

#[test]
fn search_stale_markers_with_large_values() {
    let dir = tempfile::tempdir().unwrap();
    let s = open(&dir);
    let mut metric_name_raw = Vec::new();
    marshal_metric_name_raw(&mut metric_name_raw, tenant(), [(&b"__name__"[..], &b"gauge"[..])]);
    let mut timestamp = clock::now_millis() - 3600 * 1000;
    let mut want = Vec::new();
    // Every batch is flushed into a separate part, so stale-only blocks
    // are merged with blocks containing large values on the forced merge.
    let batches: [&[f64]; 5] = [
        &[-6669038595.0, 6669038595.0],
        &[STALE_NAN, STALE_NAN],
        &[-6669038595.0, STALE_NAN, 0.001],
        &[STALE_NAN],
        &[-6669038595.0],
    ];
    for values in batches {
        let mrs: Vec<_> = values
            .iter()
            .map(|&value| {
                timestamp += 1000;
                MetricRow { metric_name_raw: metric_name_raw.clone(), timestamp, value }
            })
            .collect();
        s.add_rows(&mrs, 64);
        s.debug_flush();
        want.extend(mrs);
    }

    let tr = time_range(want[0].timestamp, want[want.len() - 1].timestamp);
    let check_values = || {
        let got = search_rows(&s, tr, &[tag_filters(&[("", "gauge", false, false)])]).unwrap();
        let bits = |mrs: &[MetricRow]| mrs.iter().map(|mr| (mr.timestamp, mr.value.to_bits())).collect::<Vec<_>>();
        assert_eq!(bits(&got), bits(&want));
    };
    check_values();
    s.force_merge_partitions("").unwrap();
    check_values();
    s.must_close();
}

#[test]
fn search_various_time_ranges() {
    const NUM_METRICS: i64 = 10000;
    for_various_time_ranges(|_, tr| {
        let step = (tr.max_timestamp - tr.min_timestamp) / NUM_METRICS;
        let tenant = tenant_with_ids(0, 0);
        let new_row = |i| tenant_metric_row(tenant, &format!("metric_{i}"), &[], tr.min_timestamp + i * step, i as f64);
        let mrs: Vec<_> = (0..NUM_METRICS).map(new_row).collect();
        let dir = tempfile::tempdir().unwrap();
        let future_retention = std::time::Duration::from_nanos(i64::MAX as u64);
        let s = Storage::must_open(dir.path(), OpenOptions { future_retention, ..OpenOptions::default() });
        s.add_rows(&mrs, DEFAULT_PRECISION_BITS);
        s.debug_flush();
        check_search(&s, tr, &mrs, 1);
        s.must_close();
    });
}

/// Concurrent threads must be able to read their own writes.
///
/// This test focuses on reading the data. For reading the index see
/// `storage_add_flush_search_metric_names_concurrently` in tests for the storage.
#[test]
fn storage_add_flush_search_data_concurrently() {
    const NUM_METRICS: i64 = 100;
    let dir = tempfile::tempdir().unwrap();
    let s = open(&dir);
    let check = |worker_id: usize, tr: TimeRange| {
        let step = (tr.max_timestamp - tr.min_timestamp) / NUM_METRICS;
        let new_row =
            |i| metric_row(&format!("metric_{worker_id:04}_{i:04}"), &[], tr.min_timestamp + i * step, i as f64);
        let mrs: Vec<_> = (0..NUM_METRICS).map(new_row).collect();
        s.add_rows(&mrs, DEFAULT_PRECISION_BITS);
        s.debug_flush();
        check_search_result(&s, tr, &name_filter(&format!("metric_{worker_id:04}.*")), &mrs)
            .unwrap_or_else(|e| panic!("worker {worker_id} failed on tr={tr}: {e:#}"));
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

#[test]
fn errors_contain_filters_and_time_range() {
    let dir = tempfile::tempdir().unwrap();
    let s = open(&dir);
    let tr = days((2025, 1, 1), (2025, 1, 1));
    s.add_rows(&generate_metric_rows(&mut crate::go_rand::Rand::new(1), 10, "m", tr), 64);
    s.debug_flush();
    let tfss = [tag_filters(&[("job", "webservice", false, false)])];
    let prefix = format!("error when searching for tagFilters=[{}] ", tfss[0])
        + r#"on the time range [2025-01-01T00:00:00Z..2025-01-01T23:59:59.999Z]: "#;

    // Too many series.
    let err = Search::new(NO_DEADLINE, &no_trace(), &s, &tfss, tr, 9).err().unwrap();
    assert!(format!("{err:#}").starts_with(&prefix), "{err:#}");

    // Canceled search. The error is permanent.
    let mut search = Search::new(NO_DEADLINE, &no_trace(), &s, &tfss, tr, 10).unwrap();
    assert_eq!(search.series_count(), 10);
    let err = search.next_metric_block(&|| anyhow::bail!("context canceled")).unwrap_err();
    assert_eq!(format!("{err:#}"), format!("{prefix}context canceled"));
    assert_eq!(format!("{:#}", search.next_metric_block(NO_DEADLINE).unwrap_err()), format!("{err:#}"));
    drop(search);
    s.must_close();
}
