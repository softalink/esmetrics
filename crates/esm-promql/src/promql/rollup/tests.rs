//! Generated from `rollup_test.go`.
use super::config::{delta_values as delta, deriv_values as deriv, remove_counter_resets as remove_resets};
use super::funcs;
use super::*;
use crate::promql::timeseries::Timeseries;

const NAN: f64 = f64::NAN;
const INF: f64 = f64::INFINITY;

const TEST_VALUES: [f64; 12] = [123.0, 34.0, 44.0, 21.0, 54.0, 34.0, 99.0, 12.0, 44.0, 32.0, 34.0, 34.0];
const TEST_TIMESTAMPS: [i64; 12] = [5, 15, 24, 36, 49, 60, 78, 80, 97, 115, 120, 130];

fn scalar(v: f64) -> RollupArg {
    RollupArg::Series(vec![Timeseries { values: vec![v], timestamps: [123].into(), ..Default::default() }])
}

fn me() -> RollupArg {
    RollupArg::Rollup(metricsql::RollupExpr::new(metricsql::Expr::Metric(metricsql::MetricExpr::new(Vec::new()))))
}

fn test_rollup_func(func_name: &str, args: &[RollupArg], v_expected: f64) {
    let nrf = get_rollup_func(func_name).unwrap_or_else(|| panic!("cannot obtain {func_name:?}"));
    let rf = nrf.call(args).unwrap_or_else(|err| panic!("unexpected error: {err}"));
    let mut values = TEST_VALUES.to_vec();
    let timestamps = TEST_TIMESTAMPS;
    if names::REMOVE_COUNTER_RESETS.contains(&func_name) {
        remove_resets(&mut values, &timestamps, 0);
    }
    let mut rfa = RollupFuncArg {
        prev_value: NAN,
        real_prev_value: NAN,
        prev_timestamp: 0,
        values: &values,
        timestamps: &timestamps,
        window: timestamps[timestamps.len() - 1] - timestamps[0],
        ..Default::default()
    };
    for _ in 0..5 {
        let v = rf.call(&mut rfa);
        if v_expected.is_nan() {
            assert!(v.is_nan(), "{func_name}: unexpected value; got {v}; want {v_expected}");
        } else {
            assert!(!v.is_nan(), "{func_name}: unexpected value; got {v} want {v_expected}");
            // An exact match covers the infinite values.
            assert!(
                v == v_expected || (v - v_expected).abs() <= 1e-14,
                "{func_name}: unexpected value; got {v}; want {v_expected}"
            );
        }
    }
}

fn check_value(result: f64, expected: f64) {
    if expected.is_nan() {
        assert!(result.is_nan(), "unexpected value; got {result}; want {expected}");
    } else {
        assert_eq!(result, expected);
    }
}

fn test_rows_equal(values: &[f64], timestamps: &[i64], values_expected: &[f64], timestamps_expected: &[i64]) {
    assert_eq!(values.len(), values_expected.len(), "values={values:?} expected={values_expected:?}");
    assert_eq!(timestamps.len(), timestamps_expected.len());
    assert_eq!(values.len(), timestamps.len());
    for (i, &v) in values.iter().enumerate() {
        assert_eq!(timestamps[i], timestamps_expected[i], "unexpected timestamp at {i}");
        let expected = values_expected[i];
        if v.is_nan() {
            assert!(expected.is_nan(), "unexpected NaN value at values[{i}]; want {expected}\n{values:?}");
            continue;
        }
        assert!(!expected.is_nan(), "unexpected value at values[{i}]; got {v}; want NaN\n{values:?}");
        // Reduced precision, as in Go.
        assert!(
            (v - expected).abs() / expected.abs() <= 1e-13 || v == expected,
            "unexpected value at values[{i}]; got {v}; want {expected}\n{values:?}"
        );
    }
}

