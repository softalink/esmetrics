use super::*;
use crate::go_rand::Rand;
use crate::storage::index_db::generate_tsid;
use crate::storage::index_db::tests::{date_timestamp, marshal, new_test_env};
use crate::storage::metric_name::MetricName;
use crate::storage::time::GLOBAL_INDEX_TIME_RANGE;
use crate::testutil::tenant;

/// Creates a legacy index with 10000 metrics registered at random timestamps from `tr`.
///
/// Go writes the same entries via a storage, which is then converted to the legacy layout.
fn create_legacy_index(path: &Path, tr: TimeRange, disable_per_day_index: bool) {
    let mut rng = Rand::new(1);
    let max_tr = TimeRange { min_timestamp: 0, max_timestamp: i64::MAX };
    let db = IndexDb::must_open(1, max_tr, "legacy", path, Arc::new(new_test_env(disable_per_day_index)), false);
    for i in 0..10_000 {
        let mut mn =
            MetricName { tenant: tenant(), metric_group: format!("metric_{i}").into_bytes(), ..MetricName::default() };
        mn.add_tag("job", "webservice");
        mn.add_tag("instance", "1.2.3.4");
        mn.sort_tags();
        let timestamp = tr.min_timestamp + rng.int63() % (tr.max_timestamp - tr.min_timestamp);
        rng.norm_float64();
        db.create_all_indexes((timestamp / MSEC_PER_DAY) as u64, &generate_tsid(&mn), &marshal(&mn));
    }
    db.must_close();
}

#[test]
fn legacy_index_db_contains_time_range() {
    for disable_per_day_index in [false, true] {
        let d = date_timestamp;
        let data_tr = TimeRange { min_timestamp: d("20260101"), max_timestamp: d("20260116") - 1 };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("0123456789ABCDEF");
        create_legacy_index(&path, data_tr, disable_per_day_index);

        // The time range of the legacy index is [0, now+2d], while its data_tr is
        // [2026-01-01T00:00:00.000Z, 2026-01-15T23:59:59.999Z].
        let legacy = LegacyIndexDb::must_open(&path, Arc::new(new_test_env(disable_per_day_index)));
        let db = legacy.idb();
        assert_eq!(db.id(), 0x0123_4567_89AB_CDEF);
        let f = |(min_timestamp, max_timestamp), want: Option<(i64, i64)>| {
            let tr = TimeRange { min_timestamp, max_timestamp };
            let want = want.map(|(min_timestamp, max_timestamp)| {
                if disable_per_day_index { GLOBAL_INDEX_TIME_RANGE } else { TimeRange { min_timestamp, max_timestamp } }
            });
            assert_eq!(db.contains_time_range(tenant(), tr), want, "{tr}");
        };

        for tr in [
            // Time range is before data_tr. Still expect the index to contain it because only the maximum date is checked.
            (d("20251231"), d("20260101") - 1),
            // Time range overlaps with data_tr on first millisecond.
            (d("20251231"), d("20260101")),
            // Time range overlaps with data_tr on the left.
            (d("20251231"), d("20260105")),
            // Time range is fully included into data_tr on the left.
            (d("20260101"), d("20260105")),
            // Time range is fully included into data_tr.
            (d("20260105"), d("20260110")),
            // Time range is fully included into data_tr on the right.
            (d("20260110"), d("20260116") - 1),
            // Time range overlaps with data_tr on the right
            (d("20260110"), d("20260120")),
            // Time range overlaps with data_tr on the right on the last millisecond
            (d("20260116") - 1, d("20260120")),
        ] {
            f(tr, Some(tr));
        }

        // Time range is fully included into the time range of the index but it is after data_tr.
        let tr = (d("20260116"), d("20260120"));
        f(tr, disable_per_day_index.then_some(tr));

        // Time range is after the time range of the index.
        let max_timestamp = db.time_range().max_timestamp;
        f((max_timestamp + 1, max_timestamp + 2), None);

        // Time range overlaps with the time range of the index and data_tr on the right.
        let min_timestamp = data_tr.max_timestamp - 1000;
        f((min_timestamp, max_timestamp + 1000), Some((min_timestamp, max_timestamp)));
        legacy.must_close();
    }
}

#[test]
fn index_search_legacy_contains_time_range_concurrent() {
    let dir = tempfile::tempdir().unwrap();
    let env = new_test_env(false);
    env.is_read_only.store(true, Ordering::Relaxed);
    let db = IndexDb::must_open(123, TimeRange::default(), "test", &dir.path().join("test"), Arc::new(env), true);
    let min_timestamp = date_timestamp("20000101");
    std::thread::scope(|s| {
        for i in 0..100 {
            let timestamp = min_timestamp + MSEC_PER_DAY * i;
            let db = &db;
            s.spawn(move || {
                db.legacy_contains_time_range(
                    tenant(),
                    TimeRange { min_timestamp: timestamp, max_timestamp: timestamp },
                )
            });
        }
    });
    assert_eq!(db.legacy_min_missing_timestamps.lock().get(&tenant()), Some(&min_timestamp));
    db.must_close();
}

#[test]
fn legacy_index_is_dropped_with_the_last_reference() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("0000000000000001");
    let open = || LegacyIndexDb::must_open(&path, Arc::new(new_test_env(false)));
    open().must_close();
    assert!(path.exists());

    let legacy = open();
    let reference = Arc::clone(&legacy);
    let mut m = IndexDbMetrics::default();
    legacy.update_metrics(&mut m);
    assert_eq!(m.index_db_ref_count, 2);
    legacy.schedule_to_drop();
    drop(legacy);
    assert!(path.exists());
    drop(reference);
    assert!(!path.exists());
}
