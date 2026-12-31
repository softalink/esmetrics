//! Helpers for storage tests. They are used by unit tests and by integration tests, so they rely only on public API.
#![allow(dead_code, reason = "every test binary uses only a part of helpers")]
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result, ensure};
use esm_cache::workingsetcache::Cache;
use esm_fs::fs;
use esm_runtime::clock;
use esm_runtime::querytracer::Tracer;
use esm_storage::storage::block::Block;
use esm_storage::storage::index_db::{IndexDb, IndexDbEnv};
use esm_storage::storage::index_key::NS_PREFIX_DELETED_METRIC_ID;
use esm_storage::storage::metric_name::{MetricName, marshal_metric_name_raw};
use esm_storage::storage::partition::{CancelCheck, PartitionIndex};
use esm_storage::storage::tag_filters::TagFilters;
use esm_storage::storage::time::{MSEC_PER_DAY, TimeRange};
use esm_storage::storage::{MetricRow, OpenOptions, Search, Storage, TenantToken};
use esm_storage::tenant::Tenant;
use esm_util::uint64set::Set;

use super::go_rand::Rand;

/// `defaultPrecisionBits` from Go tests.
pub const DEFAULT_PRECISION_BITS: u8 = 4;
pub const NO_DEADLINE: CancelCheck<'static> = &|| Ok(());
/// The limit for the number of results, which is never reached.
pub const NO_LIMIT: usize = 1_000_000_000;

pub fn no_trace() -> Tracer {
    Tracer::new(false, format_args!(""))
}

/// The number of days since the Unix epoch. `month` and `day` may be out of range as in Go's `time.Date`.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = year + (month - 1).div_euclid(12);
    let month = (month - 1).rem_euclid(12) + 1;
    let y = if month <= 2 { year - 1 } else { year };
    let yoe = y.rem_euclid(400);
    let doy = (153 * ((month + 9) % 12) + 2) / 5;
    y.div_euclid(400) * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468 + day - 1
}

/// Returns the timestamp in milliseconds for the start of the given day.
pub fn date(year: i64, month: i64, day: i64) -> i64 {
    days_from_civil(year, month, day) * MSEC_PER_DAY
}

/// Returns (year, month, day) of the timestamp in milliseconds.
pub fn civil(timestamp: i64) -> (i64, i64, i64) {
    let s = esm_storage::storage::time::timestamp_to_human_readable_format(timestamp);
    let mut parts = s[..10].split('-').map(|part| part.parse().unwrap());
    (parts.next().unwrap(), parts.next().unwrap(), parts.next().unwrap())
}

pub fn time_range(min_timestamp: i64, max_timestamp: i64) -> TimeRange {
    TimeRange { min_timestamp, max_timestamp }
}

/// Returns the time range for days from `min_date` to `max_date` inclusive.
pub fn days(min_date: (i64, i64, i64), max_date: (i64, i64, i64)) -> TimeRange {
    time_range(date(min_date.0, min_date.1, min_date.2), date(max_date.0, max_date.1, max_date.2) + MSEC_PER_DAY - 1)
}

/// Whether the tests run for the cluster version.
pub const HAS_TENANTS: bool = Tenant::SIZE != 0;

/// The same tenant is returned for all the ids in the single-node version.
pub fn tenant_with_ids(account_id: u32, project_id: u32) -> Tenant {
    TenantToken { account_id, project_id }.into()
}

/// The tenant of the test data.
pub fn tenant() -> Tenant {
    tenant_with_ids(12, 34)
}

pub fn metric_name(group: &str, tags: &[(&str, &str)]) -> MetricName {
    let mut mn = MetricName { tenant: tenant(), metric_group: group.as_bytes().to_vec(), ..MetricName::default() };
    tags.iter().for_each(|(key, value)| mn.add_tag(key, value));
    mn
}

/// `MetricName.marshalRaw` from Go tests. Unlike the function for production, it doesn't skip empty values.
pub fn marshal_raw(mn: &MetricName) -> Vec<u8> {
    let mut mn = mn.clone();
    mn.sort_tags();
    let mut dst = Vec::new();
    marshal_metric_name_raw(&mut dst, mn.tenant, []);
    let mut push = |s: &[u8]| {
        dst.extend_from_slice(&(s.len() as u16).to_be_bytes());
        dst.extend_from_slice(s);
    };
    push(b"");
    push(&mn.metric_group);
    for tag in &mn.tags {
        push(&tag.key);
        push(&tag.value);
    }
    dst
}

