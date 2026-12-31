use esm_encoding::decimal::STALE_NAN;

use super::*;

/// Checks the result of de-duplication, and that the second call doesn't modify samples.
#[track_caller]
fn check<V: Value + std::fmt::Debug>(
    interval: i64,
    timestamps: &[i64],
    values: &[V],
    expected_timestamps: &[i64],
    expected_values: &[V],
) {
    let (mut timestamps, mut values) = (timestamps.to_vec(), values.to_vec());
    for _ in 0..2 {
        let n = deduplicate(&mut timestamps, &mut values, interval);
        timestamps.truncate(n);
        values.truncate(n);
        assert_eq!(timestamps, expected_timestamps, "timestamps");
        let is_equal = |a: V, b: V| a == b || (a.is_stale_nan() && b.is_stale_nan());
        assert!(
            values.len() == expected_values.len() && values.iter().zip(expected_values).all(|(a, b)| is_equal(*a, *b)),
            "invalid values; got {values:?}; want {expected_values:?}"
        );
    }
}

#[track_caller]
fn check_keeps_first_and_last<V: Value + std::fmt::Debug>(
    interval: i64,
    timestamps: &[i64],
    values: &[V],
    expected_timestamps: &[i64],
    expected_values: &[V],
) {
    let (mut ts, mut vs) = (timestamps.to_vec(), values.to_vec());
    let n = deduplicate(&mut ts, &mut vs, interval);
    assert!(n > 0, "deduplication removed all samples");
    assert_eq!((ts[0], ts[n - 1]), (timestamps[0], timestamps[timestamps.len() - 1]), "first or last timestamp lost");
    assert!(vs[0] == values[0] && vs[n - 1] == values[values.len() - 1], "first or last sample lost");
    check(interval, timestamps, values, expected_timestamps, expected_values);
}

#[test]
fn needs_dedup() {
    let f = |interval: i64, timestamps: &[i64], expected: bool| {
        assert_eq!(super::needs_dedup(timestamps, interval), expected, "needsDedup({timestamps:?}, {interval})");
    };
    f(-1, &[], false);
    f(-1, &[1], false);
    f(0, &[1, 2], false);
    f(10, &[1], false);
    f(10, &[1, 2], true);
    f(10, &[9, 11], false);
    f(10, &[10, 11], false);
    f(10, &[0, 10, 11], false);
    f(10, &[9, 10], true);
    f(10, &[0, 10, 19], false);
    f(10, &[9, 19], false);
    f(10, &[0, 11, 19], true);
    f(10, &[0, 11, 20], true);
    f(10, &[0, 11, 21], false);
    f(10, &[0, 19], false);
    f(10, &[0, 30, 40], false);
    f(10, &[0, 31, 40], true);
    f(10, &[0, 31, 41], false);
    f(10, &[0, 31, 49], false);
}

#[test]
fn deduplicate_samples_with_identical_timestamps() {
    let f = check::<f64>;
    f(1000, &[1000, 1000], &[2.0, 1.0], &[1000], &[2.0]);
    f(1000, &[1001, 1001], &[2.0, 1.0], &[1001], &[2.0]);
    f(1000, &[1000, 1001, 1001, 1001, 2001], &[1.0, 2.0, 5.0, 3.0, 0.0], &[1000, 1001, 2001], &[1.0, 5.0, 0.0]);
    // verify decimal.StaleNaN is NOT preferred on timestamp conflicts
    // see https://github.com/VictoriaMetrics/VictoriaMetrics/issues/10196
    f(1000, &[1000, 1000], &[2.0, STALE_NAN], &[1000], &[2.0]);
    f(1000, &[1000, 1000], &[STALE_NAN, 2.0], &[1000], &[2.0]);
    f(1000, &[1000, 1000, 1000], &[1.0, STALE_NAN, 2.0], &[1000], &[2.0]);
    // compare with Inf values
    f(1000, &[1000, 1000], &[f64::INFINITY, STALE_NAN], &[1000], &[f64::INFINITY]);
    f(1000, &[1000, 1000, 1000], &[f64::INFINITY, STALE_NAN, f64::NEG_INFINITY], &[1000], &[f64::INFINITY]);
    f(1000, &[1000, 1000, 2000, 2000], &[1.0, STALE_NAN, 2.0, 3.0], &[1000, 2000], &[1.0, 3.0]);
    f(1000, &[1000, 1000, 2000, 2000], &[STALE_NAN, STALE_NAN, 2.0, 3.0], &[1000, 2000], &[STALE_NAN, 3.0]);
    f(1000, &[1000, 1000, 1000, 2000, 2000], &[1.0, STALE_NAN, 6.0, 2.0, 3.0], &[1000, 2000], &[6.0, 3.0]);
}

