//! Tenants with equal names of series mustn't see the data of each other. The tests repeat every request, so the second
//! one is served from caches. A key of a cache without the tenant returns the data of the tenant which came first.
use std::path::Path;
use std::sync::Arc;

use crate::storage::metric_name::MetricName;
use crate::storage::metricsmetadata::Row;
use crate::storage::partition::PartitionIndex;
use crate::storage::time::{MSEC_PER_DAY, MSEC_PER_HOUR, TimeRange};
use crate::storage::{MetricRow, OpenOptions, Storage};
use crate::tenant::Tenant;
use crate::testutil::*;

/// They differ in both ids.
const TENANTS: [(u32, u32); 4] = [(0, 0), (0, 1), (1, 0), (7, 1)];

fn tenants() -> [Tenant; 4] {
    TENANTS.map(|(account_id, project_id)| tenant_with_ids(account_id, project_id))
}

/// The number of series differs for all the tenants.
fn series_count(i: usize) -> usize {
    3 * i + 2
}

fn timestamp() -> i64 {
    date(2025, 3, 10) + 1000
}

fn one_day() -> TimeRange {
    days((2025, 3, 10), (2025, 3, 10))
}

/// The names are the same for all the tenants: `metric.N{job="a"}`. The value is the number of the tenant.
fn rows(i: usize, timestamp: i64) -> Vec<MetricRow> {
    let new_row = |n| tenant_metric_row(tenants()[i], &format!("metric.{n}"), &[("job", "a")], timestamp, i as f64);
    (0..series_count(i)).map(new_row).collect()
}

fn add_all_rows(s: &Storage, timestamp: i64) {
    // The rows of all the tenants are in a single block.
    s.add_rows(&(0..TENANTS.len()).flat_map(|i| rows(i, timestamp)).collect::<Vec<_>>(), 64);
}

fn open(path: &Path, disable_per_day_index: bool) -> Arc<Storage> {
    let opts = OpenOptions { disable_per_day_index, track_metric_names_stats: true, ..OpenOptions::default() };
    Storage::must_open(path, opts)
}

/// Checks all the search methods. `is_deleted` tells whether the series of the tenant are deleted.
fn check_all(s: &Storage, tr: TimeRange, is_deleted: impl Fn(usize) -> bool) {
    let qt = &no_trace();
    let max = 1000;
    for round in 0..2 {
        for (i, tenant) in tenants().into_iter().enumerate() {
            let context = format!("round={round}, tenant={tenant}");
            let n = if is_deleted(i) { 0 } else { series_count(i) };
            let tfss = [tenant_tag_filters(tenant, &[("job", "a", false, false)])];
            let regexp = [tenant_tag_filters(tenant, &[("", "metric.*", false, true)])];

            let mut want = rows(i, timestamp());
            want.truncate(n);
            for tfss in [&tfss, &regexp] {
                check_search_result(s, tr, tfss, &want).unwrap_or_else(|e| panic!("{context}: {e:#}"));
                let tsids = s.search_tsids(NO_DEADLINE, qt, tfss, tr, max).unwrap();
                assert_eq!(tsids.len(), n, "{context}");
                assert!(tsids.iter().all(|tsid| tsid.tenant == tenant), "{context}: {tsids:?}");
                let names = s.search_metric_names(NO_DEADLINE, qt, tfss, tr, max).unwrap();
                assert_eq!(names.len(), n, "{context}");
                for name in names {
                    let mut mn = MetricName::default();
                    mn.unmarshal(&name).unwrap();
                    assert_eq!(mn.tenant, tenant, "{context}");
                }
            }

            let mut groups: Vec<_> = (0..n).map(|n| format!("metric.{n}")).collect();
            groups.sort();
            let label_names = if n == 0 { vec![] } else { vec!["__name__", "job"] };
            for tfss in [&[][..], &tfss, &regexp] {
                let names = s.search_label_names(NO_DEADLINE, qt, tenant, tfss, tr, max, max).unwrap();
                assert_eq!(sorted_strings(names), label_names, "{context}");
                let values = s.search_label_values(NO_DEADLINE, qt, tenant, b"__name__", tfss, tr, max, max).unwrap();
                assert_eq!(sorted_strings(values), groups, "{context}");
                let date = (tr.min_timestamp / MSEC_PER_DAY) as u64;
                let status = s.get_tsdb_status(NO_DEADLINE, qt, tenant, tfss, date, b"job", 100, max).unwrap();
                assert_eq!(status.total_series, n as u64, "{context}");
                assert_eq!(status.series_count_by_metric_name.len(), n, "{context}");
            }
            let suffixes = s.search_tag_value_suffixes(NO_DEADLINE, qt, tenant, tr, b"", b"metric.", b'.', max);
            assert_eq!(suffixes.unwrap().len(), n, "{context}");
            let paths = s.search_graphite_paths(NO_DEADLINE, qt, tenant, tr, b"metric.*", max).unwrap();
            assert_eq!(sorted_strings(paths), groups, "{context}");
            // Deleted series are counted too.
            assert!(s.get_series_count(NO_DEADLINE, tenant).unwrap() >= series_count(i) as u64, "{context}");
        }
    }
    let unknown = tenant_with_ids(7, 0);
    assert_eq!(s.get_series_count(NO_DEADLINE, unknown).unwrap(), 0);
    assert_eq!(s.search_label_names(NO_DEADLINE, qt, unknown, &[], tr, max, max).unwrap(), [b""; 0]);
}

