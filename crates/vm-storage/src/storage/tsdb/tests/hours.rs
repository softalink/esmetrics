use std::time::Instant;

use parking_lot::RwLock;

use super::*;
use crate::storage::metric_row::split_metric_name_raw;
use crate::storage::time::MSEC_PER_HOUR;
use crate::storage::tsdb::insert::Sample;
use crate::tenant::{Tenant, TenantSets};

fn set(metric_ids: &[u64]) -> Set {
    let mut s = Set::default();
    s.add_multi(metric_ids);
    s
}

/// The tenants of [`PENDING`] in the cluster version of the Go test. The other ids have another one.
fn tenant_of(metric_id: u64) -> Tenant {
    match metric_id {
        343 | 32424 => tenant_with_ids(123, 431),
        8293432 => tenant_with_ids(1, 2),
        _ => tenant(),
    }
}

fn hour_metric_ids(metric_ids: &[u64], hour: u64) -> HourMetricIds {
    let mut by_tenant = TenantSets::default();
    metric_ids.iter().for_each(|&metric_id| by_tenant.add(tenant_of(metric_id), metric_id));
    HourMetricIds { metric_ids: set(metric_ids), by_tenant, hour, idb_id: 0 }
}

/// Opens a storage with the given pending ids and with the given ids for the current hour.
fn new_storage(dir: &Path, pending: &[u64], hm_curr: &HourMetricIds) -> Arc<Storage> {
    let s = open(dir);
    let HourMetricIds { metric_ids, by_tenant, .. } = hour_metric_ids(pending, 0);
    *s.pending_hour_entries.lock() = PendingHourEntries { metric_ids, by_tenant };
    *s.curr_hour_metric_ids.write() = Arc::new(hm_curr.clone());
    s
}

const PENDING: [u64; 3] = [343, 32424, 8293432];

fn check(name: &str, pending: &[u64], hour: u64, orig_hour: u64, orig: &[u64], want_curr: &[u64]) {
    let dir = tempfile::tempdir().unwrap();
    let hm_orig = hour_metric_ids(orig, orig_hour);
    let s = new_storage(dir.path(), pending, &hm_orig);
    s.update_curr_hour_metric_ids(hour);

    let hm_curr = s.curr_hour_metric_ids();
    assert_eq!(hm_curr.hour, hour, "{name}");
    assert_eq!(hm_curr.metric_ids, set(want_curr), "{name}: unexpected ids for the current hour");
    assert_eq!(hm_curr.by_tenant, hour_metric_ids(want_curr, hour).by_tenant, "{name}: unexpected ids by tenant");
    let hm_prev = s.prev_hour_metric_ids.read().clone();
    if hour == orig_hour {
        assert!(hm_prev.metric_ids.is_empty(), "{name}: ids for the previous hour aren't empty");
    } else {
        assert_eq!(*hm_prev, hm_orig, "{name}");
    }
    assert!(s.pending_hour_entries.lock().metric_ids.is_empty(), "{name}");
    s.must_close();
}

#[test]
fn update_curr_hour_metric_ids() {
    let now_hour = fasttime::unix_hour();
    // The hour, which isn't the first one of the day.
    let hour = if now_hour.is_multiple_of(24) { now_hour + 1 } else { now_hour };
    let start_of_day = now_hour - now_hour % 24;
    let all = [&PENDING[..], &[12, 34]].concat();

    check("empty_pending_metric_ids_stale_curr_hour", &[], hour, hour - 1, &[12, 34], &[]);
    check("empty_pending_metric_ids_valid_curr_hour", &[], now_hour, now_hour, &[12, 34], &[12, 34]);
    check("nonempty_pending_metric_ids_stale_curr_hour", &PENDING, hour, hour - 1, &[12, 34], &PENDING);
    check("nonempty_pending_metric_ids_valid_curr_hour", &PENDING, now_hour, now_hour, &[12, 34], &all);
    check(
        "nonempty_pending_metric_ids_valid_curr_hour_start_of_day",
        &PENDING,
        start_of_day,
        start_of_day,
        &[12, 34],
        &all,
    );
    check("nonempty_pending_metric_ids_from_previous_hour_new_day", &PENDING, start_of_day, start_of_day - 1, &[], &[]);
}

