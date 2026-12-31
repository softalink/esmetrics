//! Generated from `TestRollupFuncsNoWindow` in `rollup_test.go`.
use super::TEST_TIMESTAMPS;
use super::TEST_VALUES;
use super::funcs;
use super::test_rows_equal;
use super::*;

const NAN: f64 = f64::NAN;

#[test]
fn rollup_funcs_no_window() {
    {
        // first
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_first),
            start: 0,
            end: 160,
            step: 40,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 24);
        let values_expected = [NAN, 123.0, 54.0, 44.0, 34.0].to_vec();
        let timestamps_expected = [0, 40, 80, 120, 160].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // count
        let mut rc = RollupConfig {
            func: RollupFunc::Count,
            start: 0,
            end: 160,
            step: 40,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 24);
        let values_expected = [NAN, 4.0, 4.0, 3.0, 1.0].to_vec();
        let timestamps_expected = [0, 40, 80, 120, 160].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // min
        let mut rc = RollupConfig {
            func: RollupFunc::Min,
            start: 0,
            end: 160,
            step: 40,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 24);
        let values_expected = [NAN, 21.0, 12.0, 32.0, 34.0].to_vec();
        let timestamps_expected = [0, 40, 80, 120, 160].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // max
        let mut rc = RollupConfig {
            func: RollupFunc::Max,
            start: 0,
            end: 160,
            step: 40,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 24);
        let values_expected = [NAN, 123.0, 99.0, 44.0, 34.0].to_vec();
        let timestamps_expected = [0, 40, 80, 120, 160].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // sum
        let mut rc = RollupConfig {
            func: RollupFunc::Sum,
            start: 0,
            end: 160,
            step: 40,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 24);
        let values_expected = [NAN, 222.0, 199.0, 110.0, 34.0].to_vec();
        let timestamps_expected = [0, 40, 80, 120, 160].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // delta
        let mut rc = RollupConfig {
            func: RollupFunc::Delta,
            start: 0,
            end: 160,
            step: 40,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 24);
        let values_expected = [NAN, 21.0, -9.0, 22.0, 0.0].to_vec();
        let timestamps_expected = [0, 40, 80, 120, 160].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // delta_prometheus
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_delta_prometheus),
            start: 0,
            end: 160,
            step: 40,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 24);
        let values_expected = [NAN, -102.0, -42.0, -10.0, NAN].to_vec();
        let timestamps_expected = [0, 40, 80, 120, 160].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // idelta
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_idelta),
            start: 10,
            end: 130,
            step: 40,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 24);
        let values_expected = [123.0, 33.0, -87.0, 0.0].to_vec();
        let timestamps_expected = [10, 50, 90, 130].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // lag
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_lag),
            start: 0,
            end: 160,
            step: 40,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 24);
        let values_expected = [NAN, 0.004, 0.0, 0.0, 0.03].to_vec();
        let timestamps_expected = [0, 40, 80, 120, 160].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // lifetime_1
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_lifetime),
            start: 0,
            end: 160,
            step: 40,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 24);
        let values_expected = [NAN, 0.031, 0.044, 0.04, 0.01].to_vec();
        let timestamps_expected = [0, 40, 80, 120, 160].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // lifetime_2
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_lifetime),
            start: 0,
            end: 160,
            step: 40,
            window: 200,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 47);
        let values_expected = [NAN, 0.031, 0.075, 0.115, 0.125].to_vec();
        let timestamps_expected = [0, 40, 80, 120, 160].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // scrape_interval_1
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_scrape_interval),
            start: 0,
            end: 160,
            step: 40,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 24);
        let values_expected = [NAN, 0.010333333333333333, 0.011, 0.013333333333333334, 0.01].to_vec();
        let timestamps_expected = [0, 40, 80, 120, 160].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // scrape_interval_2
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_scrape_interval),
            start: 0,
            end: 160,
            step: 40,
            window: 80,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 35);
        let values_expected = [NAN, 0.010333333333333333, 0.010714285714285714, 0.012, 0.0125].to_vec();
        let timestamps_expected = [0, 40, 80, 120, 160].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // changes
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_changes),
            start: 0,
            end: 160,
            step: 40,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 24);
        let values_expected = [NAN, 4.0, 4.0, 3.0, 0.0].to_vec();
        let timestamps_expected = [0, 40, 80, 120, 160].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // changes_prometheus
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_changes_prometheus),
            start: 0,
            end: 160,
            step: 40,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 24);
        let values_expected = [NAN, 3.0, 3.0, 2.0, 0.0].to_vec();
        let timestamps_expected = [0, 40, 80, 120, 160].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // changes_small_window
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_changes),
            start: 0,
            end: 45,
            step: 9,
            window: 9,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 16);
        let values_expected = [NAN, 1.0, 1.0, 1.0, 1.0, 0.0].to_vec();
        let timestamps_expected = [0, 9, 18, 27, 36, 45].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // resets
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_resets),
            start: 0,
            end: 160,
            step: 40,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 24);
        let values_expected = [NAN, 2.0, 2.0, 1.0, 0.0].to_vec();
        let timestamps_expected = [0, 40, 80, 120, 160].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // avg
        let mut rc = RollupConfig {
            func: RollupFunc::Avg,
            start: 0,
            end: 160,
            step: 40,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 24);
        let values_expected = [NAN, 55.5, 49.75, 36.666666666666664, 34.0].to_vec();
        let timestamps_expected = [0, 40, 80, 120, 160].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // deriv
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_deriv_slow),
            start: 0,
            end: 160,
            step: 40,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 24);
        let values_expected = [NAN, -2879.310344827588, 127.87627310448904, -496.5831435079728, 0.0].to_vec();
        let timestamps_expected = [0, 40, 80, 120, 160].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // deriv_fast
        let mut rc = RollupConfig {
            func: RollupFunc::DerivFast,
            start: 0,
            end: 20,
            step: 4,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 14);
        let values_expected = [NAN, NAN, NAN, 0.0, -8900.0, 0.0].to_vec();
        let timestamps_expected = [0, 4, 8, 12, 16, 20].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // ideriv
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_ideriv),
            start: 0,
            end: 160,
            step: 40,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 24);
        let values_expected = [NAN, -1916.6666666666665, -43500.0, 400.0, 0.0].to_vec();
        let timestamps_expected = [0, 40, 80, 120, 160].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // stddev
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_stddev),
            start: 0,
            end: 160,
            step: 40,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 24);
        let values_expected = [NAN, 39.81519810323691, 32.080952292598795, 5.2493385826745405, 0.0].to_vec();
        let timestamps_expected = [0, 40, 80, 120, 160].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // integrate
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_integrate),
            start: 0,
            end: 160,
            step: 40,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 24);
        // At tEnd=160 the series has no samples past the window (last sample is at
        // ts=130), so integrate() must not extrapolate prevValue through tEnd.
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/9474
        let values_expected = [NAN, 2.148, 1.593, 1.156, 0.34].to_vec();
        let timestamps_expected = [0, 40, 80, 120, 160].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // integrate_past_series_end
        // Constant series of value 1.0 from t=0..3600s (1h) at 60s step.
        // Query integrate(metric[1h]) across t=0..10800s with 600s step.
        // For t=0..3600s the window overlap with the data is [0,t], so the integral grows from 0 to 3600 (seconds).
        // After the series ends, integrate must NOT keep accruing 3600 — it
        // should taper to 0 once the lookbehind window is entirely past the
        // last sample.
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/9474
        let test_values: Vec<i64> = (0..=3_600_000).step_by(60_000).collect();
        let test_timestamps = vec![1.0; test_values.len()];
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_integrate),
            start: 0,
            end: 10_800_000,
            step: 600_000,
            window: 3_600_000,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        rc.exec(&mut values, &test_timestamps, &test_values);
        for (i, &ti) in rc.timestamps.iter().enumerate() {
            let v = values[i];
            // For t<=3600s the window overlaps [0,ti], so the integral equals ti in seconds.
            if ti <= 3_600_000 {
                assert_eq!(v, (ti / 1000) as f64, "unexpected integrate result at t={}s", ti / 1000);
                continue;
            }
            // For 3600s<t<7200s the integral shrinks linearly from 3600 to 0.
            if ti < 7_200_000 {
                assert_eq!(v, ((7_200_000 - ti) / 1000) as f64, "unexpected integrate result at t={}s", ti / 1000);
                continue;
            }
            // The window is entirely past the data end.
            assert!(v.is_nan(), "unexpected integrate result at t={}s, want=NaN got={v}", ti / 1000);
        }
    }
    {
        // distinct_over_time_1
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_distinct),
            start: 0,
            end: 160,
            step: 40,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 24);
        let values_expected = [NAN, 4.0, 4.0, 3.0, 1.0].to_vec();
        let timestamps_expected = [0, 40, 80, 120, 160].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // distinct_over_time_2
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_distinct),
            start: 0,
            end: 160,
            step: 40,
            window: 80,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 35);
        let values_expected = [NAN, 4.0, 7.0, 6.0, 3.0].to_vec();
        let timestamps_expected = [0, 40, 80, 120, 160].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // mode_over_time
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_mode_over_time),
            start: 0,
            end: 160,
            step: 40,
            window: 80,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 35);
        let values_expected = [NAN, 21.0, 34.0, 34.0, 34.0].to_vec();
        let timestamps_expected = [0, 40, 80, 120, 160].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // rate_over_sum
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_rate_over_sum),
            start: 0,
            end: 160,
            step: 40,
            window: 80,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 35);
        let values_expected = [NAN, 2775.0, 5262.5, 3862.5, 1800.0].to_vec();
        let timestamps_expected = [0, 40, 80, 120, 160].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // zscore_over_time
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_zscore_over_time),
            start: 0,
            end: 160,
            step: 40,
            window: 80,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 35);
        let values_expected = [NAN, -0.86650328627136, -1.1200838283548589, -0.40035755084856683, NAN].to_vec();
        let timestamps_expected = [0, 40, 80, 120, 160].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
}
