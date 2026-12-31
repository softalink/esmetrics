use std::collections::{BTreeMap, BTreeSet};
use std::ops::Deref;
use std::path::PathBuf;

use anyhow::{Context, ensure};
use esm_runtime::clock;
use esm_runtime::querytracer::Tracer;
use tempfile::TempDir;

use super::*;
use crate::go_rand::Rand;
use crate::storage::metric_name::MetricName;
use crate::storage::tag_filters::{TagFilters, quote_meta};
use crate::storage::time::{MSEC_PER_HOUR, parse_compact_date_time};
use crate::storage::tsid::Tsid;
use crate::testutil::{tenant, tenant_with_ids};

pub(in crate::storage) const NO_DEADLINE: CancelCheck<'static> = &|| Ok(());

pub(in crate::storage) fn no_trace() -> Tracer {
    Tracer::new(false, format_args!(""))
}

/// Returns the timestamp in milliseconds for the date in `YYYYMMDD` format.
pub(in crate::storage) fn date_timestamp(date: &str) -> i64 {
    parse_compact_date_time(&format!("{date}000000")).unwrap() * 1000
}

pub(in crate::storage) fn new_test_env(disable_per_day_index: bool) -> IndexDbEnv {
    let new_cache = || workingsetcache::Cache::new(1234);
    IndexDbEnv::new(disable_per_day_index, 0, Arc::default(), new_cache(), new_cache())
}

/// An index of a partition. Go tests get it from a storage, though they don't use other parts of the storage.
pub(in crate::storage) struct TestIndexDb {
    db: IndexDb,
    path: PathBuf,
}

impl TestIndexDb {
    /// Opens the index for the partition with the given timestamp.
    pub(in crate::storage) fn open(dir: &TempDir, timestamp: i64, env: IndexDbEnv) -> Self {
        let path = dir.path().join("index");
        let tr = TimeRange::from_partition_timestamp(timestamp);
        let db = IndexDb::must_open(tr.min_timestamp as u64, tr, "test", &path, Arc::new(env), false);
        Self { db, path }
    }

    /// Closes the index and opens it with another environment.
    pub(super) fn reopen(self, env: IndexDbEnv) -> Self {
        let (path, tr) = (self.path.clone(), self.tr);
        drop(self);
        let db = IndexDb::must_open(tr.min_timestamp as u64, tr, "test", &path, Arc::new(env), false);
        Self { db, path }
    }
}

impl Deref for TestIndexDb {
    type Target = IndexDb;

    fn deref(&self) -> &IndexDb {
        &self.db
    }
}

impl Drop for TestIndexDb {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            self.db.must_close();
        }
    }
}

pub(in crate::storage) fn marshal(mn: &MetricName) -> Vec<u8> {
    let mut metric_name = Vec::new();
    mn.marshal(&mut metric_name);
    metric_name
}

/// Registers the series if it doesn't exist yet. The tags of `mn` must be sorted.
pub(in crate::storage) fn get_or_create_tsid(is: &mut IndexSearch<'_>, mn: &MetricName, date: u64) -> Tsid {
    let metric_name = marshal(mn);
    is.get_tsid_by_metric_name(&metric_name, date).unwrap_or_else(|| {
        let tsid = generate_tsid(mn);
        is.db.create_all_indexes(date, &tsid, &metric_name);
        tsid
    })
}

pub(in crate::storage) const DAYS: u64 = 5;
pub(in crate::storage) const METRICS_PER_DAY: u64 = 1000;

/// Registers `METRICS_PER_DAY` series for each of `DAYS` dates. `metric_group` returns the name for the series number.
///
/// Returns metric names with ids.
pub(super) fn register_test_series(
    db: &IndexDb,
    dates: impl Iterator<Item = u64>,
    metric_group: impl Fn(u64) -> String,
) -> Vec<Vec<(MetricName, u64)>> {
    let mut is = db.index_search(tenant());
    let register = |(day, date)| {
        let metrics = (0..METRICS_PER_DAY).map(|metric| {
            let mut mn = MetricName {
                tenant: tenant(),
                metric_group: metric_group(metric).into_bytes(),
                ..MetricName::default()
            };
            mn.add_tag("constant", "const");
            mn.add_tag("day", format!("{day}"));
            mn.add_tag("UniqueId", format!("{metric}"));
            mn.add_tag("some_unique_id", format!("{day}"));
            mn.sort_tags();
            let metric_id = get_or_create_tsid(&mut is, &mn, date).metric_id;
            (mn, metric_id)
        });
        metrics.collect()
    };
    let series = (0..DAYS).zip(dates).map(register).collect();
    drop(is);
    db.debug_flush();
    series
}

