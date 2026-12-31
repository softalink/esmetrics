//! Prefilling of the index for the next day with several tenants. The fake clock is process-wide, so this is a separate
//! binary.
extern crate esm_storage_cluster as esm_storage;

use std::sync::Arc;
use std::time::Duration;

use esm_runtime::clock::{self, FakeClock};
use esm_storage_cluster::storage::partition::PartitionIndex;
use esm_storage_cluster::storage::time::MSEC_PER_DAY;
use esm_storage_cluster::storage::{OpenOptions, Storage};

#[path = "../../esm-storage/src/go_rand.rs"]
mod go_rand;
#[path = "../../esm-storage/tests/testutil/mod.rs"]
mod testutil;

use testutil::*;

const TENANTS: [(u32, u32); 3] = [(0, 0), (0, 1), (5, 0)];
const SERIES_PER_TENANT: usize = 200;

/// Adds a row for every series at the current time. The names are the same for all the tenants.
fn add_rows(s: &Storage) {
    let now = clock::now_millis();
    let rows: Vec<_> = (0..SERIES_PER_TENANT)
        .flat_map(|n| TENANTS.map(|(a, p)| (n, tenant_with_ids(a, p))))
        .map(|(n, tenant)| tenant_metric_row(tenant, &format!("metric_{n}"), &[], now, 1.0))
        .collect();
    s.add_rows(&rows, 64);
    s.debug_flush();
}

/// Returns the number of series in the per-day index for `date` by tenant.
fn count_series(s: &Storage, date: u64) -> Vec<usize> {
    let start = date as i64 * MSEC_PER_DAY;
    let count = |(a, p)| {
        let tfss = [tenant_tag_filters(tenant_with_ids(a, p), &[("", "metric_.*", false, true)])];
        let tr = time_range(start, start + MSEC_PER_DAY - 1);
        s.search_tsids(NO_DEADLINE, &no_trace(), &tfss, tr, NO_LIMIT).unwrap().len()
    };
    TENANTS.map(count).to_vec()
}

#[test]
fn next_day_index_is_prefilled_for_every_tenant() {
    let clock = FakeClock::install((date(2024, 1, 10) + 23 * 3600 * 1000 + 30_000) * 1_000_000);
    let dir = tempfile::tempdir().unwrap();
    let open = || -> Arc<Storage> { Storage::must_open(dir.path(), OpenOptions::default()) };
    let mut s = open();
    let sleep = |s: &Storage, secs: u64| {
        for _ in 0..secs / 10 {
            clock.advance(Duration::from_secs(10));
            s.run_due_tasks();
        }
    };
    let today = (clock::now_millis() / MSEC_PER_DAY) as u64;
    // The share of the registered series increases during the hour.
    for i in 0..11 {
        add_rows(&s);
        sleep(&s, 300);
        if i == 5 {
            // The ids are saved and loaded.
            let ids = s.next_day_metric_ids().metric_ids.clone();
            assert!(!ids.is_empty());
            s.must_close();
            s = open();
            assert_eq!(s.next_day_metric_ids().metric_ids, ids);
        }
    }
    add_rows(&s);
    sleep(&s, 240);
    assert_eq!(count_series(&s, today), [SERIES_PER_TENANT; 3]);
    let prefilled = count_series(&s, today + 1);
    assert!(prefilled.iter().all(|&n| n > SERIES_PER_TENANT / 2 && n < SERIES_PER_TENANT + 1), "{prefilled:?}");
    // Every id in the set has an entry of its tenant.
    assert_eq!(s.next_day_metric_ids().metric_ids.len(), prefilled.iter().sum::<usize>());

    // After midnight the entries for the rest of the series are added, and no series is created again.
    let created = metrics(&s).new_timeseries_created;
    sleep(&s, 120);
    assert_eq!((clock::now_millis() / MSEC_PER_DAY) as u64, today + 1);
    for _ in 0..2 {
        add_rows(&s);
        assert_eq!(count_series(&s, today + 1), [SERIES_PER_TENANT; 3]);
    }
    assert_eq!(metrics(&s).new_timeseries_created, created);
    let ptw = s.table().must_get_partition(clock::now_millis());
    assert!(ptw.idb().deleted_metric_ids().is_empty());
    drop(ptw);
    s.must_close();
}
