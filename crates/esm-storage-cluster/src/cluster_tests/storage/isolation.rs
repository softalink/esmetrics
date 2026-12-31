//! Tenants with equal names of series mustn't see the data of each other. The tests repeat every request, so the second
//! one is served from caches. A key of a cache without the tenant returns the data of the tenant which came first.
use std::path::Path;
use std::sync::Arc;

use crate::storage::index_db::TopHeapEntry;
use crate::storage::metric_name::MetricName;
use crate::storage::metricsmetadata::Row;
use crate::storage::partition::PartitionIndex;
use crate::storage::tag_filters::TagFilters;
use crate::storage::time::{MSEC_PER_DAY, MSEC_PER_HOUR, TimeRange};
use crate::storage::{MetricRow, OpenOptions, Storage};
use crate::tenant::Tenant;
use crate::testutil::*;

/// The last ones contain the bytes 0, 1 and 2, which are special in the index, and the maximum ids.
const TENANTS: [(u32, u32); 8] = [
    (0, 0),
    (0, 1),
    (1, 0),
    (7, 1),
    (0x0001_0002, 0x0200_0100),
    (0x0102_0001, 0x0101_0101),
    (u32::MAX, 0),
    (u32::MAX, u32::MAX),
];
const LAST: usize = TENANTS.len() - 1;
/// It has no data.
const UNKNOWN: (u32, u32) = (7, 0);

fn tenants() -> [Tenant; TENANTS.len()] {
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

fn own_group(i: usize) -> String {
    format!("own.{i}")
}

/// The names `metric.N{job="a"}` are the same for all the tenants. Every tenant also has a series with its own names and
/// values, which mustn't be visible to others. The value of samples is the number of the tenant.
fn rows(i: usize, timestamp: i64) -> Vec<MetricRow> {
    let tenant = tenants()[i];
    let value = i as f64;
    let mut rows: Vec<_> = (0..series_count(i) - 1)
        .map(|n| tenant_metric_row(tenant, &format!("metric.{n}"), &[("job", "a")], timestamp, value))
        .collect();
    let tags = [("job", "a"), ("owner", &format!("t{i}")[..]), (&format!("label_{i}"), "x")];
    rows.push(tenant_metric_row(tenant, &own_group(i), &tags, timestamp, value));
    rows
}

fn add_all_rows(s: &Storage, timestamp: i64) {
    // The rows of all the tenants are in a single block.
    s.add_rows(&(0..TENANTS.len()).flat_map(|i| rows(i, timestamp)).collect::<Vec<_>>(), 64);
}

fn open(path: &Path, disable_per_day_index: bool) -> Arc<Storage> {
    let opts = OpenOptions { disable_per_day_index, track_metric_names_stats: true, ..OpenOptions::default() };
    Storage::must_open(path, opts)
}

/// Filters with the check whether a series with the given metric group matches them.
type Case = (&'static [Filter<'static>], fn(&str) -> bool);

const CASES: [Case; 9] = [
    (&[("job", "a", false, false)], |_| true),
    (&[("", "metric.*", false, true)], |group| group.starts_with("metric")),
    // Without filters.
    (&[], |_| true),
    // Only negative filters.
    (&[("job", "b", true, false)], |_| true),
    (&[("job", "a", true, false)], |_| false),
    (&[("", "metric.*", true, true), ("job", "b|c", true, true)], |group| group.starts_with("own")),
    // The name with a tag, for which there are composite entries in the index.
    (&[("", "metric.0", false, false), ("job", "a", false, false)], |group| group == "metric.0"),
    (&[("", "metric.0|own.*", false, true), ("job", "a|b", false, true)], |group| {
        group == "metric.0" || group.starts_with("own")
    }),
    (&[("", "metric.0", false, false), ("job", "a", true, false)], |_| false),
];

/// Checks all the search methods. `is_deleted` tells whether the series of the tenant are deleted.
fn check_all(s: &Storage, tr: TimeRange, is_deleted: impl Fn(usize) -> bool) {
    for round in 0..2 {
        for (i, tenant) in tenants().into_iter().enumerate() {
            for (filters, is_match) in CASES {
                let context = format!("round={round}, tenant={tenant}, filters={filters:?}");
                let tfss = [tenant_tag_filters(tenant, filters)];
                check_filters(s, tr, i, &tfss, |group| !is_deleted(i) && is_match(group), &context);
            }
            let context = format!("round={round}, tenant={tenant}");
            check_labels(s, tr, i, &[], |_| !is_deleted(i), &context);
            check_graphite(s, tr, i, is_deleted(i), &context);
            // Deleted series are counted too.
            assert_eq!(s.get_series_count(NO_DEADLINE, tenant).unwrap(), series_count(i) as u64, "{context}");
        }
    }
    let unknown = tenant_with_ids(UNKNOWN.0, UNKNOWN.1);
    assert_eq!(s.get_series_count(NO_DEADLINE, unknown).unwrap(), 0);
    assert_eq!(s.search_label_names(NO_DEADLINE, &no_trace(), unknown, &[], tr, MAX, MAX).unwrap(), [b""; 0]);
}