/// Key, value, is_negative, is_regexp.
pub(in crate::storage) type Filter<'a> = (&'a [u8], &'a [u8], bool, bool);

pub(in crate::storage) fn new_tfs(filters: &[Filter<'_>]) -> Arc<TagFilters> {
    new_tenant_tfs(tenant(), filters)
}

fn new_tenant_tfs(tenant: Tenant, filters: &[Filter<'_>]) -> Arc<TagFilters> {
    let mut tfs = TagFilters::new(tenant);
    for &(key, value, is_negative, is_regexp) in filters {
        tfs.add(key, value, is_negative, is_regexp).unwrap();
    }
    Arc::new(tfs)
}

#[test]
fn index_db_open_close() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("2025_01");
    for _ in 0..5 {
        let db = IndexDb::must_open(123, TimeRange::default(), "name", &path, Arc::new(new_test_env(false)), false);
        db.must_close();
    }
}

#[test]
fn index_db() {
    for concurrency in [1, 4] {
        for disable_per_day_index in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            // Repeat the same test on non-empty reopened index.
            for _ in 0..2 {
                check_index_db(&dir, concurrency, disable_per_day_index);
            }
        }
    }
}

fn check_index_db(dir: &TempDir, concurrency: usize, disable_per_day_index: bool) {
    let timestamp = clock::now_millis();
    let date = (timestamp / MSEC_PER_DAY) as u64;
    let min_timestamp = date as i64 * MSEC_PER_DAY;
    let tr = TimeRange { min_timestamp, max_timestamp: min_timestamp + MSEC_PER_DAY - 1 };
    let db = TestIndexDb::open(dir, timestamp, new_test_env(disable_per_day_index));
    std::thread::scope(|s| {
        let check = || {
            let series = get_or_create_tsids_by_name(&db, date);
            check_tsids_by_name(&db, &series, date, tr, concurrency > 1)
        };
        let threads: Vec<_> = (0..concurrency).map(|_| s.spawn(check)).collect();
        for t in threads {
            t.join().unwrap().unwrap_or_else(|e| {
                panic!("concurrency={concurrency}, disablePerDayIndex={disable_per_day_index}: {e:#}")
            });
        }
    });
}

fn get_or_create_tsids_by_name(db: &IndexDb, date: u64) -> Vec<(MetricName, Tsid)> {
    const METRIC_GROUPS: usize = 10;
    const ACCOUNTS_COUNT: u32 = 3;
    const PROJECTS_COUNT: u32 = 2;
    let mut r = Rand::new(1);
    // The search by name doesn't use the tenant of the search.
    let mut is = db.index_search(tenant());
    let mut series = Vec::new();
    for i in 0..401 {
        let mut mn = MetricName {
            tenant: tenant_with_ids((i as u32 + 2) % ACCOUNTS_COUNT, (i as u32 + 1) % PROJECTS_COUNT),
            metric_group: format!("metricGroup.{}\x00\x01\x02", i % METRIC_GROUPS).into_bytes(),
            ..MetricName::default()
        };
        for j in 0..r.intn(10) + 1 {
            mn.add_tag(format!("key\x01\x02\x00_{i}_{j}"), format!("val\x01_{i}\x00_{j}\x02"));
        }
        mn.sort_tags();
        let tsid = get_or_create_tsid(&mut is, &mn, date);
        series.push((mn, tsid));
    }
    drop(is);
    // Make the added entries visible for search.
    db.debug_flush();
    series
}

