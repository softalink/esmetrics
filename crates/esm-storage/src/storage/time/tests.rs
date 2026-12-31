use esm_runtime::clock;

use super::*;

/// `time.Date(y, m, d, 0, 0, 0, 0, time.UTC).UnixMilli()`
fn date(y: i64, m: i64, d: i64) -> i64 {
    days_from_civil(y, m, d) * MSEC_PER_DAY
}

fn tr(min_timestamp: i64, max_timestamp: i64) -> TimeRange {
    TimeRange { min_timestamp, max_timestamp }
}

#[test]
fn time_range_from_partition() {
    let year_month = |timestamp: i64| {
        let (y, m, _) = civil_from_days(timestamp.div_euclid(MSEC_PER_DAY));
        (y, m)
    };
    let now = clock::now_millis();
    for i in 0..24 * 30 * 365 {
        let initial_time = now + i * MSEC_PER_HOUR;
        let (y, m) = year_month(initial_time);
        let tr = TimeRange::from_partition_timestamp(initial_time);
        assert_eq!(year_month(tr.min_timestamp), (y, m), "unexpected year and month for MinTimestamp");
        assert_eq!(year_month(tr.max_timestamp), (y, m), "unexpected year and month for MaxTimestamp");

        // Verify that the previous millisecond from MinTimestamp belongs to the previous month.
        let (prev_y, prev_m) = year_month(tr.min_timestamp - 1);
        assert_eq!(prev_y * 12 + (prev_m - 1) + 1, y * 12 + (m - 1));
        // Verify that the next millisecond from MaxTimestamp belongs to the next month.
        let (next_y, next_m) = year_month(tr.max_timestamp + 1);
        assert_eq!(next_y * 12 + (next_m - 1) - 1, y * 12 + (m - 1));

        assert!(tr.contains(initial_time));
        assert_eq!(TimeRange::from_partition_name(&timestamp_to_partition_name(initial_time)).unwrap(), tr);
    }
}

#[test]
fn time_range_overlaps_with() {
    let f = |min1, max1, min2, max2, want: bool| {
        assert_eq!(tr(min1, max1).overlaps_with(tr(min2, max2)), want, "[{min1}, {max1}] vs [{min2}, {max2}]");
    };
    f(0, 0, 0, 0, true);
    f(0, 0, 0, 1, true);
    f(0, 1, 0, 0, true);
    f(1, 2, 0, 0, false);
    f(0, 0, 1, 2, false);
    f(1, 2, 0, 3, true);
    f(1, 10, 5, 15, true);
    f(5, 15, 1, 10, true);
}

#[test]
fn time_range_contains() {
    let f = |min, max, ts, want: bool| assert_eq!(tr(min, max).contains(ts), want, "[{min}, {max}], {ts}");
    f(0, 0, 0, true);
    f(0, 0, 1, false);
    f(0, 0, -1, false);

    f(1, 3, 0, false);
    f(1, 3, 1, true);
    f(1, 3, 2, true);
    f(1, 3, 3, true);
    f(1, 3, 4, false);

    f(0, i64::MAX, -1, false);
    f(0, i64::MAX, 0, true);
    f(0, i64::MAX, 1, true);
    f(0, i64::MAX, i64::MAX / 2, true);
    f(0, i64::MAX, i64::MAX - 1, true);
    f(0, i64::MAX, i64::MAX, true);
}

#[test]
fn time_range_date_range() {
    const DAY: i64 = MSEC_PER_DAY;
    let f = |tr: TimeRange, want_min_date, want_max_date| {
        assert_eq!(tr.date_range(), (want_min_date, want_max_date), "{tr:?}");
    };
    // MinTimestamp is less than MaxTimestamp, the timestamps belong to the
    // different days. Min date must be less than the max date.
    f(tr(DAY + 123, 2 * DAY + 456), 1, 2);
    // MinTimestamp is less than MaxTimestamp and both timestamps belong to the
    // same day. Max date must be the same as min date.
    f(tr(DAY + 123, DAY + 456), 1, 1);
    // MinTimestamp equals to MaxTimestamp. Max date must be the same as min date.
    f(tr(DAY + 123, DAY + 123), 1, 1);
    // MinTimestamp is the first millisecond of the day and equals to
    // MaxTimestamp. Min and max dates must be the same.
    f(tr(DAY, DAY), 1, 1);
    // MinTimestamp is greater than MaxTimestamp. Max date must be the same as min date.
    f(tr(2 * DAY + 654, DAY + 321), 2, 2);
    // MaxTimestamp is the last millisecond of the day. Max date should be the next date
    f(tr(DAY + 123, 2 * DAY), 1, 2);
    // MaxTimestamp is the first millisecond of the day. Max date should be the next date
    f(tr(DAY + 123, 2 * DAY + 1), 1, 2);
}

#[test]
fn date_to_string() {
    assert_eq!(super::date_to_string(GLOBAL_INDEX_DATE), "[entire retention period]");
    assert_eq!(super::date_to_string(1), "1970-01-02");
    assert_eq!(super::date_to_string(10), "1970-01-11");
}

#[test]
fn time_range_string() {
    let f = |tr: TimeRange, want: &str| assert_eq!(tr.to_string(), want);
    f(GLOBAL_INDEX_TIME_RANGE, "[entire retention period]");
    f(tr(0, 1), "[1970-01-01T00:00:00Z..1970-01-01T00:00:00.001Z]");
    f(tr(1, 2), "[1970-01-01T00:00:00.001Z..1970-01-01T00:00:00.002Z]");
    f(tr(date(2024, 9, 6), date(2024, 9, 7) - 1), "[2024-09-06T00:00:00Z..2024-09-06T23:59:59.999Z]");
}

#[test]
fn time_range_from_partition_timestamp() {
    let ts = date(2025, 3, 23) + 14 * MSEC_PER_HOUR + 7 * 60_000 + 56_999;
    assert_eq!(TimeRange::from_partition_timestamp(ts), tr(date(2025, 3, 1), date(2025, 4, 1) - 1));
}

#[test]
fn is_first_hour_of_day() {
    let day = (date(2000, 1, 1) / 1000) as u64;
    let f = |hour: u64, min: u64, sec: u64, want: bool| {
        assert_eq!(super::is_first_hour_of_day(day + hour * 3600 + min * 60 + sec), want, "{hour}:{min}:{sec}");
    };
    f(0, 0, 0, true);
    f(0, 12, 34, true);
    f(0, 59, 59, true);
    f(1, 0, 0, false);
    f(5, 0, 0, false);
    f(23, 59, 59, false);
}

#[test]
fn max_unix_milli() {
    assert_eq!(date(2262, 4, 1) - 1, MAX_UNIX_MILLI);
}

#[test]
fn from_user_readable_timestamp() {
    let ts = date(2024, 2, 29) + 23 * MSEC_PER_HOUR + 59 * 60_000 + 58_123;
    assert_eq!(super::from_user_readable_timestamp("20240229235958.123").unwrap(), ts);
    for s in ["", "20240229235958", "20230229235958.123", "20240229245958.123", "2024022923595a.123"] {
        assert!(super::from_user_readable_timestamp(s).is_err(), "{s:?}");
    }
}