const MAX: usize = 1000;

fn group_of(row: &MetricRow) -> String {
    let mut mn = MetricName::default();
    mn.unmarshal_raw(&row.metric_name_raw).unwrap();
    String::from_utf8(mn.metric_group).unwrap()
}

/// Checks the samples, ids and names found by `tfss` and then everything from [`check_labels`].
fn check_filters(
    s: &Storage,
    tr: TimeRange,
    i: usize,
    tfss: &[Arc<TagFilters>],
    is_match: impl Fn(&str) -> bool,
    context: &str,
) {
    let (qt, tenant) = (&no_trace(), tenants()[i]);
    let want: Vec<_> = rows(i, timestamp()).into_iter().filter(|row| is_match(&group_of(row))).collect();
    // The rows contain the tenants.
    check_search_result(s, tr, tfss, &want).unwrap_or_else(|e| panic!("{context}: {e:#}"));

    let tsids = s.search_tsids(NO_DEADLINE, qt, tfss, tr, MAX).unwrap();
    assert_eq!(tsids.len(), want.len(), "{context}");
    assert!(tsids.iter().all(|tsid| tsid.tenant == tenant), "{context}: {tsids:?}");

    let to_raw = |name: Vec<u8>| {
        let mut mn = MetricName::default();
        mn.unmarshal(&name).unwrap();
        assert_eq!(mn.tenant, tenant, "{context}");
        marshal_raw(&mn)
    };
    let names = s.search_metric_names(NO_DEADLINE, qt, tfss, tr, MAX).unwrap();
    let mut names: Vec<_> = names.into_iter().map(to_raw).collect();
    names.sort_unstable();
    let mut want: Vec<_> = want.into_iter().map(|row| row.metric_name_raw).collect();
    want.sort_unstable();
    assert_eq!(names, want, "{context}");

    check_labels(s, tr, i, tfss, is_match, context);
}

/// Checks label names, label values and the TSDB status for `tfss`.
fn check_labels(
    s: &Storage,
    tr: TimeRange,
    i: usize,
    tfss: &[Arc<TagFilters>],
    is_match: impl Fn(&str) -> bool,
    context: &str,
) {
    let (qt, tenant) = (&no_trace(), tenants()[i]);
    let groups: Vec<_> = rows(i, timestamp()).iter().map(group_of).filter(|group| is_match(group)).collect();
    let groups = sorted(groups);
    let has_own = groups.contains(&own_group(i));
    let mut label_names = Vec::new();
    if !groups.is_empty() {
        label_names.extend(["__name__", "job"].map(str::to_owned));
    }
    let mut owners = Vec::new();
    if has_own {
        label_names.extend([format!("label_{i}"), "owner".to_owned()]);
        owners.push(format!("t{i}"));
    }
    let names = s.search_label_names(NO_DEADLINE, qt, tenant, tfss, tr, MAX, MAX).unwrap();
    assert_eq!(sorted_strings(names), label_names, "{context}");
    let values = |label: &str| {
        let values = s.search_label_values(NO_DEADLINE, qt, tenant, label.as_bytes(), tfss, tr, MAX, MAX);
        sorted_strings(values.unwrap())
    };
    assert_eq!(values("__name__"), groups, "{context}");
    assert_eq!(values("owner"), owners, "{context}");
    // The labels of other tenants.
    (0..TENANTS.len())
        .filter(|&j| j != i)
        .for_each(|j| assert_eq!(values(&format!("label_{j}")), [""; 0], "{context}"));

    let date = (tr.min_timestamp / MSEC_PER_DAY) as u64;
    let status = s.get_tsdb_status(NO_DEADLINE, qt, tenant, tfss, date, b"owner", 1000, MAX).unwrap();
    let names = |entries: &[TopHeapEntry]| sorted_strings(entries.iter().map(|e| e.name.clone()).collect());
    assert_eq!(status.total_series, groups.len() as u64, "{context}");
    assert_eq!(names(&status.series_count_by_metric_name), groups, "{context}");
    assert_eq!(names(&status.series_count_by_label_name), label_names, "{context}");
    assert_eq!(names(&status.label_value_count_by_label_name), label_names, "{context}");
    assert_eq!(names(&status.series_count_by_focus_label_value), owners, "{context}");
    let mut pairs: Vec<_> = groups.iter().map(|group| format!("__name__={group}")).collect();
    if !groups.is_empty() {
        pairs.push("job=a".to_owned());
    }
    if has_own {
        pairs.extend([format!("label_{i}=x"), format!("owner=t{i}")]);
    }
    assert_eq!(names(&status.series_count_by_label_value_pair), sorted(pairs), "{context}");
    let stats = status.series_query_stats_by_metric_name.into_iter().map(|r| r.metric_name).collect();
    // The file with the stats is deleted by the conversion to legacy indexes.
    let stats = sorted_strings(stats);
    assert!(stats.is_empty() || stats == groups, "{context}: {stats:?}");
}