#[test]
fn rollup_outlier_iqr() {
    let f = |values: &[f64], expected: f64| {
        let mut rfa = RollupFuncArg { values, ..Default::default() };
        check_value(funcs::rollup_outlier_iqr(&mut rfa), expected);
    };
    f(&[1.0, 2.0, 3.0, 4.0, 5.0], NAN);
    f(&[1.0, 2.0, 3.0, 4.0, 7.0], NAN);
    f(&[1.0, 2.0, 3.0, 4.0, 8.0], 8.0);
    f(&[1.0, 2.0, 3.0, 4.0, -2.0], NAN);
    f(&[1.0, 2.0, 3.0, 4.0, -3.0], -3.0);
}

#[test]
fn rollup_ideriv_duplicate_timestamps() {
    let mut rfa = RollupFuncArg {
        values: &[1.0, 2.0, 3.0, 4.0, 5.0],
        timestamps: &[100, 100, 200, 300, 300],
        ..Default::default()
    };
    assert_eq!(funcs::rollup_ideriv(&mut rfa), 20.0);
    let mut rfa = RollupFuncArg {
        values: &[1.0, 2.0, 3.0, 4.0, 5.0],
        timestamps: &[100, 100, 300, 300, 300],
        ..Default::default()
    };
    assert_eq!(funcs::rollup_ideriv(&mut rfa), 15.0);
    let mut rfa = RollupFuncArg { prev_value: NAN, values: &[], timestamps: &[], ..Default::default() };
    assert!(funcs::rollup_ideriv(&mut rfa).is_nan());
    let mut rfa = RollupFuncArg { prev_value: NAN, values: &[15.0], timestamps: &[100], ..Default::default() };
    assert!(funcs::rollup_ideriv(&mut rfa).is_nan());
    let mut rfa = RollupFuncArg {
        prev_timestamp: 90,
        prev_value: 10.0,
        values: &[15.0],
        timestamps: &[100],
        ..Default::default()
    };
    assert_eq!(funcs::rollup_ideriv(&mut rfa), 500.0);
    let mut rfa = RollupFuncArg {
        prev_timestamp: 100,
        prev_value: 10.0,
        values: &[15.0],
        timestamps: &[100],
        ..Default::default()
    };
    assert_eq!(funcs::rollup_ideriv(&mut rfa), INF);
    let mut rfa = RollupFuncArg {
        prev_timestamp: 100,
        prev_value: 10.0,
        values: &[15.0, 20.0],
        timestamps: &[100, 100],
        ..Default::default()
    };
    assert_eq!(funcs::rollup_ideriv(&mut rfa), INF);
}

#[test]
fn remove_counter_resets() {
    remove_resets(&mut [], &[], 0);
    let mut values = TEST_VALUES.to_vec();
    let timestamps = TEST_TIMESTAMPS.to_vec();
    remove_resets(&mut values, &timestamps, 0);
    let values_expected = [123.0, 157.0, 167.0, 188.0, 221.0, 255.0, 320.0, 332.0, 364.0, 396.0, 398.0, 398.0].to_vec();
    test_rows_equal(&values, &TEST_TIMESTAMPS, &values_expected, &TEST_TIMESTAMPS);
    // removeCounterResets doesn't expect negative values, so it doesn't work properly with them.
    let mut values = [-100.0, -200.0, -300.0, -400.0].to_vec();
    let timestamps_expected = [0, 1, 2, 3].to_vec();
    remove_resets(&mut values, &timestamps_expected, 0);
    let values_expected = [-100.0, -100.0, -100.0, -100.0].to_vec();
    test_rows_equal(&values, &timestamps_expected, &values_expected, &timestamps_expected);
    // verify how partial counter reset is handled.
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/2787
    let mut values = [100.0, 95.0, 120.0, 119.0, 139.0, 50.0].to_vec();
    let timestamps_expected = [0, 1, 2, 3, 4, 5].to_vec();
    remove_resets(&mut values, &timestamps_expected, 0);
    let values_expected = [100.0, 100.0, 125.0, 125.0, 145.0, 195.0].to_vec();
    test_rows_equal(&values, &timestamps_expected, &values_expected, &timestamps_expected);
    // verify that staleness interval is respected during resets
    // see https://github.com/VictoriaMetrics/VictoriaMetrics/issues/8072
    let mut values = [10.0, 12.0, 14.0, 4.0, 6.0, 8.0, 6.0, 8.0, 4.0, 6.0].to_vec();
    let timestamps = [10, 20, 30, 60, 70, 80, 90, 100, 120, 130].to_vec();
    let values_expected = [10.0, 12.0, 14.0, 4.0, 6.0, 8.0, 14.0, 16.0, 4.0, 6.0].to_vec();
    remove_resets(&mut values, &timestamps, 10);
    test_rows_equal(&values, &timestamps, &values_expected, &timestamps);
    // verify that staleness is respected if there was no counter reset
    // but correction was made previously
    let mut values = [10.0, 12.0, 2.0, 4.0].to_vec();
    let timestamps = [10, 20, 30, 60].to_vec();
    let values_expected = [10.0, 12.0, 14.0, 4.0].to_vec();
    remove_resets(&mut values, &timestamps, 10);
    test_rows_equal(&values, &timestamps, &values_expected, &timestamps);
    // verify results always increase monotonically with possible float operations precision error
    let mut values =
        [34.094223, 2.7518, 2.140669, 0.044878, 1.887095, 2.546569, 2.490149, 0.045, 0.035684, 0.062454, 0.058296]
            .to_vec();
    let timestamps_expected = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10].to_vec();
    remove_resets(&mut values, &timestamps_expected, 0);
    let mut prev = 0.0;
    for (i, &v) in values.iter().enumerate() {
        assert!(v >= prev, "unexpected value keep getting bigger {i}; cur {v}; pre {prev}");
        prev = v;
    }
}