#[test]
fn hour_metric_ids_survive_restart() {
    let dir = tempfile::tempdir().unwrap();
    let hour = fasttime::unix_hour();
    let hm = hour_metric_ids(&PENDING, hour);
    new_storage(dir.path(), &[12], &hm).must_close();
    let path = dir.path().join("cache").join(CURR_HOUR_METRIC_IDS_FILENAME);
    // The format is the same as in Go.
    let metric_ids = [hour, 4, 12, 343, 32424, 8293432].map(u64::to_be_bytes).concat();
    let by_tenant = hour_metric_ids(&[12, 343, 32424, 8293432], hour).by_tenant;
    let mut want = std::fs::read(&path).unwrap();
    let (got, tenants) = want.split_at(metric_ids.len());
    assert_eq!(got, metric_ids);
    // The order of the tenants is arbitrary.
    let (tenants, tail) = TenantSets::unmarshal(tenants).unwrap();
    assert_eq!((&tenants, tail), (&by_tenant, &b""[..]));
    let load = |hour| {
        let s = open(&dir.path().join("other"));
        let hm = HourMetricIds::must_load(s.table(), hour, &path);
        s.must_close();
        assert_eq!(hm.by_tenant, if hm.metric_ids.is_empty() { TenantSets::default() } else { by_tenant.clone() });
        hm.metric_ids
    };
    assert_eq!(load(hour), set(&[12, 343, 32424, 8293432]));
    // Stale and corrupted files are ignored.
    assert!(load(hour - 1).is_empty());
    want.push(0);
    for data in [&want[..], &want[..want.len() - 9], &want[..10], b""] {
        std::fs::write(&path, data).unwrap();
        assert!(load(hour).is_empty());
    }
}

/// A block, whose processing starts before midnight and ends after it, mustn't hide the need to register its series
/// in the per-day index for the new day.
#[test]
fn block_finished_after_midnight() {
    let dir = tempfile::tempdir().unwrap();
    let s = open_without_watcher(dir.path());
    let midnight = date(2024, 1, 11);
    let hour = (midnight / MSEC_PER_HOUR) as u64;
    let idb_id = s.table().must_get_partition(midnight).idb().id();
    *s.curr_hour_metric_ids.write() = Arc::new(HourMetricIds { hour: hour - 1, idb_id, ..HourMetricIds::default() });
    let before = metric_row("m", &[("job", "a")], midnight - 1000, 1.0);
    let after = metric_row("m", &[("job", "a")], midnight + 5000, 2.0);

    let mut inserter = s.rows_inserter(DEFAULT_PRECISION_BITS);
    let (labels, metric_group) = split_metric_name_raw(&before.metric_name_raw);
    inserter.add(labels, &[Sample { metric_group, timestamp: before.timestamp, value: before.value }]);
    s.update_curr_hour_metric_ids(hour);
    drop(inserter);
    s.update_curr_hour_metric_ids(hour);

    s.add_rows(std::slice::from_ref(&after), DEFAULT_PRECISION_BITS);
    s.table().debug_flush();
    let new_day = days((2024, 1, 11), (2024, 1, 11));
    check_search_result(&s, new_day, &name_filter(".*"), &[after]).unwrap();
    s.must_close();
}

/// Ids are added to the pending ones only if the current set belongs to the same time, so the pending ones must stay
/// locked until the new set is stored. Otherwise ids for the previous set may slip in between.
#[test]
fn pending_ids_are_locked_until_new_set_is_stored() {
    fn check<T: Send + Sync, P: Send>(current: &RwLock<T>, pending: &Mutex<P>, update: impl FnOnce() + Send) {
        let is_locked = std::thread::scope(|scope| {
            // Suspend the update just before storing the new set.
            let current_guard = current.read();
            scope.spawn(update);
            let start = Instant::now();
            // New readers aren't allowed when there is a waiting writer.
            while current.try_read().is_some() && start.elapsed() < Duration::from_secs(60) {
                std::thread::yield_now();
            }
            let is_locked = current.try_read().is_none() && pending.is_locked();
            drop(current_guard);
            is_locked
        });
        assert!(is_locked);
    }

    let dir = tempfile::tempdir().unwrap();
    let s = open_without_watcher(dir.path());
    let timestamp = date(2024, 1, 11) as u64 / 1000 + 2 * 3600;
    check(&s.curr_hour_metric_ids, &s.pending_hour_entries, || s.update_curr_hour_metric_ids(timestamp / 3600));
    check(&s.next_day_metric_ids, &s.pending_next_day_metric_ids, || s.update_next_day_metric_ids(timestamp));
    assert_eq!(s.curr_hour_metric_ids().hour, timestamp / 3600);
    assert_eq!(s.next_day_metric_ids().date, timestamp / SECS_PER_DAY);
    s.must_close();
}