#[test]
fn searches_return_only_the_data_of_the_tenant() {
    for disable_per_day_index in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let s = open(dir.path(), disable_per_day_index);
        add_all_rows(&s, timestamp());
        s.debug_flush();
        check_all(&s, one_day(), |_| false);
        for (i, tenant) in tenants().into_iter().enumerate() {
            assert_eq!(s.get_series_count(NO_DEADLINE, tenant).unwrap(), series_count(i) as u64);
        }
        // The caches for ids and names are loaded from disk.
        s.must_close();
        let s = open(dir.path(), disable_per_day_index);
        check_all(&s, one_day(), |_| false);

        // Series are deleted only for one of the tenants. The deletion survives a restart.
        let tfss = [tenant_tag_filters(tenants()[1], &[("job", "a", false, false)])];
        assert_eq!(delete_series(&s, &tfss), series_count(1));
        check_all(&s, one_day(), |i| i == 1);
        s.must_close();
        let s = open(dir.path(), disable_per_day_index);
        check_all(&s, one_day(), |i| i == 1);
        s.must_close();
    }
}

#[test]
fn legacy_indexes_are_separate_for_tenants() {
    let dir = tempfile::tempdir().unwrap();
    let s = open(dir.path(), false);
    add_all_rows(&s, timestamp());
    s.debug_flush();
    let s = convert_to_legacy_of_tenants(s);
    assert!(s.legacy_index_dbs().prev().is_some());
    check_all(&s, one_day(), |_| false);
    let tfss = [tenant_tag_filters(tenants()[2], &[("job", "a", false, false)])];
    assert_eq!(delete_series(&s, &tfss), series_count(2));
    check_all(&s, one_day(), |i| i == 2);
    s.must_close();
}

/// [`convert_to_legacy`] for all the tenants.
fn convert_to_legacy_of_tenants(s: Arc<Storage>) -> Arc<Storage> {
    convert_to_legacy_with_filters(
        s,
        false,
        &tenants().map(|tenant| tenant_tag_filters(tenant, &[("", ".*", false, true)])),
    )
}

/// The time without data is cached for every tenant.
#[test]
fn legacy_min_missing_timestamps_are_separate_for_tenants() {
    let dir = tempfile::tempdir().unwrap();
    let s = open(dir.path(), false);
    let later = timestamp() + 5 * MSEC_PER_DAY;
    s.add_rows(&rows(0, timestamp()), 64);
    s.add_rows(&rows(1, later), 64);
    s.debug_flush();
    let s = convert_to_legacy_of_tenants(s);
    let legacy = s.legacy_index_dbs();
    // A single legacy index is the previous one.
    let idb = legacy.prev().unwrap();
    let tr = time_range(later, later);
    let [a, b, ..] = tenants();
    for _ in 0..2 {
        assert_eq!(idb.contains_time_range(a, tr), None);
        assert_eq!(idb.contains_time_range(b, tr), Some(tr));
    }
    let names = s.search_label_names(NO_DEADLINE, &no_trace(), b, &[], tr, 100, 100).unwrap();
    assert_eq!(sorted_strings(names), ["__name__", "job"]);
    drop(legacy);
    s.must_close();
}