#[test]
fn delta_values() {
    delta(&mut []);
    let mut values = [123.0].to_vec();
    delta(&mut values);
    let values_expected = [0.0].to_vec();
    test_rows_equal(&values, &TEST_TIMESTAMPS[..1], &values_expected, &TEST_TIMESTAMPS[..1]);
    let mut values = TEST_VALUES.to_vec();
    delta(&mut values);
    let values_expected = [-89.0, 10.0, -23.0, 33.0, -20.0, 65.0, -87.0, 32.0, -12.0, 2.0, 0.0, 0.0].to_vec();
    test_rows_equal(&values, &TEST_TIMESTAMPS, &values_expected, &TEST_TIMESTAMPS);
    // remove counter resets
    let mut values = TEST_VALUES.to_vec();
    remove_resets(&mut values, &TEST_TIMESTAMPS, 0);
    delta(&mut values);
    let values_expected = [34.0, 10.0, 21.0, 33.0, 34.0, 65.0, 12.0, 32.0, 32.0, 2.0, 0.0, 0.0].to_vec();
    test_rows_equal(&values, &TEST_TIMESTAMPS, &values_expected, &TEST_TIMESTAMPS);
}

#[test]
fn deriv_values() {
    deriv(&mut [], &[]);
    let mut values = [123.0].to_vec();
    deriv(&mut values, &TEST_TIMESTAMPS[..1]);
    let values_expected = [0.0].to_vec();
    test_rows_equal(&values, &TEST_TIMESTAMPS[..1], &values_expected, &TEST_TIMESTAMPS[..1]);
    let mut values = TEST_VALUES.to_vec();
    deriv(&mut values, &TEST_TIMESTAMPS);
    let values_expected = [
        -8900.0,
        1111.111111111111,
        -1916.6666666666665,
        2538.4615384615386,
        -1818.1818181818182,
        3611.1111111111113,
        -43500.0,
        1882.3529411764705,
        -666.6666666666667,
        400.0,
        0.0,
        0.0,
    ]
    .to_vec();
    test_rows_equal(&values, &TEST_TIMESTAMPS, &values_expected, &TEST_TIMESTAMPS);
    // remove counter resets
    let mut values = TEST_VALUES.to_vec();
    remove_resets(&mut values, &TEST_TIMESTAMPS, 0);
    deriv(&mut values, &TEST_TIMESTAMPS);
    let values_expected = [
        3400.0,
        1111.111111111111,
        1750.0,
        2538.4615384615386,
        3090.909090909091,
        3611.1111111111113,
        6000.0,
        1882.3529411764705,
        1777.7777777777778,
        400.0,
        0.0,
        0.0,
    ]
    .to_vec();
    test_rows_equal(&values, &TEST_TIMESTAMPS, &values_expected, &TEST_TIMESTAMPS);
    // duplicate timestamps
    let mut values = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0].to_vec();
    let timestamps = [100, 100, 200, 200, 300, 400, 400].to_vec();
    deriv(&mut values, &timestamps);
    let values_expected = [0.0, 20.0, 20.0, 20.0, 10.0, 10.0, 10.0].to_vec();
    test_rows_equal(&values, &timestamps, &values_expected, &timestamps);
}

