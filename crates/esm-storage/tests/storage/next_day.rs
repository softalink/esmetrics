//! The set of metric ids registered for the next day.
use esm_storage::storage::time::MSEC_PER_DAY;

use super::*;

const NUM_SERIES: usize = 1000;
const LAST_NANOSECOND_OF_HOUR: Duration = Duration::from_nanos(3600 * 1_000_000_000 - 1);

/// Returns the id of the index for the current time.
fn current_idb_id(s: &Storage) -> u64 {
    s.table().must_get_partition(clock::now_millis()).idb().id()
}

fn check(s: &Storage, want_idb_id: u64, want_date: u64, want_len: usize) {
    let e = s.next_day_metric_ids();
    assert_eq!((e.idb_id, e.date, e.metric_ids.len()), (want_idb_id, want_date, want_len));
}

/// Adds rows for the last 15 minutes. Returns the number of series registered for the next day.
fn add_recent_rows(s: &Storage, rng: &mut Rand) -> usize {
    let now = clock::now_millis();
    add_rows(s, &generate_metric_rows(rng, NUM_SERIES, "metric", time_range(now - millis(15 * MINUTE), now)));
    s.pending_next_day_metric_ids_len()
}

/// The ids registered in the per-day index during the next day prefill do not appear in the set right away
/// but only after some time (seconds).
#[test]
fn storage_next_day_metric_ids_updated_asynchronously() {
    let clock = Clock::new();
    // Advance time to the last hour of the day to enable next day index prefill.
    clock.sleep_without_storage(clock.until(2000, 1, 1, 23 * HOUR + 30 * MINUTE + Duration::from_secs(30)));
    let dir = tempfile::tempdir().unwrap();
    let s = open(&dir, OpenOptions::default());
    let idb_id = current_idb_id(&s);
    let date = (clock::now_millis() / MSEC_PER_DAY) as u64;

    // Immediately after data ingestion, the ids must be pending.
    // They will be moved by a background task a few seconds later.
    let n = add_recent_rows(&s, &mut Rand::new(1));
    assert!(n > 0);
    check(&s, idb_id, date, 0);

    // The set must contain the exact number of ids that once were pending.
    clock.sleep(&s, Duration::from_secs(15));
    assert_eq!(s.pending_next_day_metric_ids_len(), 0);
    check(&s, idb_id, date, n);
    s.must_close();
}

