use std::time::Instant;

use super::*;
use crate::storage::metric_name::marshal_metric_name_raw;
use crate::storage::tsdb::hours::{HourMetricIds, NextDayMetricIds};
use crate::storage::tsdb::tests::open_without_watcher;
use crate::testutil::*;

/// The number of days between the Unix epoch and 2024-01-10.
const DATE: u64 = 19_732;
const SECS_PER_HOUR: u64 = 3600;

/// Pre-filling of the index during the last hour of a day may end when the set of ids already belongs to the next day.
#[test]
fn next_day_metric_ids_of_the_previous_day_are_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let s = open_without_watcher(dir.path());
    let last_hour = DATE * 24 + 23;
    s.update_next_day_metric_ids(last_hour * SECS_PER_HOUR);
    let new_batch = |metric_id| {
        let mut batch = Batch::new(&s);
        batch.current_hour = last_hour;
        batch.pending_next_day_metric_ids.push(metric_id);
        batch
    };

    new_batch(1).finish(&s);
    s.update_next_day_metric_ids(last_hour * SECS_PER_HOUR);
    let next_day = s.next_day_metric_ids();
    assert_eq!((next_day.date, next_day.metric_ids.len()), (DATE, 1));

    let mut late_batch = new_batch(2);
    // The set is kept during the first hour of the next day.
    let next_date_secs = (last_hour + 2) * SECS_PER_HOUR;
    s.update_next_day_metric_ids(next_date_secs);
    late_batch.finish(&s);
    s.update_next_day_metric_ids(next_date_secs);
    let next_day = s.next_day_metric_ids();
    assert_eq!((next_day.date, next_day.metric_ids.len()), (DATE + 1, 0));
    s.must_close();
}

/// Other threads skip the registration of the ids from the shared sets, and then they add rows. So the entries must
/// be in the index by this time, since a flush of rows to disk stores only the entries which are already there.
#[test]
fn ids_are_published_after_their_index_entries() {
    let timestamp = date(2024, 1, 10);
    assert_eq!(timestamp / MSEC_PER_DAY, DATE as i64);
    for is_next_day in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let s = open_without_watcher(dir.path());
        // The series exists, but it isn't registered for the date.
        s.add_rows(&[metric_row("m", &[("job", "a")], timestamp - MSEC_PER_DAY, 1.0)], 64);
        let ptw = s.tb.must_get_partition(timestamp);
        let idb_id = ptw.idb().id();
        *s.curr_hour_metric_ids.write() =
            Arc::new(HourMetricIds { hour: DATE * 24, idb_id, ..HourMetricIds::default() });
        *s.next_day_metric_ids.write() =
            Arc::new(NextDayMetricIds { idb_id, date: DATE, metric_ids: Default::default() });

        // Suspend the publication.
        let next_day_guard = is_next_day.then(|| s.pending_next_day_metric_ids.lock());
        let hour_guard = (!is_next_day).then(|| s.pending_hour_entries.lock());
        std::thread::scope(|scope| {
            let (id_tx, id_rx) = crossbeam_channel::bounded(1);
            let s = &s;
            scope.spawn(move || {
                let mr = metric_row("m", &[("job", "a")], timestamp, 2.0);
                let (labels, metric_group) = split_metric_name_raw(&mr.metric_name_raw);
                let mut inserter = s.rows_inserter(64);
                inserter.add(labels, &[Sample { metric_group, timestamp, value: mr.value }]);
                let batch = inserter.batch.as_mut().unwrap();
                assert_eq!((batch.pending_dates.len(), batch.pending_hour_entries.len()), (1, 1));
                let metric_id = batch.pending_hour_entries[0];
                batch.current_hour = DATE * 24;
                batch.pending_next_day_metric_ids.push(metric_id);
                id_tx.send(metric_id).unwrap();
            });
            let metric_id = id_rx.recv().unwrap();
            let start = Instant::now();
            let mut is_registered = false;
            while !is_registered && start.elapsed() < Duration::from_secs(30) {
                std::thread::sleep(Duration::from_millis(1));
                is_registered = ptw.idb().date_metric_id_cache().has(DATE, metric_id);
            }
            // Let the thread finish before the check.
            drop((next_day_guard, hour_guard));
            assert!(is_registered, "is_next_day={is_next_day}: the id is published before adding its entries");
        });
        let pending_len = if is_next_day {
            s.pending_next_day_metric_ids.lock().len()
        } else {
            s.pending_hour_entries.lock().metric_ids.len()
        };
        assert_eq!(pending_len, 1);
        drop(ptw);
        s.must_close();
    }
}

/// The labels of such metrics are the same for the whole tenant, so a common cache entry would become huge.
#[test]
fn metrics_without_labels_have_no_common_cache_entry() {
    let timestamp = date(2024, 1, 10);
    let dir = tempfile::tempdir().unwrap();
    let s = open_without_watcher(dir.path());
    let mut labels = Vec::new();
    marshal_metric_name_raw(&mut labels, tenant(), []);
    let samples = [b"a", b"b"].map(|metric_group| Sample { metric_group: &metric_group[..], timestamp, value: 1.0 });
    for _ in 0..2 {
        s.rows_inserter(64).add(&labels, &samples);
        assert_eq!(metrics(&s).new_timeseries_created, 2);
    }
    let h = tsid_cache::hash(&labels);
    assert!(s.tsid_cache.read(h).get(h, &labels).is_none());
    let mut name = labels.clone();
    marshal_metric_group_raw(&mut name, b"a");
    let h = tsid_cache::hash(&name);
    assert!(s.tsid_cache.read(h).get(h, &name).is_some());

    // The same series are found by their full names.
    s.add_rows(&["a", "b"].map(|group| metric_row(group, &[], timestamp, 2.0)), 64);
    assert_eq!(metrics(&s).new_timeseries_created, 2);
    s.debug_flush();
    let names = search_label_values(&s, "__name__");
    assert_eq!(names, ["a", "b"]);
    s.must_close();
}

fn search_label_values(s: &Storage, label_name: &str) -> Vec<String> {
    let day = days((2024, 1, 10), (2024, 1, 10));
    let values = s.search_label_values(NO_DEADLINE, &no_trace(), tenant(), label_name.as_bytes(), &[], day, 10, 10);
    sorted_strings(values.unwrap())
}

/// The entries in the index are ordered by tenants before metric ids.
#[test]
fn pending_dates_are_sorted_by_tenant() {
    // Date, account id, project id, metric id.
    let entries = [(2, 0, 0, 1), (1, 1, 0, 5), (1, 0, 2, 6), (1, 0, 1, 8), (1, 1, 0, 4), (1, 0, 1, 7)];
    let to_pending = |(date, account_id, project_id, metric_id)| {
        let tsid = Tsid { tenant: tenant_with_ids(account_id, project_id), metric_id, ..Tsid::default() };
        batch::PendingDate { date, tsid, name_start: 0, name_end: 0 }
    };
    let mut pending = entries.map(to_pending);
    super::per_day::sort_pending_dates(&mut pending);
    let want = if HAS_TENANTS {
        [(1, 7), (1, 8), (1, 6), (1, 4), (1, 5), (2, 1)]
    } else {
        [(1, 4), (1, 5), (1, 6), (1, 7), (1, 8), (2, 1)]
    };
    assert_eq!(pending.map(|p| (p.date, p.tsid.metric_id)), want);
}