/// The cache for series ids is used at ingestion.
#[test]
fn equal_names_of_tenants_are_different_series() {
    let dir = tempfile::tempdir().unwrap();
    let s = open(dir.path(), false);
    let all: usize = (0..TENANTS.len()).map(series_count).sum();
    add_all_rows(&s, timestamp());
    assert_eq!(metrics(&s).new_timeseries_created, all as u64);
    s.debug_flush();
    // The first round uses the cache, and the second one uses the index.
    for _ in 0..2 {
        add_all_rows(&s, timestamp());
        s.register_metric_names(
            &no_trace(),
            &(0..TENANTS.len()).flat_map(|i| rows(i, timestamp())).collect::<Vec<_>>(),
        );
        assert_eq!(metrics(&s).new_timeseries_created, all as u64);
        s.reset_and_save_tsid_cache();
    }
    s.debug_flush();
    for (i, tenant) in tenants().into_iter().enumerate() {
        let tfss = [tenant_tag_filters(tenant, &[("job", "a", false, false)])];
        let got = search_rows(&s, one_day(), &tfss).unwrap();
        assert_eq!(got.len(), 3 * series_count(i));
        assert!(got.iter().all(|r| r.value == i as f64), "{tenant}: got rows of another tenant");
    }
    s.must_close();
}

#[test]
fn hour_metric_ids_are_stored_by_tenant() {
    let dir = tempfile::tempdir().unwrap();
    let s = open(dir.path(), false);
    let now = vm_runtime::clock::now_millis();
    let hour = (now / MSEC_PER_HOUR) as u64;
    s.update_curr_hour_metric_ids(hour);
    add_all_rows(&s, now);
    s.update_curr_hour_metric_ids(hour);
    s.debug_flush();
    let check = |s: &Storage| {
        let hm = s.curr_hour_metric_ids();
        assert_eq!(hm.metric_ids.len(), (0..TENANTS.len()).map(series_count).sum::<usize>());
        assert_eq!(hm.by_tenant.0.len(), TENANTS.len());
        for (i, tenant) in tenants().into_iter().enumerate() {
            let tfss = [tenant_tag_filters(tenant, &[("job", "a", false, false)])];
            let tsids = s.search_tsids(NO_DEADLINE, &no_trace(), &tfss, time_range(now, now), 100).unwrap();
            assert_eq!(tsids.len(), series_count(i));
            let ids = &hm.by_tenant.0[&tenant];
            assert_eq!(ids.len(), tsids.len(), "{tenant}");
            assert!(tsids.iter().all(|tsid| ids.has(tsid.metric_id)), "{tenant}");
        }
    };
    check(&s);
    // The next update keeps the ids of the hour.
    let extra = tenant_metric_row(tenants()[3], "extra", &[], now, 1.0);
    s.add_rows(std::slice::from_ref(&extra), 64);
    s.update_curr_hour_metric_ids(hour);
    let by_tenant = s.curr_hour_metric_ids().by_tenant.clone();
    assert_eq!(by_tenant.0[&tenants()[3]].len(), series_count(3) + 1);
    s.must_close();

    // The ids are loaded from the file, unless the hour has changed since then.
    let s = open(dir.path(), false);
    if s.curr_hour_metric_ids().hour == hour {
        assert_eq!(s.curr_hour_metric_ids().by_tenant, by_tenant);
        assert_eq!(s.curr_hour_metric_ids().metric_ids.len(), by_tenant.0.values().map(|ids| ids.len()).sum::<usize>());
    }
    // They aren't moved to the next hour.
    s.update_curr_hour_metric_ids(hour + 1);
    assert!(s.curr_hour_metric_ids().by_tenant.0.is_empty());
    s.must_close();
}