pub fn metric_row(group: &str, tags: &[(&str, &str)], timestamp: i64, value: f64) -> MetricRow {
    tenant_metric_row(tenant(), group, tags, timestamp, value)
}

pub fn tenant_metric_row(tenant: Tenant, group: &str, tags: &[(&str, &str)], timestamp: i64, value: f64) -> MetricRow {
    let mn = MetricName { tenant, ..metric_name(group, tags) };
    MetricRow { metric_name_raw: marshal_raw(&mn), timestamp, value }
}

/// `testGenerateMetricRowsWithPrefix` from Go tests.
pub fn generate_metric_rows(rng: &mut Rand, rows: usize, prefix: &str, tr: TimeRange) -> Vec<MetricRow> {
    let tags = [("job", "webservice"), ("instance", "1.2.3.4")];
    let new_row = |i| {
        let timestamp = rng.int63n(tr.max_timestamp - tr.min_timestamp) + tr.min_timestamp;
        let value = rng.norm_float64() * 1e6;
        metric_row(&format!("{prefix}_{i}"), &tags, timestamp, value)
    };
    (0..rows).map(new_row).collect()
}

/// Key, value, is_negative, is_regexp.
pub type Filter<'a> = (&'a str, &'a str, bool, bool);

pub fn tag_filters(filters: &[Filter<'_>]) -> Arc<TagFilters> {
    tenant_tag_filters(tenant(), filters)
}

pub fn tenant_tag_filters(tenant: Tenant, filters: &[Filter<'_>]) -> Arc<TagFilters> {
    let mut tfs = TagFilters::new(tenant);
    for &(key, value, is_negative, is_regexp) in filters {
        tfs.add(key.as_bytes(), value.as_bytes(), is_negative, is_regexp).unwrap();
    }
    Arc::new(tfs)
}

/// Filters by the regexp for the metric group.
pub fn name_filter(re: &str) -> [Arc<TagFilters>; 1] {
    [tag_filters(&[("", re, false, true)])]
}

pub fn sorted_strings(items: Vec<Vec<u8>>) -> Vec<String> {
    let mut items: Vec<_> = items.into_iter().map(|item| String::from_utf8(item).unwrap()).collect();
    items.sort_unstable();
    items
}

pub fn sorted(mut items: Vec<String>) -> Vec<String> {
    items.sort_unstable();
    items
}

/// Returns metric groups from the marshaled metric names.
pub fn metric_groups(names: Vec<Vec<u8>>) -> Vec<String> {
    let mut mn = MetricName::default();
    let groups = names.into_iter().map(|name| {
        mn.unmarshal(&name).unwrap();
        mn.metric_group.clone()
    });
    sorted_strings(groups.collect())
}

/// Returns sorted metric groups of the series matching the regexp.
pub fn search_metric_groups(s: &Storage, re: &str, tr: TimeRange) -> Vec<String> {
    metric_groups(s.search_metric_names(NO_DEADLINE, &no_trace(), &name_filter(re), tr, NO_LIMIT).unwrap())
}

pub fn search_label_names(s: &Storage, tfss: &[Arc<TagFilters>], tr: TimeRange) -> Vec<String> {
    sorted_strings(s.search_label_names(NO_DEADLINE, &no_trace(), tenant(), tfss, tr, NO_LIMIT, NO_LIMIT).unwrap())
}

pub fn search_label_values(s: &Storage, name: &str, tfss: &[Arc<TagFilters>], tr: TimeRange) -> Vec<String> {
    let name = name.as_bytes();
    sorted_strings(
        s.search_label_values(NO_DEADLINE, &no_trace(), tenant(), name, tfss, tr, NO_LIMIT, NO_LIMIT).unwrap(),
    )
}

pub fn search_tag_value_suffixes(s: &Storage, prefix: &str, tr: TimeRange) -> Vec<String> {
    let suffixes =
        s.search_tag_value_suffixes(NO_DEADLINE, &no_trace(), tenant(), tr, b"", prefix.as_bytes(), b'.', NO_LIMIT);
    sorted_strings(suffixes.unwrap())
}

pub fn search_graphite_paths(s: &Storage, query: &str, tr: TimeRange) -> Vec<String> {
    sorted_strings(s.search_graphite_paths(NO_DEADLINE, &no_trace(), tenant(), tr, query.as_bytes(), NO_LIMIT).unwrap())
}

/// Returns the number of names of all time series within the given time range.
pub fn count_all_metric_names(s: &Storage, tr: TimeRange) -> usize {
    s.search_metric_names(NO_DEADLINE, &no_trace(), &name_filter(".*"), tr, NO_LIMIT).unwrap().len()
}

/// Returns the number of ids of the series matching the regexp within the given time range.
pub fn count_metric_ids(s: &Storage, re: &str, tr: TimeRange) -> usize {
    let tfss = name_filter(re);
    let search = |qt: &Tracer, idb: &IndexDb, tr| idb.search_metric_ids(NO_DEADLINE, qt, &tfss, tr, NO_LIMIT);
    let mut all = Set::default();
    s.search_index_dbs(&no_trace(), tr, search).unwrap().iter().for_each(|metric_ids| all.union(metric_ids));
    all.len()
}

fn sort_metric_rows(mrs: &mut [MetricRow]) {
    mrs.sort_by(|a, b| (&a.metric_name_raw, a.timestamp).cmp(&(&b.metric_name_raw, b.timestamp)));
}

/// Returns all the rows of the matching series sorted by the metric name and the timestamp.
pub fn search_rows(s: &Storage, tr: TimeRange, tfss: &[Arc<TagFilters>]) -> Result<Vec<MetricRow>> {
    let mut search = Search::new(NO_DEADLINE, &no_trace(), s, tfss, tr, 100_000)?;
    let mut rows = Vec::new();
    let mut mn = MetricName::default();
    while search.next_metric_block(NO_DEADLINE)? {
        let mut b = Block::default();
        search.block_ref().unwrap().must_read_block(&mut b);
        b.unmarshal_data().context("cannot unmarshal block")?;
        let (mut timestamps, mut values) = (Vec::new(), Vec::new());
        b.append_rows_with_time_range_filter(&mut timestamps, &mut values, tr);
        mn.unmarshal(search.metric_name()).context("cannot unmarshal MetricName")?;
        let metric_name_raw = marshal_raw(&mn);
        let new_row = |(timestamp, value)| MetricRow { metric_name_raw: metric_name_raw.clone(), timestamp, value };
        rows.extend(timestamps.into_iter().zip(values).map(new_row));
    }
    sort_metric_rows(&mut rows);
    Ok(rows)
}

/// `testAssertSearchResult` from Go tests.
pub fn check_search_result(s: &Storage, tr: TimeRange, tfss: &[Arc<TagFilters>], want: &[MetricRow]) -> Result<()> {
    let got = search_rows(s, tr, tfss).context("search error")?;
    let mut want = want.to_vec();
    sort_metric_rows(&mut want);
    ensure!(got.len() == want.len(), "unexpected number of rows found; got {}; want {}", got.len(), want.len());
    for (got, want) in got.iter().zip(&want) {
        let is_equal = got.metric_name_raw == want.metric_name_raw
            && got.timestamp == want.timestamp
            && (got.value - want.value).abs() <= 1e-4;
        ensure!(is_equal, "unexpected row found; got {got}; want {want}");
    }
    Ok(())
}

/// Returns the number of rows in all the blocks of the matching series.
pub fn count_rows(s: &Storage, tr: TimeRange, tfss: &[Arc<TagFilters>]) -> usize {
    let mut search = Search::new(NO_DEADLINE, &no_trace(), s, tfss, tr, 100_000).unwrap();
    let mut n = 0;
    while search.next_metric_block(NO_DEADLINE).unwrap() {
        n += search.block_ref().unwrap().rows_count();
    }
    n
}

pub fn delete_series(s: &Storage, tfss: &[Arc<TagFilters>]) -> usize {
    s.delete_series(NO_DEADLINE, &no_trace(), tfss, NO_LIMIT).unwrap()
}

pub fn metrics(s: &Storage) -> esm_storage::storage::Metrics {
    let mut m = esm_storage::storage::Metrics::default();
    s.update_metrics(&mut m);
    m
}

pub fn create_empty_indexdb(path: &Path) {
    std::fs::create_dir_all(path).unwrap();
    std::fs::write(path.join("parts.json"), "[]").unwrap();
}

/// Converts indexes of partitions into a legacy index. The original indexes are removed.
///
/// Each invocation of this function creates a new legacy index in `indexdb` directory of the storage.
/// The function keeps only 2 most recent indexes there. It also deletes all persistent caches.
pub fn convert_to_legacy(s: Arc<Storage>, disable_per_day_index: bool) -> Arc<Storage> {
    convert_to_legacy_with_filters(s, disable_per_day_index, &name_filter(".*"))
}

/// The same for the series matching any of `tfss`, which may belong to different tenants.
pub fn convert_to_legacy_with_filters(
    s: Arc<Storage>,
    disable_per_day_index: bool,
    tfss: &[Arc<TagFilters>],
) -> Arc<Storage> {
    // Stop storage, move legacy indexes to a temporary directory, delete all caches,
    // and re-open the storage only with indexes of partitions.
    let path = s.path().to_owned();
    s.must_close();
    let opts = OpenOptions { disable_per_day_index, ..OpenOptions::default() };
    let legacy_path = path.join("indexdb");
    let tmp_path = path.join("indexdb-legacy");
    fs::must_mkdir_if_not_exist(&legacy_path);
    std::fs::rename(&legacy_path, &tmp_path).unwrap();
    fs::must_remove_dir(path.join("cache"));
    let s = Storage::must_open(&path, opts.clone());

    let id = clock::now_nanos() as u64;
    let name = format!("{id:016X}");
    let tr = time_range(0, i64::MAX);
    create_empty_indexdb(&tmp_path.join(&name));
    let is_read_only = Arc::new(AtomicBool::new(false));
    let env = IndexDbEnv::new(disable_per_day_index, 0, is_read_only, Cache::new(1234), Cache::new(1234));
    let legacy = IndexDb::must_open(id, tr, &name, &tmp_path.join(&name), Arc::new(env), false);
    tfss.iter().for_each(|tfs| copy_index_entries(&s, &legacy, tfs));
    legacy.must_close();

    // Stop storage, delete indexes of partitions and caches, move the legacy directory to its original location.
    s.must_close();
    fs::must_remove_dir(path.join("data").join("indexdb"));
    fs::must_remove_dir(path.join("cache"));
    std::fs::rename(&tmp_path, &legacy_path).unwrap();
    let mut names: Vec<_> = fs::must_read_dir(&legacy_path).iter().map(|entry| entry.file_name()).collect();
    names.sort();
    names[..names.len().saturating_sub(2)].iter().for_each(|name| fs::must_remove_dir(legacy_path.join(name)));
    Storage::must_open(&path, opts)
}

fn copy_index_entries(s: &Storage, legacy: &IndexDb, tfs: &Arc<TagFilters>) {
    let tfss = [Arc::clone(tfs)];
    let mut seen_metric_ids = HashSet::new();
    let mut seen_dates = HashSet::new();
    for ptw in s.table().get_all_partitions() {
        let idb = ptw.idb();
        let tr = idb.time_range();
        for ts in (tr.min_timestamp..tr.max_timestamp).step_by(MSEC_PER_DAY as usize) {
            let date = (ts / MSEC_PER_DAY) as u64;
            let day = time_range(ts, ts + MSEC_PER_DAY - 1);
            for tsid in idb.search_tsids(NO_DEADLINE, &no_trace(), &tfss, day, NO_LIMIT).unwrap() {
                let mut name = Vec::new();
                assert!(
                    idb.search_metric_name(&mut name, tsid.tenant, date, tsid.metric_id, false),
                    "missing name for {tsid:?}"
                );
                // Only one of the indexes is enabled.
                if seen_metric_ids.insert(tsid.metric_id) {
                    legacy.create_global_indexes(&tsid, &name);
                }
                if seen_dates.insert((date, tsid.metric_id)) {
                    legacy.create_per_day_indexes(date, &tsid, &name);
                }
            }
        }
        let mut deleted = Vec::new();
        idb.deleted_metric_ids().append_to(&mut deleted);
        let items: Vec<_> =
            deleted.iter().map(|id| [&[NS_PREFIX_DELETED_METRIC_ID][..], &id.to_be_bytes()].concat()).collect();
        legacy.table().add_items(items.iter().map(Vec::as_slice));
    }
}

/// Returns the sorted paths inside `root` relative to it. The paths inside `ignored` are omitted.
pub fn list_dir_entries(root: &Path, ignored: Option<&Path>) -> Vec<std::path::PathBuf> {
    let mut paths = Vec::new();
    let mut dirs = vec![root.to_owned()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::must_read_dir(&dir) {
            let path = entry.path();
            if ignored == Some(&path) {
                continue;
            }
            paths.push(path.strip_prefix(root).unwrap().to_owned());
            if entry.file_type().unwrap().is_dir() {
                dirs.push(path);
            }
        }
    }
    paths.sort();
    paths
}
