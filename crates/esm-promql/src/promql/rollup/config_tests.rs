//! Generated from the `rollupConfig` tests of `rollup_test.go`.
use super::TEST_TIMESTAMPS;
use super::TEST_VALUES;
use super::funcs;
use super::test_rows_equal;
use super::*;
use esm_encoding::decimal::STALE_NAN;

const NAN: f64 = f64::NAN;

#[test]
fn rollup_no_window_no_points() {
    {
        // beforeStart
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_first),
            start: 0,
            end: 4,
            step: 1,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 12);
        let values_expected = [NAN, NAN, NAN, NAN, NAN].to_vec();
        let timestamps_expected = [0, 1, 2, 3, 4].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // afterEnd
        let mut rc = RollupConfig {
            func: RollupFunc::Delta,
            start: 120,
            end: 148,
            step: 4,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_ne!(samples_scanned, 0);
        let values_expected = [2.0, 0.0, 0.0, 0.0, NAN, NAN, NAN, NAN].to_vec();
        let timestamps_expected = [120, 124, 128, 132, 136, 140, 144, 148].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
}

#[test]
fn rollup_window_no_points() {
    {
        // beforeStart
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_first),
            start: 0,
            end: 4,
            step: 1,
            window: 3,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 12);
        let values_expected = [NAN, NAN, NAN, NAN, NAN].to_vec();
        let timestamps_expected = [0, 1, 2, 3, 4].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // afterEnd
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_first),
            start: 161,
            end: 191,
            step: 10,
            window: 3,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 12);
        let values_expected = [NAN, NAN, NAN, NAN].to_vec();
        let timestamps_expected = [161, 171, 181, 191].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
}

#[test]
fn rollup_no_window_partial_points() {
    {
        // beforeStart
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_first),
            start: 0,
            end: 25,
            step: 5,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 15);
        let values_expected = [NAN, 123.0, NAN, 34.0, NAN, 44.0].to_vec();
        let timestamps_expected = [0, 5, 10, 15, 20, 25].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // afterEnd
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_first),
            start: 100,
            end: 160,
            step: 20,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 16);
        let values_expected = [44.0, 32.0, 34.0, NAN].to_vec();
        let timestamps_expected = [100, 120, 140, 160].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // middle
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_first),
            start: -50,
            end: 150,
            step: 50,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 24);
        let values_expected = [NAN, NAN, 123.0, 34.0, 32.0].to_vec();
        let timestamps_expected = [-50, 0, 50, 100, 150].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
}

#[test]
fn rollup_window_partial_points() {
    {
        // beforeStart
        let mut rc = RollupConfig {
            func: RollupFunc::Last,
            start: 0,
            end: 20,
            step: 5,
            window: 8,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 16);
        let values_expected = [NAN, 123.0, 123.0, 34.0, 34.0].to_vec();
        let timestamps_expected = [0, 5, 10, 15, 20].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // afterEnd
        let mut rc = RollupConfig {
            func: RollupFunc::Last,
            start: 100,
            end: 160,
            step: 20,
            window: 18,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 16);
        let values_expected = [44.0, 34.0, 34.0, NAN].to_vec();
        let timestamps_expected = [100, 120, 140, 160].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // middle
        let mut rc = RollupConfig {
            func: RollupFunc::Last,
            start: 0,
            end: 150,
            step: 50,
            window: 19,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 15);
        let values_expected = [NAN, 54.0, 44.0, NAN].to_vec();
        let timestamps_expected = [0, 50, 100, 150].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
}

#[test]
fn rollup_funcs_lookback_delta() {
    {
        // 1
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_first),
            start: 80,
            end: 140,
            step: 10,
            lookback_delta: 1,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 18);
        let values_expected = [99.0, NAN, 44.0, NAN, 32.0, 34.0, NAN].to_vec();
        let timestamps_expected = [80, 90, 100, 110, 120, 130, 140].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // 7
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_first),
            start: 80,
            end: 140,
            step: 10,
            lookback_delta: 7,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 18);
        let values_expected = [99.0, NAN, 44.0, NAN, 32.0, 34.0, NAN].to_vec();
        let timestamps_expected = [80, 90, 100, 110, 120, 130, 140].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // 0
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_first),
            start: 80,
            end: 140,
            step: 10,
            lookback_delta: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut values = Vec::new();
        let samples_scanned = rc.exec(&mut values, &TEST_VALUES, &TEST_TIMESTAMPS);
        assert_eq!(samples_scanned, 18);
        let values_expected = [99.0, NAN, 44.0, NAN, 32.0, 34.0, NAN].to_vec();
        let timestamps_expected = [80, 90, 100, 110, 120, 130, 140].to_vec();
        test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
}