fn check_tsids_by_name(
    db: &IndexDb,
    series: &[(MetricName, Tsid)],
    date: u64,
    tr: TimeRange,
    is_concurrent: bool,
) -> Result<()> {
    let qt = no_trace();
    let mut all_label_names: BTreeMap<Tenant, BTreeSet<_>> = BTreeMap::new();
    let mut metric_ids: BTreeMap<Tenant, BTreeSet<_>> = BTreeMap::new();
    let label_values = |tenant, label_name: &[u8]| {
        db.search_label_values(NO_DEADLINE, &qt, tenant, label_name, &[], tr, 100_000, 1_000_000_000)
    };
    for (i, (mn, tsid)) in series.iter().enumerate() {
        ensure!(tsid.tenant == mn.tenant, "unexpected tenant of {tsid:?} for {mn}");
        metric_ids.entry(mn.tenant).or_default().insert(tsid.metric_id);
        let metric_name = marshal(mn);
        let mut got = db
            .index_search(tenant())
            .get_tsid_by_metric_name(&metric_name, date)
            .with_context(|| format!("cannot obtain tsid #{i} for mn {mn}"))?;
        if is_concurrent {
            // Copy metric_id, since multiple ids may match the same mn in concurrent mode.
            got.metric_id = tsid.metric_id;
        }
        ensure!(got == *tsid, "unexpected tsid for {mn}: got {got:?}; want {tsid:?}");

        // Search for metric name for the given metric id.
        let mut got = Vec::new();
        ensure!(
            db.search_metric_name(&mut got, mn.tenant, date, tsid.metric_id, false),
            "cannot find the name of {tsid:?}"
        );
        ensure!(got == metric_name, "unexpected name for {tsid:?}; got {got:?}; want {metric_name:?}");

        // Try searching metric name for non-existent metric id.
        got.clear();
        ensure!(
            !db.search_metric_name(&mut got, mn.tenant, date, 1, false),
            "unexpected name for non-existing id: {got:?}"
        );
        ensure!(got.is_empty(), "expecting empty name for non-existent metric id; got {got:?}");

        let lvs = label_values(mn.tenant, b"__name__")?;
        ensure!(lvs.contains(&mn.metric_group), "couldn't find {:?} in {lvs:?}", mn.metric_group);
        for tag in &mn.tags {
            let lvs = label_values(mn.tenant, &tag.key)?;
            ensure!(lvs.contains(&tag.value), "couldn't find {tag:?} in {lvs:?}");
            all_label_names.entry(mn.tenant).or_default().insert(&tag.key);
        }
    }

    // Test label names (empty filter)
    let tenants: BTreeSet<_> = all_label_names.keys().copied().collect();
    for (tenant, label_names) in all_label_names {
        let lns = db.search_label_names(NO_DEADLINE, &qt, tenant, &[], tr, 100_000, 1_000_000_000)?;
        ensure!(lns.contains(&b"__name__"[..]), "cannot find __name__ in {lns:?}");
        for name in label_names {
            ensure!(lns.contains(name), "cannot find {name:?} in {lns:?}");
        }
    }

    // Test tenants
    let got: BTreeSet<_> = db.search_tenants(NO_DEADLINE, &qt, tr)?.into_iter().collect();
    ensure!(got == tenants, "unexpected tenants: got {got:?}; want {tenants:?}");

    // Check the number of series only for serial test. Concurrent test may create duplicate series.
    if !is_concurrent {
        for (tenant, metric_ids) in metric_ids {
            let n = db.get_series_count(NO_DEADLINE, tenant)?;
            ensure!(n == metric_ids.len() as u64, "unexpected series count: got {n}; want {}", metric_ids.len());
        }
    }

    // Try tag filters.
    for (mn, tsid) in series {
        check_tag_filters(db, mn, tsid, tr, is_concurrent).with_context(|| format!("{mn}, {tsid:?}"))?;
    }
    Ok(())
}