/// Verifies the logic of loading the set from file during the storage start-up and storing it
/// back to a file during the storage shutdown.
#[test]
fn storage_next_day_metric_ids_load_from_store_to_file() {
    let clock = Clock::new();
    // Advance time to the last hour of the day to enable next day index prefill.
    clock.sleep_without_storage(clock.until(2000, 1, 1, 23 * HOUR + 30 * MINUTE + Duration::from_secs(30)));
    let dir = tempfile::tempdir().unwrap();
    let mut rng = Rand::new(1);
    let s = open(&dir, OpenOptions::default());
    let idb_id = current_idb_id(&s);
    let date = (clock::now_millis() / MSEC_PER_DAY) as u64;
    // Closes the storage and opens it again at the given time.
    let reopen_at = |s: Arc<Storage>, day, d| {
        s.must_close();
        clock.sleep_without_storage(clock.until(2000, 1, day, d));
        open(&dir, OpenOptions::default())
    };

    // Insert some data. Next day ids must appear in the set.
    let n = add_recent_rows(&s, &mut rng);
    clock.sleep(&s, Duration::from_secs(15));
    check(&s, idb_id, date, n);

    // Close the storage to persist the set to a file and then open it again to ensure that it is populated correctly.
    s.must_close();
    let s = open(&dir, OpenOptions::default());
    check(&s, idb_id, date, n);

    // Close storage and open it again at the last moment of the day. The set must still be populated.
    let s = reopen_at(s, 1, 23 * HOUR + LAST_NANOSECOND_OF_HOUR);
    check(&s, idb_id, date, n);

    // Close storage and open it again at the first second of the next day. The set must still be populated because
    // it needs to be preserved during the first hour of the day in order to speed up data ingestion.
    let s = reopen_at(s, 2, Duration::ZERO);
    check(&s, idb_id, date, n);

    // Close storage and open it again at the last moment of the first hour of the next day.
    // The set must still be populated.
    let s = reopen_at(s, 2, LAST_NANOSECOND_OF_HOUR);
    check(&s, idb_id, date, n);

    // Close storage and open it again at the first second of the second hour of the next day. The set must be reset.
    let s = reopen_at(s, 2, HOUR);
    check(&s, idb_id, date + 1, 0);

    // Close the storage and open it again at the last hour. Insert data again to populate the set.
    let s = reopen_at(s, 2, 23 * HOUR + 30 * MINUTE);
    let n = add_recent_rows(&s, &mut rng);
    clock.sleep(&s, Duration::from_secs(15));
    check(&s, idb_id, date + 1, n);

    // Close storage and open it again 24h later. While it is the last hour of the day, the current date and the date
    // in the set do not match and therefore it must not be populated.
    let s = reopen_at(s, 3, 23 * HOUR + 30 * MINUTE);
    check(&s, idb_id, date + 2, 0);

    // Ingest some data and confirm the set is not empty.
    let n = add_recent_rows(&s, &mut rng);
    assert!(n > 0);
    clock.sleep(&s, Duration::from_secs(15));
    check(&s, idb_id, date + 2, n);

    // Close storage and open it again at the first hour of the day after tomorrow. The ids in the set are not from
    // yesterday but the day before yesterday and therefore it must not be populated but its date must still be
    // day before the current date.
    let s = reopen_at(s, 5, 30 * MINUTE);
    check(&s, idb_id, date + 3, 0);
    s.must_close();
}

/// Verifies the logic of updating the set at runtime.
#[test]
fn storage_next_day_metric_ids_update() {
    let clock = Clock::new();
    // Advance time to just before the last hour of the day.
    clock.sleep_without_storage(clock.until(2000, 1, 1, 22 * HOUR + LAST_NANOSECOND_OF_HOUR));
    let dir = tempfile::tempdir().unwrap();
    let mut rng = Rand::new(1);
    let s = open(&dir, OpenOptions::default());
    let idb_id = current_idb_id(&s);
    let date = (clock::now_millis() / MSEC_PER_DAY) as u64;

    // The next day index prefill must not start before the last hour of the day. Therefore, the set must be empty.
    assert_eq!(add_recent_rows(&s, &mut rng), 0);
    check(&s, idb_id, date, 0);

    // Advance time to the middle of the last hour of the day to enable next day prefill and insert some data.
    // Next day ids must appear in the set.
    clock.sleep(&s, clock.until(2000, 1, 1, 23 * HOUR + 30 * MINUTE));
    let n = add_recent_rows(&s, &mut rng);
    assert!(n > 0);
    clock.sleep(&s, Duration::from_secs(15));
    check(&s, idb_id, date, n);

    // Advance the time to the end of the last hour of the current day and
    // confirm that the set isn't reset during this hour.
    clock.sleep(&s, clock.until(2000, 1, 1, 23 * HOUR + LAST_NANOSECOND_OF_HOUR));
    check(&s, idb_id, date, n);

    // Advance the time to the end of the first hour of the next day and
    // confirm that the set isn't reset during this hour.
    clock.sleep(&s, clock.until(2000, 1, 2, LAST_NANOSECOND_OF_HOUR));
    check(&s, idb_id, date, n);

    // Advance the time to the beginning of the second hour of the next day and
    // confirm that the set is reset.
    clock.sleep(&s, clock.until(2000, 1, 2, HOUR + Duration::from_secs(30)));
    check(&s, idb_id, date + 1, 0);
    s.must_close();
}