#[test]
fn rollup_delta_with_staleness() {
    // there is a gap between samples in the dataset below
    let timestamps = [0, 15000, 30000, 70000].to_vec();
    let values = [1.0, 1.0, 1.0, 1.0].to_vec();
    // if step > gap, then delta will always respect value before gap
    {
        // step>gap
        let mut rc = RollupConfig {
            func: RollupFunc::Delta,
            start: 0,
            end: 70000,
            step: 45000,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut got_values = Vec::new();
        let samples_scanned = rc.exec(&mut got_values, &values, &timestamps);
        assert_eq!(samples_scanned, 7);
        let values_expected = [1.0, 0.0].to_vec();
        let timestamps_expected = [0, 45000].to_vec();
        test_rows_equal(&got_values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    // even if LookbackDelta < gap
    {
        // step>gap;LookbackDelta<gap
        let mut rc = RollupConfig {
            func: RollupFunc::Delta,
            start: 0,
            end: 70000,
            step: 45000,
            lookback_delta: 10000,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut got_values = Vec::new();
        let samples_scanned = rc.exec(&mut got_values, &values, &timestamps);
        assert_eq!(samples_scanned, 7);
        let values_expected = [1.0, 0.0].to_vec();
        let timestamps_expected = [0, 45000].to_vec();
        test_rows_equal(&got_values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    // if step < gap and LookbackDelta==0 then delta will always respect value before gap
    // as LookbackDelta=0 ignores staleness
    {
        // step<gap;LookbackDelta=0
        let mut rc = RollupConfig {
            func: RollupFunc::Delta,
            start: 0,
            end: 70000,
            step: 10000,
            lookback_delta: 0,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut got_values = Vec::new();
        let samples_scanned = rc.exec(&mut got_values, &values, &timestamps);
        assert_eq!(samples_scanned, 8);
        let values_expected = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0].to_vec();
        let timestamps_expected = [0, 10000, 20000, 30000, 40000, 50000, 60000, 70000].to_vec();
        test_rows_equal(&got_values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    // if step < gap and LookbackDelta>0 then delta will respect value before gap
    // only if it is not stale according to LookbackDelta
    {
        // step<gap;LookbackDelta>0
        let mut rc = RollupConfig {
            func: RollupFunc::Delta,
            start: 0,
            end: 70000,
            step: 10000,
            window: 0,
            max_points_per_series: 10000,
            lookback_delta: 30000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut got_values = Vec::new();
        let samples_scanned = rc.exec(&mut got_values, &values, &timestamps);
        assert_eq!(samples_scanned, 8);
        let values_expected = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0].to_vec();
        let timestamps_expected = [0, 10000, 20000, 30000, 40000, 50000, 60000, 70000].to_vec();
        test_rows_equal(&got_values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    // there is a staleness marker between samples in the dataset below
    let timestamps = [0, 10000, 20000, 30000, 40000].to_vec();
    let values = [1.0, 1.0, 1.0, STALE_NAN, 1.0].to_vec();
    {
        // staleness marker
        let mut rc = RollupConfig {
            func: RollupFunc::Delta,
            start: 0,
            end: 40000,
            step: 10000,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut got_values = Vec::new();
        let samples_scanned = rc.exec(&mut got_values, &values, &timestamps);
        assert_eq!(samples_scanned, 10);
        let values_expected = [1.0, 0.0, 0.0, NAN, 1.0].to_vec();
        let timestamps_expected = [0, 10000, 20000, 30000, 40000].to_vec();
        test_rows_equal(&got_values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    {
        // issue-8935
        // https://github.com/VictoriaMetrics/VictoriaMetrics/issues/8935
        // below dataset has a gap that exceeds LookbackDelta.
        // The step is picked in a way that on [60e3-90e3] window
        // the prevValue will be NaN, but 60e3-55e3 still matches
        // timestamp=10e3 and stores its value as realPrevValue.
        // This results into delta=1-50=-49 increase result.
        // The fix makes it to deduct LookbackDelta not from window start
        // but from first captured data point in the window, so it becomes 70e3-55e3=15e3.
        // And realPrevValue becomes NaN due to staleness detection.
        let timestamps = [0, 10000, 70000, 80000].to_vec();
        let values = [50.0, 50.0, 1.0, 1.0].to_vec();
        let mut rc = RollupConfig {
            func: RollupFunc::Delta,
            start: 0,
            end: 90000,
            step: 30000,
            lookback_delta: 55000,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut got_values = Vec::new();
        let _ = rc.exec(&mut got_values, &values, &timestamps);
        let values_expected = [0.0, 0.0, 0.0, 1.0].to_vec();
        let timestamps_expected = [0, 30000, 60000, 90000].to_vec();
        test_rows_equal(&got_values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
}

#[test]
fn rollup_increase_pure_with_staleness() {
    // there is a gap between samples in the dataset below
    let timestamps = [0, 15000, 30000, 70000].to_vec();
    let values = [1.0, 1.0, 1.0, 1.0].to_vec();
    // if step > gap, then delta will always respect value before gap
    {
        // step>gap
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_increase_pure),
            start: 0,
            end: 70000,
            step: 45000,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut got_values = Vec::new();
        let samples_scanned = rc.exec(&mut got_values, &values, &timestamps);
        assert_eq!(samples_scanned, 7);
        let values_expected = [1.0, 0.0].to_vec();
        let timestamps_expected = [0, 45000].to_vec();
        test_rows_equal(&got_values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    // even if LookbackDelta < gap
    {
        // step>gap;LookbackDelta<gap
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_increase_pure),
            start: 0,
            end: 70000,
            step: 45000,
            lookback_delta: 10000,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut got_values = Vec::new();
        let samples_scanned = rc.exec(&mut got_values, &values, &timestamps);
        assert_eq!(samples_scanned, 7);
        let values_expected = [1.0, 0.0].to_vec();
        let timestamps_expected = [0, 45000].to_vec();
        test_rows_equal(&got_values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    // if step < gap and LookbackDelta==0 then delta will always respect value before gap
    // as LookbackDelta=0 ignores staleness
    {
        // step<gap;LookbackDelta=0
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_increase_pure),
            start: 0,
            end: 70000,
            step: 10000,
            lookback_delta: 0,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut got_values = Vec::new();
        let samples_scanned = rc.exec(&mut got_values, &values, &timestamps);
        assert_eq!(samples_scanned, 8);
        let values_expected = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0].to_vec();
        let timestamps_expected = [0, 10000, 20000, 30000, 40000, 50000, 60000, 70000].to_vec();
        test_rows_equal(&got_values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    // if step < gap and LookbackDelta>0 then delta will respect value before gap
    // only if it is not stale according to LookbackDelta
    {
        // step<gap;LookbackDelta>0
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_increase_pure),
            start: 0,
            end: 70000,
            step: 10000,
            window: 0,
            max_points_per_series: 10000,
            lookback_delta: 30000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut got_values = Vec::new();
        let samples_scanned = rc.exec(&mut got_values, &values, &timestamps);
        assert_eq!(samples_scanned, 8);
        let values_expected = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0].to_vec();
        let timestamps_expected = [0, 10000, 20000, 30000, 40000, 50000, 60000, 70000].to_vec();
        test_rows_equal(&got_values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    // there is a staleness marker between samples in the dataset below
    let timestamps = [0, 10000, 20000, 30000, 40000].to_vec();
    let values = [1.0, 1.0, 1.0, STALE_NAN, 1.0].to_vec();
    {
        // staleness marker
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_increase_pure),
            start: 0,
            end: 40000,
            step: 10000,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut got_values = Vec::new();
        let samples_scanned = rc.exec(&mut got_values, &values, &timestamps);
        assert_eq!(samples_scanned, 10);
        let values_expected = [1.0, 0.0, 0.0, NAN, 1.0].to_vec();
        let timestamps_expected = [0, 10000, 20000, 30000, 40000].to_vec();
        test_rows_equal(&got_values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
}

#[test]
fn rollup_changes_with_staleness() {
    // there is a gap between samples in the dataset below
    let timestamps = [0, 15000, 30000, 70000].to_vec();
    let values = [1.0, 1.0, 1.0, 1.0].to_vec();
    // if step > gap, then changes will always respect value before gap
    {
        // step>gap
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_changes),
            start: 0,
            end: 70000,
            step: 45000,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut got_values = Vec::new();
        let samples_scanned = rc.exec(&mut got_values, &values, &timestamps);
        assert_eq!(samples_scanned, 7);
        let values_expected = [1.0, 0.0].to_vec();
        let timestamps_expected = [0, 45000].to_vec();
        test_rows_equal(&got_values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    // even if LookbackDelta < gap
    {
        // step>gap;LookbackDelta<gap
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_changes),
            start: 0,
            end: 70000,
            step: 45000,
            lookback_delta: 10000,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut got_values = Vec::new();
        let samples_scanned = rc.exec(&mut got_values, &values, &timestamps);
        assert_eq!(samples_scanned, 7);
        let values_expected = [1.0, 0.0].to_vec();
        let timestamps_expected = [0, 45000].to_vec();
        test_rows_equal(&got_values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    // if step < gap and LookbackDelta>0 then changes will respect value before gap
    // only if it is not stale according to LookbackDelta
    {
        // step<gap;LookbackDelta>0
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_changes),
            start: 0,
            end: 70000,
            step: 10000,
            window: 0,
            max_points_per_series: 10000,
            lookback_delta: 30000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut got_values = Vec::new();
        let samples_scanned = rc.exec(&mut got_values, &values, &timestamps);
        assert_eq!(samples_scanned, 8);
        let values_expected = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0].to_vec();
        let timestamps_expected = [0, 10000, 20000, 30000, 40000, 50000, 60000, 70000].to_vec();
        test_rows_equal(&got_values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    // there is a staleness marker between samples in the dataset below
    let timestamps = [0, 10000, 20000, 30000, 40000].to_vec();
    let values = [1.0, 1.0, 1.0, STALE_NAN, 1.0].to_vec();
    {
        // staleness marker
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_changes),
            start: 0,
            end: 40000,
            step: 10000,
            window: 0,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut got_values = Vec::new();
        let samples_scanned = rc.exec(&mut got_values, &values, &timestamps);
        assert_eq!(samples_scanned, 10);
        let values_expected = [1.0, 0.0, 0.0, 1.0, 1.0].to_vec();
        let timestamps_expected = [0, 10000, 20000, 30000, 40000].to_vec();
        test_rows_equal(&got_values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
    // https://github.com/VictoriaMetrics/VictoriaMetrics/issues/10280
    //
    // When there are gaps between samples that exceed maxPrevInterval,
    // either due to changes in the scrape interval or missing scrapes.
    // For example, if the scrape interval was initially 30s and later changed to 10s,
    // the auto-calculated scrape interval is 10s, with maxPrevInterval inflated to 15s.
    //
    // At t=30s:
    // prevValue is NaN, as the last sample at t=0s is considered stale for t=30s given the maxPrevInterval.
    // realPrevValue is 1, taken from t=0s, since LookbackDelta=0 ignores staleness.
    // the result should be `changes(1, 1) -> 0` instead of `changes(1, NaN)`.
    // At t=100s:
    // preValue is also NaN, as the last sample at t=70s is considered stale for t=100s.
    // realPrevValue is 1, taken from t=70s,
    // result should be `changes(2, 1) -> 1`.
    let timestamps = [0, 30000, 40000, 50000, 60000, 70000, 100000].to_vec();
    let values = [1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 2.0].to_vec();
    {
        // issue-10280
        let mut rc = RollupConfig {
            func: RollupFunc::Plain(funcs::rollup_changes),
            start: 0,
            end: 100000,
            step: 10000,
            max_points_per_series: 10000,
            ..Default::default()
        };
        rc.timestamps = rc.get_timestamps();
        let mut got_values = Vec::new();
        let _ = rc.exec(&mut got_values, &values, &timestamps);
        let values_expected = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0].to_vec();
        let timestamps_expected = [0, 10000, 20000, 30000, 40000, 50000, 60000, 70000, 80000, 90000, 100000].to_vec();
        test_rows_equal(&got_values, &rc.timestamps, &values_expected, &timestamps_expected);
    }
}

#[test]
fn rollup_big_number_of_values() {
    const SRC_VALUES_COUNT: usize = 10_000;
    let mut rc = RollupConfig {
        func: RollupFunc::Last,
        end: SRC_VALUES_COUNT as i64,
        step: SRC_VALUES_COUNT as i64 / 5,
        window: SRC_VALUES_COUNT as i64 / 4,
        max_points_per_series: 10000,
        ..Default::default()
    };
    rc.timestamps = rc.get_timestamps();
    let src_values: Vec<f64> = (0..SRC_VALUES_COUNT).map(|i| i as f64).collect();
    let src_timestamps: Vec<i64> = (0..SRC_VALUES_COUNT).map(|i| i as i64 / 2).collect();
    let mut values = Vec::new();
    let samples_scanned = rc.exec(&mut values, &src_values, &src_timestamps);
    assert_eq!(samples_scanned, 22002);
    let values_expected = [1.0, 4001.0, 8001.0, 9999.0, NAN, NAN].to_vec();
    let timestamps_expected = [0, 2000, 4000, 6000, 8000, 10000].to_vec();
    test_rows_equal(&values, &rc.timestamps, &values_expected, &timestamps_expected);
}

#[test]
fn rollup_delta() {
    let f = |prev: f64, real_prev: f64, real_next: f64, values: &[f64], expected: f64| {
        let mut rfa = RollupFuncArg {
            prev_value: prev,
            values,
            real_prev_value: real_prev,
            real_next_value: real_next,
            ..Default::default()
        };
        check_value(funcs::rollup_delta(&mut rfa), expected);
    };
    f(NAN, NAN, NAN, &[], NAN);
    f(NAN, NAN, NAN, &[1.0], 1.0);
    f(NAN, NAN, NAN, &[10.0], 0.0);
    f(NAN, NAN, NAN, &[100.0], 0.0);
    f(NAN, NAN, NAN, &[1.0, 2.0, 3.0], 3.0);
    f(1.0, NAN, NAN, &[1.0, 2.0, 3.0], 2.0);
    f(NAN, NAN, NAN, &[5.0, 6.0, 8.0], 8.0);
    f(2.0, NAN, NAN, &[5.0, 6.0, 8.0], 6.0);
    f(NAN, NAN, NAN, &[100.0, 100.0], 0.0);
    f(NAN, NAN, NAN, &[1000.0], 0.0);
    f(NAN, NAN, NAN, &[1000.0, 1000.0], 0.0);
    f(NAN, NAN, NAN, &[1000.0, 1001.0, 1002.0], 2.0);
    f(NAN, 900.0, NAN, &[1000.0], 100.0);
    f(NAN, 1000.0, NAN, &[1000.0], 0.0);
    f(NAN, 1100.0, NAN, &[1000.0], -100.0);
    f(NAN, 900.0, NAN, &[1000.0, 1001.0, 1002.0], 102.0);
    f(NAN, NAN, 990.0, &[1000.0], 0.0);
    f(NAN, NAN, 1005.0, &[1000.0], 0.0);
    f(NAN, NAN, 800.0, &[1000.0], 1000.0);
    f(NAN, NAN, 1300.0, &[1000.0], 1000.0);
    f(1.0, NAN, NAN, &[], 0.0);
    f(100.0, NAN, NAN, &[], 0.0);
}

#[test]
fn rollup_deriv_fast_prometheus() {
    let f = |values: &[f64], window: i64, expected: f64| {
        let mut rfa = RollupFuncArg { values, window, ..Default::default() };
        check_value(funcs::rollup_deriv_fast_prometheus(&mut rfa), expected);
    };
    f(&[], 0, NAN);
    f(&[], 10, NAN);
    f(&[0.0, 10.0], 0, NAN);
    f(&[10.0], 10, NAN);
    f(&[0.0, 20.0], 10000, 2.0);
    f(&[0.0, 10.0, 20.0], 10000, 2.0);
}