fn check_tag_filters(db: &IndexDb, mn: &MetricName, tsid: &Tsid, tr: TimeRange, is_concurrent: bool) -> Result<()> {
    let qt = no_trace();
    let group = &mn.metric_group[..];
    let search = |tfss: &[Arc<TagFilters>]| -> Result<Vec<Tsid>> {
        let tsids = db.search_tsids(NO_DEADLINE, &qt, tfss, tr, 100_000)?;
        ensure!(tsids.iter().all(|tsid| tsid.tenant == mn.tenant), "got series of other tenants: {tsids:?}");
        Ok(tsids)
    };
    let check = |what: &str, filters: &[Filter<'_>], is_expected: bool| -> Result<Vec<Tsid>> {
        let tfs = new_tenant_tfs(mn.tenant, filters);
        let tsids = search(&[Arc::clone(&tfs)]).with_context(|| format!("cannot search by {what}"))?;
        ensure!(tsids.contains(tsid) == is_expected, "{what}: want {is_expected}; tfs={tfs}; got {tsids:?}");
        Ok(tsids)
    };

    // Search without regexps.
    let mut exact: Vec<Filter<'_>> = vec![(b"", group, false, false)];
    exact.extend(mn.tags.iter().map(|tag| (&tag.key[..], &tag.value[..], false, false)));
    exact.extend([(&b""[..], &b"foobar"[..], true, false), (b"", b"", true, false)]);
    let found = check("exact tag filter", &exact, true)?;

    // Verify tag cache. Concurrent workers may register and flush series with the same name
    // between the two searches, so the cached result may contain more ids.
    let cached = check("cached exact tag filter", &exact, true)?;
    ensure!(is_concurrent || cached == found, "unexpected ids returned from cache; got {cached:?}; want {found:?}");

    // Add negative filter for zeroing search results.
    exact.push((b"", group, true, false));
    check("exact tag filter with full negative", &exact, false)?;

    // Search for Graphite wildcard
    let n = group.iter().position(|&ch| ch == b'.').context("cannot find dot in metric group")?;
    let re = [&b"[^.]*"[..], &quote_meta(&group[n..])].concat();
    check("regexp tag filter for Graphite wildcard", &[(b"", &re, false, true)], true)?;

    // Search with filters matching empty tags.
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/1601
    let by_name: Filter<'_> = (b"", group, false, false);
    check("a filter matching empty tag", &[by_name, (b"non-existent-tag", b"foo|", false, true)], true)?;
    check(
        "multiple filters matching empty tags",
        &[by_name, (b"non-existent-tag1", b"foo|", false, true), (b"non-existent-tag2", b"bar|", false, true)],
        true,
    )?;

    // Search with regexps.
    let values: Vec<_> = mn
        .tags
        .iter()
        .flat_map(|tag| [&b"|foo*."[..], b"|aaa|foo|bar"].map(|suffix| (&tag.key[..], [&tag.value, suffix].concat())))
        .collect();
    let mut regexps: Vec<Filter<'_>> = vec![(b"", group, false, true)];
    regexps.extend(values.iter().map(|(key, value)| (*key, &value[..], false, true)));
    regexps.extend([(&b""[..], &b"^foobar$"[..], true, true), (b"", b"", true, true)]);
    check("regexp tag filter", &regexps, true)?;
    regexps.push((b"", group, true, true));
    check("regexp tag filter with full negative", &regexps, false)?;

    // Search with filter matching zero results.
    let found = check(
        "non-existing tag filter",
        &[(b"non-existing-key", b"foobar", false, false), (b"", group, false, true)],
        false,
    )?;
    ensure!(found.is_empty(), "non-zero ids for non-existing tag filter: {found:?}");

    if is_concurrent {
        // Skip empty filter search in concurrent mode, since it looks like
        // it has a lag preventing from correct work.
        return Ok(());
    }

    // Search with empty filter. It should match all the results.
    check("common prefix", &[], true)?;

    // Search only with negative filters.
    let tag = &mn.tags[0];
    check("negative filter for a missing tag", &[(b"non-existing-key", b"foobar", true, false)], true)?;
    check("negative filter for another name", &[(b"", b"foobar", true, false)], true)?;
    check("negative filter for the tag", &[(&tag.key, &tag.value, true, false)], false)?;

    // Search by the name and a tag.
    let found = check("name and tag", &[(b"", group, false, false), (&tag.key, &tag.value, false, false)], true)?;
    ensure!(found == [*tsid], "unexpected ids found by name and tag: {found:?}");

    // Search with empty metric group. It should match zero results.
    let empty_group: Filter<'_> = (b"", b"", false, false);
    let found = check("empty metric group", &[empty_group], false)?;
    ensure!(found.is_empty(), "unexpected ids found for empty metric group: {found:?}");

    // Search with multiple tfss
    let found = search(&[new_tenant_tfs(mn.tenant, &[empty_group]), new_tenant_tfs(mn.tenant, &[by_name])])?;
    ensure!(found.contains(tsid), "missing id when searching for multiple tfss; got {found:?}");

    // Verify empty tfss
    let found = search(&[])?;
    ensure!(found.is_empty(), "unexpected ids for nil tfss: {found:?}");
    Ok(())
}