#[test]
fn metric_names_stats_are_separate_for_tenants() {
    let dir = tempfile::tempdir().unwrap();
    let s = open(dir.path(), false);
    add_all_rows(&s, timestamp());
    s.debug_flush();
    let [a, b, ..] = tenants();
    // Query the series of the second tenant twice.
    for _ in 0..2 {
        search_rows(&s, one_day(), &[tenant_tag_filters(b, &[("job", "a", false, false)])]).unwrap();
    }
    let check = |s: &Storage| {
        let counts = |tenant| {
            let records = s.get_metric_names_stats(tenant, 1000, None, "").records;
            records.iter().map(|r| r.requests_count).collect::<Vec<_>>()
        };
        assert_eq!(counts(Some(a)), vec![0; series_count(0)]);
        assert_eq!(counts(Some(b)), vec![2; series_count(1)]);
        assert!(counts(Some(tenant_with_ids(7, 0))).is_empty());
        // Names are merged when there is no tenant.
        let want = [vec![2; series_count(1)], vec![0; series_count(3) - series_count(1)]].concat();
        let mut got = counts(None);
        got.sort_unstable_by(|a, b| b.cmp(a));
        assert_eq!(got, want);

        let date = (timestamp() / MSEC_PER_DAY) as u64;
        for (tenant, want) in [(a, 0), (b, 2)] {
            let status = s.get_tsdb_status(NO_DEADLINE, &no_trace(), tenant, &[], date, b"", 100, 100).unwrap();
            assert!(!status.series_query_stats_by_metric_name.is_empty());
            assert!(status.series_query_stats_by_metric_name.iter().all(|r| r.requests_count == want), "{tenant}");
        }
    };
    check(&s);
    s.must_close();
    let s = open(dir.path(), false);
    check(&s);
    s.must_close();
}

#[test]
fn metadata_is_separate_for_tenants() {
    let dir = tempfile::tempdir().unwrap();
    let s = open(dir.path(), false);
    let new_row = |i: usize| {
        let (account_id, project_id) = TENANTS[i];
        let help = format!("help {i}").into_bytes();
        Row { metric_family_name: b"m".to_vec(), help, account_id, project_id, ..Row::default() }
    };
    let rows: Vec<_> = (0..TENANTS.len()).map(new_row).collect();
    s.add_metadata_rows(&rows);
    for metric_name in [&b""[..], b"m"] {
        for (tenant, row) in tenants().into_iter().zip(&rows) {
            let got = s.get_metadata_rows(&no_trace(), Some(tenant), 0, metric_name);
            assert_eq!(got.iter().map(|r| &**r).collect::<Vec<_>>(), [row]);
        }
        assert!(s.get_metadata_rows(&no_trace(), Some(tenant_with_ids(7, 0)), 0, metric_name).is_empty());
        assert_eq!(s.get_metadata_rows(&no_trace(), None, 0, metric_name).len(), rows.len());
    }
    s.must_close();
}

/// Lookups by metric id use the tenant from the key of the index entry.
#[test]
fn lookups_by_id_need_the_right_tenant() {
    for disable_per_day_index in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let s = open(dir.path(), disable_per_day_index);
        add_all_rows(&s, timestamp());
        s.debug_flush();
        s.must_close();
        // The caches of the index are empty after the restart.
        let s = open(dir.path(), disable_per_day_index);
        let ptw = s.table().must_get_partition(timestamp());
        let idb = ptw.idb();
        let date = (timestamp() / MSEC_PER_DAY) as u64;
        let [a, b, ..] = tenants();
        let tfss = [tenant_tag_filters(a, &[("job", "a", false, false)])];
        let tsid = s.search_tsids(NO_DEADLINE, &no_trace(), &tfss, one_day(), 100).unwrap()[0];
        for (tenant, want) in [(b, false), (a, true)] {
            let mut is = idb.index_search(tenant);
            let is_registered = if disable_per_day_index {
                is.has_metric_id(tsid.metric_id)
            } else {
                is.has_date_metric_id(date, tsid.metric_id)
            };
            assert_eq!(is_registered, want, "{tenant}");
            assert_eq!(is.search_tsid(date, tsid.metric_id).is_some(), want, "{tenant}");
            drop(is);
            let mut name = Vec::new();
            assert_eq!(idb.search_metric_name(&mut name, tenant, date, tsid.metric_id, false), want, "{tenant}");
        }
        assert!(idb.deleted_metric_ids().is_empty());
        drop(ptw);
        s.must_close();
    }
}