#[test]
fn deduplicate_samples_during_merge_with_identical_timestamps() {
    let f = check::<i64>;
    let stale_nan = decimal::from_float(STALE_NAN).0;
    f(1000, &[1000, 1000], &[2, 1], &[1000], &[2]);
    f(1000, &[1001, 1001], &[2, 1], &[1001], &[2]);
    f(1000, &[1000, 1001, 1001, 1001, 2001], &[1, 2, 5, 3, 0], &[1000, 1001, 2001], &[1, 5, 0]);
    // verify decimal.StaleNaN is NOT preferred on timestamp conflicts
    // see https://github.com/VictoriaMetrics/VictoriaMetrics/issues/10196
    f(1000, &[1000, 1000], &[2, stale_nan], &[1000], &[2]);
    f(1000, &[1000, 1000], &[stale_nan, 2], &[1000], &[2]);
    f(1000, &[1000, 1000, 1000], &[1, stale_nan, 2], &[1000], &[2]);
    // compare with max values
    f(1000, &[1000, 1000], &[i64::MAX, stale_nan], &[1000], &[i64::MAX]);
    f(1000, &[1000, 1000, 1000], &[i64::MAX, stale_nan, i64::MAX], &[1000], &[i64::MAX]);
    f(1000, &[1000, 1000, 2000], &[1, stale_nan, 2], &[1000, 2000], &[1, 2]);
    f(1000, &[1000, 1000, 2000, 2000], &[1, stale_nan, 2, 3], &[1000, 2000], &[1, 3]);
    f(1000, &[1000, 1000, 1000, 2000, 2000], &[1, stale_nan, i64::MAX, 2, 3], &[1000, 2000], &[i64::MAX, 3]);
}

#[test]
fn deduplicate_samples() {
    let f = |interval, timestamps: &[i64], expected_timestamps: &[i64], expected_values: &[f64]| {
        let values: Vec<_> = (0..timestamps.len()).map(|i| i as f64).collect();
        check(interval, timestamps, &values, expected_timestamps, expected_values);
    };
    f(1, &[], &[], &[]);
    f(1, &[123], &[123], &[0.0]);
    f(1, &[123, 456], &[123, 456], &[0.0, 1.0]);
    f(1, &[0, 0, 0, 1, 1, 2, 3, 3, 3, 4], &[0, 1, 2, 3, 4], &[2.0, 4.0, 5.0, 8.0, 9.0]);
    f(
        0,
        &[0, 0, 0, 1, 1, 2, 3, 3, 3, 4],
        &[0, 0, 0, 1, 1, 2, 3, 3, 3, 4],
        &[0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0],
    );
    f(100, &[0, 100, 100, 101, 150, 180, 205, 300, 1000], &[0, 100, 180, 300, 1000], &[0.0, 2.0, 5.0, 7.0, 8.0]);
    f(
        10000,
        &[10000, 13000, 21000, 22000, 30000, 33000, 39000, 45000],
        &[10000, 13000, 30000, 39000, 45000],
        &[0.0, 1.0, 4.0, 6.0, 7.0],
    );
}