#[test]
fn index_db_contains_time_range() {
    for disable_per_day_index in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        // The time range of the index is [2026-01-01T00:00:00.000Z, 2026-01-31T23:59:59.999Z].
        let db = TestIndexDb::open(&dir, date_timestamp("20260101"), new_test_env(disable_per_day_index));
        let f = |(min_timestamp, max_timestamp), want: Option<(i64, i64)>| {
            let tr = TimeRange { min_timestamp, max_timestamp };
            let want = want.map(|(min_timestamp, max_timestamp)| {
                if disable_per_day_index { GLOBAL_INDEX_TIME_RANGE } else { TimeRange { min_timestamp, max_timestamp } }
            });
            assert_eq!(db.contains_time_range(tenant(), tr), want, "{tr}");
        };
        let d = date_timestamp;
        let last = d("20260201") - 1;

        // Invalid time range: max ts is before min ts
        f((d("20260102"), d("20260101")), None);
        // Time range before the index time range.
        f((d("20251231"), d("20260101") - 1), None);
        // Time range overlaps with the index time range on first millisecond.
        f((d("20251231"), d("20260101")), Some((d("20260101"), d("20260101"))));
        // Time range overlaps with the index time range on the left.
        f((d("20251215"), d("20260115")), Some((d("20260101"), d("20260115"))));
        // Time range is the first few days of the index time range.
        f((d("20260101"), d("20260115")), Some((d("20260101"), d("20260115"))));
        // Time range is fully included into the index time range.
        f((d("20260110"), d("20260115")), Some((d("20260110"), d("20260115"))));
        // Time range with the same min and max timestamp that is included into the index time range.
        f((d("20260110"), d("20260110")), Some((d("20260110"), d("20260110"))));
        // Time range is the last few days of the index time range.
        f((d("20260115"), last), Some((d("20260115"), last)));
        // Time range overlaps with the index time range on the right.
        f((d("20260115"), d("20260215")), Some((d("20260115"), last)));
        // Time range overlaps with the index time range on its last millisecond.
        f((last, d("20260215")), Some((last, last)));
        // Time range is after the index time range.
        f((d("20260201"), d("20260215")), None);
        // Time range fully matches the index time range.
        let tr = (db.tr.min_timestamp, db.tr.max_timestamp);
        f(tr, Some(tr));
        // Time range fully includes the index time range.
        f((d("20251201"), d("20260301")), Some(tr));
    }
}

/// 2019-10-15T05:01:00Z
pub(in crate::storage) const TIMESTAMP: i64 = 1_571_115_660_000;
pub(in crate::storage) const BASE_DATE: u64 = (TIMESTAMP / MSEC_PER_DAY) as u64;

#[test]
fn index_db_search_tsids() {
    for disable_per_day_index in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let db = TestIndexDb::open(&dir, TIMESTAMP, new_test_env(disable_per_day_index));
        let dates = (0..DAYS).map(|day| BASE_DATE - day);
        let series = register_test_series(&db, dates.clone(), |_| "testMetric".to_owned());

        let assert_metric_ids = |date, max_metrics: u64, series: &[Vec<(MetricName, u64)>]| {
            let got =
                db.index_search(tenant()).get_metric_ids_for_date(NO_DEADLINE, date, max_metrics as usize).unwrap();
            let mut want = Set::default();
            series.iter().flatten().for_each(|(_, metric_id)| want.add(*metric_id));
            assert_eq!(got.len(), want.len());
            assert!(got == want, "unexpected metric ids for the date {date}");
        };
        if disable_per_day_index {
            // Check that all the metrics are found in global index
            assert_metric_ids(GLOBAL_INDEX_DATE, METRICS_PER_DAY * DAYS, &series);
        } else {
            // Check that all the metrics are found for all the days.
            for (date, series) in dates.zip(&series) {
                assert_metric_ids(date, METRICS_PER_DAY, std::slice::from_ref(series));
            }
        }

        // Create a filter that will match series that occur across multiple days
        let tfs = new_tfs(&[(b"constant", b"const", false, false)]);
        let count = |min_timestamp| {
            let tr = TimeRange { min_timestamp, max_timestamp: TIMESTAMP };
            let tsids = db.search_tsids(NO_DEADLINE, &no_trace(), &[Arc::clone(&tfs)], tr, 100_000).unwrap();
            assert!(tsids.is_sorted());
            tsids.len() as u64
        };
        // Perform a search within a day. This should return the metrics for the day.
        let want = if disable_per_day_index { DAYS * METRICS_PER_DAY } else { METRICS_PER_DAY };
        assert_eq!(count(TIMESTAMP - 2 * MSEC_PER_HOUR - 1), want);
        // Perform a search across all the days, should match all metrics.
        assert_eq!(count(TIMESTAMP - MSEC_PER_DAY * DAYS as i64), METRICS_PER_DAY * DAYS);
    }
}