#[test]
fn rollup_duration_over_time() {
    let f = |x: f64, expected: f64| test_rollup_func("duration_over_time", &[me(), scalar(x)], expected);
    f(-123.0, 0.0);
    f(0.0, 0.0);
    f(0.001, 0.0);
    f(0.005, 0.007);
    f(0.01, 0.036);
    f(0.02, 0.125);
    f(1.0, 0.125);
    f(100.0, 0.125);
}

#[test]
fn rollup_share_le_over_time() {
    let f = |x: f64, expected: f64| test_rollup_func("share_le_over_time", &[me(), scalar(x)], expected);
    f(-123.0, 0.0);
    f(0.0, 0.0);
    f(10.0, 0.0);
    f(12.0, 0.08333333333333333);
    f(30.0, 0.16666666666666666);
    f(50.0, 0.75);
    f(100.0, 0.9166666666666666);
    f(123.0, 1.0);
    f(1000.0, 1.0);
}

#[test]
fn rollup_share_gt_over_time() {
    let f = |x: f64, expected: f64| test_rollup_func("share_gt_over_time", &[me(), scalar(x)], expected);
    f(-123.0, 1.0);
    f(0.0, 1.0);
    f(10.0, 1.0);
    f(12.0, 0.9166666666666666);
    f(30.0, 0.8333333333333334);
    f(50.0, 0.25);
    f(100.0, 0.08333333333333333);
    f(123.0, 0.0);
    f(1000.0, 0.0);
}

#[test]
fn rollup_share_eq_over_time() {
    let f = |x: f64, expected: f64| test_rollup_func("share_eq_over_time", &[me(), scalar(x)], expected);
    f(-123.0, 0.0);
    f(34.0, 0.3333333333333333);
    f(44.0, 0.16666666666666666);
    f(123.0, 0.08333333333333333);
    f(1000.0, 0.0);
}

#[test]
fn rollup_count_le_over_time() {
    let f = |x: f64, expected: f64| test_rollup_func("count_le_over_time", &[me(), scalar(x)], expected);
    f(-123.0, 0.0);
    f(0.0, 0.0);
    f(10.0, 0.0);
    f(12.0, 1.0);
    f(30.0, 2.0);
    f(50.0, 9.0);
    f(100.0, 11.0);
    f(123.0, 12.0);
    f(1000.0, 12.0);
}

#[test]
fn rollup_count_gt_over_time() {
    let f = |x: f64, expected: f64| test_rollup_func("count_gt_over_time", &[me(), scalar(x)], expected);
    f(-123.0, 12.0);
    f(0.0, 12.0);
    f(10.0, 12.0);
    f(12.0, 11.0);
    f(30.0, 10.0);
    f(50.0, 3.0);
    f(100.0, 1.0);
    f(123.0, 0.0);
    f(1000.0, 0.0);
}

#[test]
fn rollup_count_eq_over_time() {
    let f = |x: f64, expected: f64| test_rollup_func("count_eq_over_time", &[me(), scalar(x)], expected);
    f(-123.0, 0.0);
    f(0.0, 0.0);
    f(34.0, 4.0);
    f(123.0, 1.0);
    f(12.0, 1.0);
}

#[test]
fn rollup_count_ne_over_time() {
    let f = |x: f64, expected: f64| test_rollup_func("count_ne_over_time", &[me(), scalar(x)], expected);
    f(-123.0, 12.0);
    f(0.0, 12.0);
    f(34.0, 8.0);
    f(123.0, 11.0);
    f(12.0, 11.0);
}