fn check_graphite(s: &Storage, tr: TimeRange, i: usize, is_deleted: bool, context: &str) {
    let (qt, tenant) = (&no_trace(), tenants()[i]);
    let mut groups: Vec<_> = rows(i, timestamp()).iter().map(group_of).collect();
    if is_deleted {
        groups.clear();
    }
    let groups = sorted(groups);
    for prefix in ["metric.", "own."] {
        let want: Vec<_> = groups.iter().filter(|group| group.starts_with(prefix)).cloned().collect();
        let suffixes = s.search_tag_value_suffixes(NO_DEADLINE, qt, tenant, tr, b"", prefix.as_bytes(), b'.', MAX);
        let suffixes = suffixes.unwrap().into_iter().map(|suffix| [prefix.as_bytes(), &suffix].concat()).collect();
        assert_eq!(sorted_strings(suffixes), want, "{context}");
        let paths = s.search_graphite_paths(NO_DEADLINE, qt, tenant, tr, format!("{prefix}*").as_bytes(), MAX);
        assert_eq!(sorted_strings(paths.unwrap()), want, "{context}");
    }
    let paths = s.search_graphite_paths(NO_DEADLINE, qt, tenant, tr, b"*.*", MAX).unwrap();
    assert_eq!(sorted_strings(paths), groups, "{context}");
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

        // Series are deleted only for some of the tenants. The deletion survives a restart.
        let deleted = [1, 4, LAST];
        for (n, &i) in deleted.iter().enumerate() {
            let tfss = [tenant_tag_filters(tenants()[i], &[("job", "a", false, false)])];
            assert_eq!(delete_series(&s, &tfss), series_count(i));
            check_all(&s, one_day(), |i| deleted[..=n].contains(&i));
        }
        s.must_close();
        let s = open(dir.path(), disable_per_day_index);
        check_all(&s, one_day(), |i| deleted.contains(&i));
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
    let deleted = [2, 5];
    for i in deleted {
        let tfss = [tenant_tag_filters(tenants()[i], &[("job", "a", false, false)])];
        assert_eq!(delete_series(&s, &tfss), series_count(i));
    }
    check_all(&s, one_day(), |i| deleted.contains(&i));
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
    assert_eq!(sorted_strings(names), ["__name__", "job", "label_1", "owner"]);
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
    let now = esm_runtime::clock::now_millis();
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
    // The next update keeps the ids of the hour. One of the tenants is new, the other one gets one more id.
    let new_tenant = tenant_with_ids(UNKNOWN.0, UNKNOWN.1);
    let extra = [tenants()[3], new_tenant].map(|tenant| tenant_metric_row(tenant, "extra", &[], now, 1.0));
    s.add_rows(&extra, 64);
    s.update_curr_hour_metric_ids(hour);
    let by_tenant = s.curr_hour_metric_ids().by_tenant.clone();
    for (i, tenant) in tenants().into_iter().enumerate() {
        assert_eq!(by_tenant.0[&tenant].len(), series_count(i) + usize::from(i == 3), "{tenant}");
    }
    assert_eq!(by_tenant.0[&new_tenant].len(), 1);
    assert_eq!(by_tenant.0.len(), TENANTS.len() + 1);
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
        assert!(counts(Some(tenant_with_ids(UNKNOWN.0, UNKNOWN.1))).is_empty());
        // Names are merged when there is no tenant.
        // There are the shared names of the last tenant and one own name per tenant.
        let names_count = series_count(LAST) - 1 + TENANTS.len();
        let want = [vec![2; series_count(1)], vec![0; names_count - series_count(1)]].concat();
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
        assert!(
            s.get_metadata_rows(&no_trace(), Some(tenant_with_ids(UNKNOWN.0, UNKNOWN.1)), 0, metric_name).is_empty()
        );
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