#[test]
fn index_db_delete_series() {
    for disable_per_day_index in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let first_timestamp = date_timestamp("20260101");
        let tr = TimeRange {
            min_timestamp: first_timestamp,
            max_timestamp: first_timestamp + DAYS as i64 * MSEC_PER_DAY - 1,
        };
        let db = TestIndexDb::open(&dir, first_timestamp, new_test_env(disable_per_day_index));
        let first_date = tr.date_range().0;
        let series =
            register_test_series(&db, first_date..first_date + DAYS, |metric| format!("testMetric_{metric:03}"));

        let search_metric_names = |db: &IndexDb, tfs: &Arc<TagFilters>| {
            let names = db.search_metric_names(NO_DEADLINE, &no_trace(), &[Arc::clone(tfs)], tr, 1_000_000_000);
            let mut mn = MetricName::default();
            let mut names: Vec<_> = names
                .unwrap()
                .iter()
                .map(|name| {
                    mn.unmarshal(name).unwrap();
                    mn.to_string()
                })
                .collect();
            names.sort_unstable();
            names
        };
        let tfs = new_tfs(&[(b"__name__", b".*", false, true)]);
        let mut want: Vec<_> = series.iter().flatten().map(|(mn, _)| mn.to_string()).collect();
        want.sort_unstable();
        assert_eq!(search_metric_names(&db, &tfs), want);

        let deleted = db.delete_series(NO_DEADLINE, &no_trace(), &[Arc::clone(&tfs)], 1_000_000_000).unwrap();
        let (mut got, mut want) = (Vec::new(), series.iter().flatten().map(|(_, id)| *id).collect::<Vec<_>>());
        deleted.append_to(&mut got);
        want.sort_unstable();
        assert_eq!(got, want);
        assert_eq!(search_metric_names(&db, &tfs), [""; 0]);

        // The series remain deleted after the restart.
        let db = db.reopen(new_test_env(disable_per_day_index));
        assert!(*db.deleted_metric_ids() == *deleted);
        assert_eq!(search_metric_names(&db, &tfs), [""; 0]);
    }
}

#[test]
fn metrics_and_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let db = TestIndexDb::open(&dir, TIMESTAMP, new_test_env(false));
    register_test_series(&db, BASE_DATE - 4..=BASE_DATE, |_| "testMetric".to_owned());
    let mut is = db.index_search(tenant());
    let mut mn = MetricName { tenant: tenant(), metric_group: b"testMetric".to_vec(), ..MetricName::default() };
    mn.add_tag("missing", "tag");
    let tsid = get_or_create_tsid(&mut is, &mn, BASE_DATE);
    assert!(is.has_date_metric_id(BASE_DATE, tsid.metric_id), "the entry must be cached before it becomes searchable");
    assert!(!is.has_date_metric_id(BASE_DATE + 1, tsid.metric_id));
    assert!(!is.has_metric_id(tsid.metric_id), "the global index must be empty");
    drop(is);

    let mut m = IndexDbMetrics::default();
    db.update_metrics(&mut m);
    assert_eq!(m.date_metric_id_cache_size, DAYS * METRICS_PER_DAY + 1);
    assert!(m.index_blocks_with_metric_ids_processed > 0);
    assert!(m.table_metrics.items_added > 0 && m.tag_filters_to_metric_ids_cache_resets > 0);

    let snapshot = dir.path().join("snapshot");
    assert!(db.create_snapshot_at(&|| anyhow::bail!("canceled"), &dir.path().join("canceled")).is_err());
    db.create_snapshot_at(NO_DEADLINE, &snapshot).unwrap();
    let db = IndexDb::must_open(1, db.tr, "snapshot", &snapshot, Arc::new(new_test_env(false)), false);
    assert_eq!(db.get_series_count(NO_DEADLINE, tenant()).unwrap(), DAYS * METRICS_PER_DAY + 1);
    let mut is = db.index_search(tenant());
    assert!(is.has_date_metric_id(BASE_DATE, tsid.metric_id));
    assert_eq!(is.search_tsid(BASE_DATE, tsid.metric_id), Some(tsid));
    drop(is);
    db.must_close();
}