#[test]
fn rollup_sum_le_over_time() {
    let f = |x: f64, expected: f64| test_rollup_func("sum_le_over_time", &[me(), scalar(x)], expected);
    f(-123.0, 0.0);
    f(0.0, 0.0);
    f(10.0, 0.0);
    f(12.0, 12.0);
    f(30.0, 33.0);
    f(50.0, 289.0);
    f(100.0, 442.0);
    f(123.0, 565.0);
    f(1000.0, 565.0);
}

#[test]
fn rollup_sum_gt_over_time() {
    let f = |x: f64, expected: f64| test_rollup_func("sum_gt_over_time", &[me(), scalar(x)], expected);
    f(-123.0, 565.0);
    f(0.0, 565.0);
    f(10.0, 565.0);
    f(12.0, 553.0);
    f(30.0, 532.0);
    f(50.0, 276.0);
    f(100.0, 123.0);
    f(123.0, 0.0);
    f(1000.0, 0.0);
}

#[test]
fn rollup_sum_eq_over_time() {
    let f = |x: f64, expected: f64| test_rollup_func("sum_eq_over_time", &[me(), scalar(x)], expected);
    f(-123.0, 0.0);
    f(0.0, 0.0);
    f(10.0, 0.0);
    f(12.0, 12.0);
    f(30.0, 0.0);
    f(50.0, 0.0);
    f(100.0, 0.0);
    f(123.0, 123.0);
    f(1000.0, 0.0);
}

#[test]
fn rollup_quantile_over_time() {
    let f = |x: f64, expected: f64| test_rollup_func("quantile_over_time", &[scalar(x), me()], expected);
    f(-123.0, f64::NEG_INFINITY);
    f(-0.5, f64::NEG_INFINITY);
    f(0.0, 12.0);
    f(0.1, 22.1);
    f(0.5, 34.0);
    f(0.9, 94.50000000000001);
    f(1.0, 123.0);
    f(234.0, f64::INFINITY);
}

#[test]
fn rollup_predict_linear() {
    let f = |x: f64, expected: f64| test_rollup_func("predict_linear", &[me(), scalar(x)], expected);
    f(0e-3, 65.07405077267295);
    f(50e-3, 51.7311206569699);
    f(100e-3, 38.38819054126685);
    f(200e-3, 11.702330309860756);
}

#[test]
fn rollup_hoeffding_bound_lower() {
    let f = |x: f64, expected: f64| test_rollup_func("hoeffding_bound_lower", &[scalar(x), me()], expected);
    f(0.5, 28.21949401521037);
    f(-1.0, 47.083333333333336);
    f(0.0, 47.083333333333336);
    f(1.0, -INF);
    f(2.0, -INF);
    f(0.1, 39.72878000047643);
    f(0.9, 12.701803086472331);
}

#[test]
fn rollup_hoeffding_bound_upper() {
    let f = |x: f64, expected: f64| test_rollup_func("hoeffding_bound_upper", &[scalar(x), me()], expected);
    f(0.5, 65.9471726514563);
    f(-1.0, 47.083333333333336);
    f(0.0, 47.083333333333336);
    f(1.0, INF);
    f(2.0, INF);
    f(0.1, 54.43788666619024);
    f(0.9, 81.46486358019433);
}

#[test]
fn rollup_holt_winters() {
    let f =
        |sf: f64, tf: f64, expected: f64| test_rollup_func("holt_winters", &[me(), scalar(sf), scalar(tf)], expected);
    f(-1.0, 0.5, NAN);
    f(0.0, 0.5, -856.0);
    f(1.0, 0.5, 34.0);
    f(2.0, 0.5, NAN);
    f(0.5, -1.0, NAN);
    f(0.5, 0.0, -54.1474609375);
    f(0.5, 1.0, 25.25);
    f(0.5, 2.0, NAN);
    f(0.5, 0.5, 34.97794532775879);
    f(0.1, 0.5, -131.30529492371622);
    f(0.1, 0.1, -397.3307790780296);
    f(0.5, 0.1, -5.791530520284198);
    f(0.5, 0.9, 25.498906408926757);
    f(0.9, 0.9, 33.99637566941818);
}

