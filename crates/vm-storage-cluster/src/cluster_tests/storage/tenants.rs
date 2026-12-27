//! Search for tenants.
use crate::go_rand::Rand;
use crate::storage::time::{MSEC_PER_DAY, TimeRange};
use crate::storage::{MetricRow, OpenOptions, Storage};
use crate::testutil::*;

/// Returns tenants in the format of Go.
fn search(s: &Storage, tr: TimeRange) -> Vec<String> {
    let tenants = s.search_tenants(NO_DEADLINE, &no_trace(), tr).unwrap();
    sorted(tenants.iter().map(|t| format!("{}:{}", t.account_id, t.project_id)).collect())
}

#[test]
fn storage_search_tenants_on_date() {
    // 2026_01_01_00_00 in the time zone of the author of the Go test.
    const BASE_DATE: i64 = 1_767_222_000_000;
    let dir = tempfile::tempdir().unwrap();
    let s = Storage::must_open(dir.path(), OpenOptions::default());
    let mut rng = Rand::new(1);
    let day = |n: i64| BASE_DATE + n * MSEC_PER_DAY;
    let mut add_rows = |account_id, project_id, tr: TimeRange| {
        let tenant = tenant_with_ids(account_id, project_id);
        let tags = [("job", "webservice"), ("instance", "1.2.3.4")];
        let (start, end) = tr.date_range();
        let mrs: Vec<MetricRow> = (start..=end)
            .map(|date| {
                let value = rng.norm_float64() * 1e6;
                tenant_metric_row(tenant, "test_metric", &tags, date as i64 * MSEC_PER_DAY, value)
            })
            .collect();
        s.add_rows(&mrs, DEFAULT_PRECISION_BITS);
    };
    let tr1 = time_range(day(0), day(0));
    let tr2 = time_range(day(1), day(1));
    let tr3 = time_range(day(2), day(2));
    let tr13 = time_range(day(0), day(2));
    let tr56 = time_range(day(5), day(6));
    let tr57 = time_range(day(5), day(7));
    let tr7 = time_range(day(7), day(7));

    add_rows(1, 10, tr1);
    add_rows(2, 20, tr1);

    add_rows(1, 11, tr2);
    add_rows(3, 30, tr2);

    add_rows(2, 21, tr3);

    // special case for multi date ingestion
    // date5 - 500:100,1000:5
    // date6 - 500:100,1000:5
    // date7 - 1:0,1000:5
    add_rows(500, 100, tr56);
    add_rows(1000, 5, tr57);
    add_rows(1, 0, tr7);

    s.debug_flush();
    // single date with multiple tenants
    assert_eq!(search(&s, tr1), ["1:10", "2:20"]);
    // single date with single tenant
    assert_eq!(search(&s, tr3), ["2:21"]);
    // single date with different tenant ingestion ranges
    assert_eq!(search(&s, tr7), ["1000:5", "1:0"]);
    // empty result
    assert_eq!(search(&s, time_range(day(10), day(11))), [""; 0]);
    // multi date time range
    assert_eq!(search(&s, tr13), ["1:10", "1:11", "2:20", "2:21", "3:30"]);
    // global index time range
    assert_eq!(
        search(&s, time_range(BASE_DATE, i64::MAX)),
        ["1000:5", "1:0", "1:10", "1:11", "2:20", "2:21", "3:30", "500:100"]
    );
    s.must_close();
}

/// The search seeks over tenants, so check the borders of ids. The global index has another prefix without dates.
#[test]
fn tenants_with_extreme_ids_are_found() {
    const MAX: u32 = u32::MAX;
    for disable_per_day_index in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let s = Storage::must_open(dir.path(), OpenOptions { disable_per_day_index, ..OpenOptions::default() });
        let timestamp = date(2025, 1, 10);
        let tr = time_range(timestamp, timestamp);
        assert_eq!(search(&s, tr), [""; 0]);
        for (account_id, project_id) in [(0, 0), (0, MAX), (1, 0), (MAX, 0), (MAX, MAX)] {
            let tenant = tenant_with_ids(account_id, project_id);
            // The entries of the neighbouring days must be skipped.
            for day in -1..=1 {
                s.add_rows(&[tenant_metric_row(tenant, "m", &[], timestamp + day * MSEC_PER_DAY, 1.0)], 64);
            }
        }
        s.debug_flush();
        let want = ["0:0", "0:4294967295", "1:0", "4294967295:0", "4294967295:4294967295"];
        assert_eq!(search(&s, tr), want);
        let other_day = time_range(timestamp + 5 * MSEC_PER_DAY, timestamp + 5 * MSEC_PER_DAY);
        assert_eq!(search(&s, other_day), if disable_per_day_index { &want[..] } else { &[] });
        s.must_close();
    }
}

/// Go skips a legacy index if the tenant 0:0 has no series there since the start of the time range.
#[test]
fn tenants_of_legacy_indexes_are_found_without_the_tenant_0_0() {
    let timestamp = date(2025, 1, 10);
    let dir = tempfile::tempdir().unwrap();
    let s = Storage::must_open(dir.path(), OpenOptions::default());
    s.add_rows(&[tenant_metric_row(tenant_with_ids(0, 0), "m", &[], timestamp - 9 * MSEC_PER_DAY, 1.0)], 64);
    for day in [0, 3] {
        s.add_rows(&[tenant_metric_row(tenant_with_ids(3, 4), "m", &[], timestamp + day * MSEC_PER_DAY, 1.0)], 64);
    }
    s.add_rows(&[tenant_metric_row(tenant_with_ids(u32::MAX, 1), "m", &[], timestamp + 2 * MSEC_PER_DAY, 1.0)], 64);
    s.debug_flush();
    let filters = [(0, 0), (3, 4), (u32::MAX, 1)]
        .map(|(a, p)| tenant_tag_filters(tenant_with_ids(a, p), &[("", ".*", false, true)]));
    let s = convert_to_legacy_with_filters(s, false, &filters);
    let days = |min: i64, max: i64| time_range(timestamp + min * MSEC_PER_DAY, timestamp + max * MSEC_PER_DAY);
    for _ in 0..2 {
        assert_eq!(search(&s, days(0, 0)), ["3:4"]);
        assert_eq!(search(&s, days(1, 1)), [""; 0]);
        assert_eq!(search(&s, days(1, 2)), ["4294967295:1"]);
        assert_eq!(search(&s, days(-20, 1)), ["0:0", "3:4"]);
        assert_eq!(search(&s, days(4, 5)), [""; 0]);
        // The time range of a legacy index isn't limited, so the search mustn't visit every day of it.
        assert_eq!(search(&s, time_range(0, i64::MAX)), ["0:0", "3:4", "4294967295:1"]);
    }
    s.must_close();
}