/// The index must work as a part of a partition: it is opened, flushed, closed and queried via the partition.
#[test]
fn partition_with_index() {
    use crate::storage::partition::{Partition, PartitionEnv, PartitionMetrics};
    use crate::storage::partition_search::PartitionSearch;
    use crate::storage::raw_row::RawRow;

    let dir = tempfile::tempdir().unwrap();
    let paths = ["small", "big", "indexdb"].map(|name| dir.path().join(name));
    let index_env = Arc::new(new_test_env(false));
    let retention_msecs = clock::now_millis();
    let env = Arc::new(PartitionEnv { retention_msecs, is_read_only: Arc::clone(&index_env.is_read_only) });
    let opener = || IndexDb::opener(&index_env);
    let pt = Partition::must_create(TIMESTAMP, &paths[0], &paths[1], &paths[2], Arc::clone(&env), opener());
    assert_eq!((pt.idb().id(), pt.idb().name()), (pt.time_range().min_timestamp as u64, "2019_10"));
    for i in 0..10 {
        let mut mn = MetricName { tenant: tenant(), metric_group: b"metric".to_vec(), ..MetricName::default() };
        mn.add_tag("i", format!("{i}"));
        let tsid = get_or_create_tsid(&mut pt.idb().index_search(tenant()), &mn, BASE_DATE);
        pt.add_rows(&[RawRow { tsid, timestamp: TIMESTAMP, value: 1.0, precision_bits: 64 }]);
    }
    pt.debug_flush();
    let tr = TimeRange { min_timestamp: TIMESTAMP, max_timestamp: TIMESTAMP };
    let all = [new_tfs(&[(b"", b"metric", false, false)])];
    let count_blocks = |pt: &Partition<IndexDb>, tsids: Vec<Tsid>| {
        let mut pts = PartitionSearch::new(pt, &Arc::new(tsids), tr).unwrap();
        std::iter::from_fn(|| pts.next_block().unwrap().then_some(())).count()
    };
    let tsids = pt.idb().search_tsids(NO_DEADLINE, &no_trace(), &all, tr, 100).unwrap();
    assert_eq!(count_blocks(&pt, tsids.clone()), 10);

    // Samples of deleted series aren't visible.
    pt.idb().delete_series(NO_DEADLINE, &no_trace(), &[new_tfs(&[(b"i", b"[0-2]", false, true)])], 100).unwrap();
    assert_eq!(count_blocks(&pt, tsids.clone()), 7);
    let mut m = PartitionMetrics::default();
    pt.update_metrics(&mut m);
    assert!(m.index_db_metrics.table_metrics.items_added > 0);
    pt.must_close();

    let paths = [pt.small_parts_path(), pt.big_parts_path(), pt.index_db_parts_path()];
    let pt = Partition::must_open(paths[0], paths[1], paths[2], env, opener());
    assert_eq!(count_blocks(&pt, tsids), 7);
    assert_eq!(pt.idb().search_tsids(NO_DEADLINE, &no_trace(), &all, tr, 100).unwrap().len(), 7);
    pt.must_close();
}

/// Other threads add rows without waiting for the entries once the id is in the cache.
#[test]
fn ids_are_cached_after_adding_their_entries() {
    let tsid = Tsid { metric_id: 123, ..Tsid::default() };
    for disable_per_day_index in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let db = TestIndexDb::open(&dir, TIMESTAMP, new_test_env(disable_per_day_index));
        let is_cached =
            || db.metric_id_cache.has(tsid.metric_id) || db.date_metric_id_cache.has(BASE_DATE, tsid.metric_id);
        let create = |metric_name: &[u8]| {
            if disable_per_day_index {
                db.create_global_indexes(&tsid, metric_name);
            } else {
                db.create_per_day_indexes(BASE_DATE, &tsid, metric_name);
            }
        };

        // The registration is interrupted by the invalid name before the entries are added.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| create(b"")));
        assert!(result.is_err());
        assert!(!is_cached(), "disable_per_day_index={disable_per_day_index}");

        let mn = MetricName { tenant: tenant(), metric_group: b"metric".to_vec(), ..MetricName::default() };
        let mut metric_name = Vec::new();
        mn.marshal(&mut metric_name);
        create(&metric_name);
        assert!(is_cached(), "disable_per_day_index={disable_per_day_index}");
    }
}