#[test]
fn linear_regression() {
    let f = |values: &[f64], timestamps: &[i64], exp_v: f64, exp_k: f64| {
        let (v, k) = funcs::linear_regression(values, timestamps, timestamps[0] + 100);
        for (got, want) in [(v, exp_v), (k, exp_k)] {
            // Like Go, any value passes when NaN is expected but a number is returned.
            if got.is_nan() {
                assert!(want.is_nan(), "got {got}; want {want}");
            } else {
                let eps: f64 = (got - want).abs();
                assert!(eps.is_nan() || eps <= 1e-14, "got {got}; want {want}");
            }
        }
    };
    f(&[1.0], &[1], NAN, NAN);
    f(&[1.0, 2.0], &[100, 300], 1.5, 5.0);
    f(&[2.0, 4.0, 6.0, 8.0, 10.0], &[100, 200, 300, 400, 500], 4.0, 20.0);
}

#[test]
fn rollup_new_rollup_func_success() {
    let f = |name: &str, expected: f64| test_rollup_func(name, &[me()], expected);
    f("default_rollup", 34.0);
    f("changes", 11.0);
    f("changes_prometheus", 10.0);
    f("delta", 34.0);
    f("delta_prometheus", -89.0);
    f("deriv", -266.85860231406093);
    f("deriv_fast", -712.0);
    f("idelta", 0.0);
    f("increase", 398.0);
    f("increase_prometheus", 275.0);
    f("irate", 0.0);
    f("outlier_iqr_over_time", NAN);
    f("rate", 2200.0);
    f("rate_prometheus", 2200.0);
    f("resets", 5.0);
    f("range_over_time", 111.0);
    f("avg_over_time", 47.083333333333336);
    f("mad_over_time", 10.0);
    f("min_over_time", 12.0);
    f("max_over_time", 123.0);
    f("tmin_over_time", 0.08);
    f("tmax_over_time", 0.005);
    f("tfirst_over_time", 0.005);
    f("tlast_change_over_time", 0.12);
    f("tlast_over_time", 0.13);
    f("sum_over_time", 565.0);
    f("sum2_over_time", 37951.0);
    f("geomean_over_time", 39.33466603189148);
    f("count_over_time", 12.0);
    f("stale_samples_over_time", 0.0);
    f("stddev_over_time", 30.752935722554287);
    f("stdvar_over_time", 945.7430555555555);
    f("first_over_time", 123.0);
    f("last_over_time", 34.0);
    f("integrate", 0.817);
    f("distinct_over_time", 8.0);
    f("ideriv", 0.0);
    f("decreases_over_time", 5.0);
    f("increases_over_time", 5.0);
    f("increase_pure", 398.0);
    f("ascent_over_time", 142.0);
    f("descent_over_time", 231.0);
    f("zscore_over_time", -0.4254336383156416);
    f("timestamp", 0.13);
    f("timestamp_with_name", 0.13);
    f("mode_over_time", 34.0);
    f("rate_over_sum", 4520.0);
}

#[test]
fn rollup_new_rollup_func_error() {
    assert!(get_rollup_func("non-existing-func").is_none());
    let f = |name: &str, args: &[RollupArg]| {
        let nrf = get_rollup_func(name).unwrap_or_else(|| panic!("cannot obtain {name:?}"));
        assert!(nrf.call(args).is_err(), "expecting non-nil error for {name}");
    };
    f("default_rollup", &[]);
    f("holt_winters", &[]);
    f("predict_linear", &[]);
    f("quantile_over_time", &[]);
    f("quantiles_over_time", &[]);
    f("holt_winters", &[me(), me(), me()]);
    f("holt_winters", &[me(), me(), me()]);
    f("holt_winters", &[me(), scalar(321.0), me()]);
    f("predict_linear", &[me(), me()]);
    f("predict_linear", &[me(), me()]);
    f("quantile_over_time", &[me(), me()]);
    f("quantiles_over_time", &[me(), me()]);
}

#[path = "config_tests.rs"]
mod config_tests;
#[path = "no_window_tests.rs"]
mod no_window_tests;
