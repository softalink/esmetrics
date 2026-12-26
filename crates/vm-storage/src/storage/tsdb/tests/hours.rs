use super::*;

fn set(metric_ids: &[u64]) -> Set {
    let mut s = Set::default();
    s.add_multi(metric_ids);
    s
}

/// Opens a storage with the given pending ids and with the given ids for the current hour.
fn new_storage(dir: &Path, pending: &[u64], hm_curr: &HourMetricIds) -> Arc<Storage> {
    let s = open(dir);
    *s.pending_hour_entries.lock() = set(pending);
    *s.curr_hour_metric_ids.write() = Arc::new(hm_curr.clone());
    s
}

const PENDING: [u64; 3] = [343, 32424, 8293432];

fn check(name: &str, pending: &[u64], hour: u64, orig_hour: u64, orig: &[u64], want_curr: &[u64]) {
    let dir = tempfile::tempdir().unwrap();
    let hm_orig = HourMetricIds { metric_ids: set(orig), hour: orig_hour, idb_id: 0 };
    let s = new_storage(dir.path(), pending, &hm_orig);
    s.update_curr_hour_metric_ids(hour);

    let hm_curr = s.curr_hour_metric_ids();
    assert_eq!(hm_curr.hour, hour, "{name}");
    assert_eq!(hm_curr.metric_ids, set(want_curr), "{name}: unexpected ids for the current hour");
    let hm_prev = s.prev_hour_metric_ids.read().clone();
    if hour == orig_hour {
        assert!(hm_prev.metric_ids.is_empty(), "{name}: ids for the previous hour aren't empty");
    } else {
        assert_eq!(*hm_prev, hm_orig, "{name}");
    }
    assert!(s.pending_hour_entries.lock().is_empty(), "{name}");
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
    let hm = HourMetricIds { metric_ids: set(&PENDING), hour, idb_id: 0 };
    new_storage(dir.path(), &[12], &hm).must_close();
    let path = dir.path().join("cache").join(CURR_HOUR_METRIC_IDS_FILENAME);
    // The format is the same as in Go.
    let mut want = [hour, 4, 12, 343, 32424, 8293432].map(u64::to_be_bytes).concat();
    assert_eq!(std::fs::read(&path).unwrap(), want);
    let load = |hour| {
        let s = open(&dir.path().join("other"));
        let hm = HourMetricIds::must_load(s.table(), hour, &path);
        s.must_close();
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
