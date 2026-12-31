//! Searches in the index must not allocate per scanned row. The allocation counter needs a separate binary.
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;

use esm_cache::workingsetcache::Cache;
use esm_runtime::querytracer::Tracer;
use esm_storage::storage::TenantToken;
use esm_storage::storage::index_db::{IndexDb, IndexDbEnv, generate_tsid};
use esm_storage::storage::metric_name::MetricName;
use esm_storage::storage::partition::PartitionIndex;
use esm_storage::storage::tag_filters::TagFilters;
use esm_storage::storage::time::{MSEC_PER_DAY, TimeRange};
use esm_storage::tenant::Tenant;

/// The single-node server ignores it.
fn tenant() -> Tenant {
    TenantToken { account_id: 12, project_id: 34 }.into()
}

struct CountingAllocator;

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: all the calls are forwarded to the system allocator unchanged.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.set(ALLOCATIONS.get() + 1);
        // SAFETY: the caller upholds the contract of `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` was allocated by `System` with the same layout.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

const SERIES: usize = 20_000;
/// 2025-03-17T00:00:00Z
const TIMESTAMP: i64 = 1_742_169_600_000;
const DATE: u64 = (TIMESTAMP / MSEC_PER_DAY) as u64;

fn new_filters(filters: &[(&str, &str, bool, bool)]) -> [Arc<TagFilters>; 1] {
    let mut tfs = TagFilters::new(tenant());
    for &(key, value, is_negative, is_regexp) in filters {
        tfs.add(key.as_bytes(), value.as_bytes(), is_negative, is_regexp).unwrap();
    }
    [Arc::new(tfs)]
}

/// Returns the number of allocations made by `f` for the second time, when the buffers and the caches are warm.
fn count_allocations(mut f: impl FnMut()) -> usize {
    f();
    let start = ALLOCATIONS.get();
    f();
    ALLOCATIONS.get() - start
}

#[test]
fn searches_do_not_allocate_per_row() {
    let dir = tempfile::tempdir().unwrap();
    let tr = TimeRange::from_partition_timestamp(TIMESTAMP);
    let env = IndexDbEnv::new(false, 0, Arc::default(), Cache::new(64 << 20), Cache::new(64 << 20));
    let db = IndexDb::must_open(1, tr, "test", dir.path(), Arc::new(env), false);
    let mut series = Vec::new();
    for i in 0..SERIES {
        let mut mn = MetricName { tenant: tenant(), metric_group: b"metric".to_vec(), ..MetricName::default() };
        mn.add_tag("instance", format!("host-{i}"));
        mn.add_tag("job", "job");
        let mut name = Vec::new();
        mn.marshal(&mut name);
        let tsid = generate_tsid(&mn);
        db.create_all_indexes(DATE, &tsid, &name);
        series.push((name, tsid));
    }
    db.debug_flush();

    let mut is = db.index_search(tenant());
    let mut name = Vec::new();
    let lookups = count_allocations(|| {
        for (metric_name, tsid) in &series {
            assert_eq!(is.get_tsid_by_metric_name(metric_name, DATE), Some(*tsid));
            assert_eq!(is.search_tsid(DATE, tsid.metric_id), Some(*tsid));
            assert!(is.has_date_metric_id(DATE, tsid.metric_id));
            name.clear();
            assert!(is.search_metric_name(&mut name, DATE, tsid.metric_id));
        }
    });
    drop(is);
    assert!(lookups < SERIES / 100, "too many allocations for lookups: {lookups}");

    let ctx = &|| Ok(());
    let qt = Tracer::new(false, format_args!(""));
    let tr = TimeRange { min_timestamp: TIMESTAMP, max_timestamp: TIMESTAMP };
    let mut n = 0;
    let searches = count_allocations(|| {
        // Every search has unique filters, so the cache for filters isn't used.
        n += 1;
        let unique = format!("{n}");
        for filters in [
            &[("instance", "host-.*[0-9]", false, true), ("job", unique.as_str(), true, false)][..],
            &[("job", "job", false, false), ("instance", "host-[0-9]+", false, true), ("x", &unique, true, false)],
        ] {
            assert_eq!(db.search_tsids(ctx, &qt, &new_filters(filters), tr, SERIES).unwrap().len(), SERIES);
        }
        let tfss = new_filters(&[("job", "j.*", false, true), ("x", &unique, true, false)]);
        assert_eq!(db.search_label_names(ctx, &qt, tenant(), &tfss, tr, 100, SERIES).unwrap().len(), 3);
        assert_eq!(db.search_label_values(ctx, &qt, tenant(), b"job", &tfss, tr, 100, SERIES).unwrap().len(), 1);
        assert_eq!(db.search_label_names(ctx, &qt, tenant(), &[], tr, 100, SERIES).unwrap().len(), 3);
        assert_eq!(db.get_series_count(ctx, tenant()).unwrap(), SERIES as u64);
    });
    assert!(searches < SERIES / 10, "too many allocations for searches: {searches}");
    println!("allocations: {lookups} for lookups, {searches} for searches");
    db.must_close();
}