#[test]
fn deduplicate_samples_during_merge() {
    let f = |interval, timestamps: &[i64], expected_timestamps: &[i64], expected_values: &[i64]| {
        let values: Vec<_> = (0..timestamps.len() as i64).collect();
        check(interval, timestamps, &values, expected_timestamps, expected_values);
    };
    f(1, &[], &[], &[]);
    f(1, &[123], &[123], &[0]);
    f(1, &[123, 456], &[123, 456], &[0, 1]);
    f(1, &[0, 0, 0, 1, 1, 2, 3, 3, 3, 4], &[0, 1, 2, 3, 4], &[2, 4, 5, 8, 9]);
    f(100, &[0, 100, 100, 101, 150, 180, 200, 300, 1000], &[0, 100, 200, 300, 1000], &[0, 2, 6, 7, 8]);
    f(
        10000,
        &[10000, 13000, 21000, 22000, 30000, 33000, 39000, 45000],
        &[10000, 13000, 30000, 39000, 45000],
        &[0, 1, 4, 6, 7],
    );
}

#[test]
fn deduplicate_samples_keeps_first_and_last() {
    let f = check_keeps_first_and_last::<f64>;
    // duplicates around edges
    f(
        1000,
        &[0, 200, 400, 800, 1000, 1200, 1500, 2100, 2300, 2500, 2500],
        &[0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0],
        &[0, 1000, 1500, 2500],
        &[0.0, 4.0, 6.0, 10.0],
    );
    // heavy duplication in first and last intervals
    f(
        1000,
        &[0, 100, 200, 300, 700, 1000, 1600, 1700, 1800, 2300, 2400, 2500],
        &[10.0, 11.0, 12.0, 13.0, 14.0, 15.0, 16.0, 17.0, 18.0, 19.0, 20.0, 21.0],
        &[0, 1000, 1800, 2500],
        &[10.0, 15.0, 18.0, 21.0],
    );
    // single sample case
    f(1000, &[1000], &[42.0], &[1000], &[42.0]);
    // two samples case (different intervals, nothing to drop)
    f(1000, &[0, 2000], &[1.0, 2.0], &[0, 2000], &[1.0, 2.0]);
    // many duplicates at start
    f(
        1000,
        &[0, 100, 200, 300, 400, 500, 1500, 2000],
        &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0],
        &[0, 500, 2000],
        &[1.0, 6.0, 8.0],
    );
    // many duplicates at end
    f(
        1000,
        &[0, 1000, 2000, 2100, 2200, 2300, 2400, 2500],
        &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0],
        &[0, 1000, 2000, 2500],
        &[1.0, 2.0, 3.0, 8.0],
    );
}

#[test]
fn deduplicate_samples_during_merge_keeps_first_and_last() {
    let f = check_keeps_first_and_last::<i64>;
    // duplicates around edges
    f(
        1000,
        &[0, 200, 400, 800, 1000, 1300, 1500, 2100, 2400, 2500, 2500],
        &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
        &[0, 1000, 1500, 2500],
        &[0, 4, 6, 10],
    );
    // heavy duplication in first and last intervals
    f(
        1000,
        &[0, 100, 200, 300, 700, 1000, 1600, 1700, 1800, 2300, 2400, 2500],
        &[10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21],
        &[0, 1000, 1800, 2500],
        &[10, 15, 18, 21],
    );
    // single sample case
    f(1000, &[1000], &[42], &[1000], &[42]);
    // two samples case
    f(1000, &[0, 2000], &[1, 2], &[0, 2000], &[1, 2]);
    // many duplicates at start
    f(1000, &[0, 100, 200, 300, 400, 500, 1500, 2000], &[1, 2, 3, 4, 5, 6, 7, 8], &[0, 500, 2000], &[1, 6, 8]);
    // many duplicates at end
    f(
        1000,
        &[0, 1000, 2000, 2100, 2200, 2300, 2400, 2500],
        &[1, 2, 3, 4, 5, 6, 7, 8],
        &[0, 1000, 2000, 2500],
        &[1, 2, 3, 8],
    );
}
