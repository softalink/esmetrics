use std::sync::Arc;

use metricsql::{AggrFuncExpr, Expr, FuncExpr, LabelFilter, MetricExpr};
use vm_runtime::querytracer::Tracer;

use super::*;
use crate::product::QueryTenants;

/// The cache is process-wide, so the tests using it run one at a time.
pub(crate) static TEST_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn rollup_result_cache_init_stop() {
    let _lock = TEST_LOCK.lock();
    // in memory
    for _ in 0..5 {
        init_rollup_result_cache("");
        stop_rollup_result_cache();
    }
    // file-based
    let dir = std::env::temp_dir().join("vm-promql").join(std::process::id().to_string());
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("test-rollup-result-cache");
    for _ in 0..3 {
        init_rollup_result_cache(&path);
        stop_rollup_result_cache();
    }
    vm_fs::fs::must_remove_dir(&path);
    vm_fs::fs::must_remove_path(key_prefix_path(&path));
    std::fs::remove_dir(&dir).unwrap();
}

fn series(timestamps: &[i64], values: &[f64]) -> Timeseries {
    Timeseries { values: values.to_vec(), timestamps: timestamps.into(), ..Default::default() }
}

fn check_equal(tss: &[Timeseries], expected: &[Timeseries]) {
    assert_eq!(tss.len(), expected.len(), "unexpected timeseries count");
    for (ts, want) in tss.iter().zip(expected) {
        assert_eq!(ts.metric_name, want.metric_name);
        assert_eq!(ts.values, want.values);
        assert_eq!(ts.timestamps, want.timestamps);
    }
}

/// Results with updates of series aren't mixed with the ones without them, or with updates by another label.
#[test]
fn merge_latest_label_has_own_entries() {
    let _lock = TEST_LOCK.lock();
    init_rollup_result_cache("");
    let ec = |label: &str| EvalConfig {
        start: 1000,
        end: 1000,
        step: 200,
        max_points_per_series: 10_000,
        may_cache: true,
        merge_latest_label: label.to_owned(),
        ..EvalConfig::new(QueryTenants::for_tests())
    };
    let qt = Tracer::new(false, format_args!(""));
    let expr = metricsql::parse("foo").unwrap();
    let labels = ["", "rev", "rev2"];
    for (i, label) in labels.iter().enumerate() {
        let ec = ec(label).copy();
        assert!(global().get_series(&qt, &ec, &expr, 1).0.is_empty(), "unexpected series for {label:?}");
        assert!(global().get_instant_values(&qt, &ec, &expr, 1).is_empty(), "unexpected values for {label:?}");
        global().put_series(&qt, &ec, &expr, 1, &mut [series(&[1000], &[i as f64])]);
        global().put_instant_values(&qt, &ec, &expr, 1, &mut [series(&[1000], &[10.0 + i as f64])]);
    }
    for (i, label) in labels.iter().enumerate() {
        check_equal(&global().get_series(&qt, &ec(label), &expr, 1).0, &[series(&[1000], &[i as f64])]);
        let values = global().get_instant_values(&qt, &ec(label), &expr, 1);
        check_equal(&values, &[series(&[1000], &[10.0 + i as f64])]);
    }
    global().delete_instant_values(&qt, &ec("rev"), &expr, 1);
    assert!(global().get_instant_values(&qt, &ec("rev"), &expr, 1).is_empty());
    assert_eq!(global().get_instant_values(&qt, &ec(""), &expr, 1).len(), 1);
    stop_rollup_result_cache();
}

#[test]
fn rollup_result_cache() {
    let _lock = TEST_LOCK.lock();
    init_rollup_result_cache("");

    reset_rollup_result_cache();
    let window = 456;
    let ec = EvalConfig {
        start: 1000,
        end: 2000,
        step: 200,
        max_points_per_series: 10_000,
        may_cache: true,
        ..EvalConfig::new(QueryTenants::for_tests())
    };
    let mut me = MetricExpr::default();
    me.label_filterss =
        vec![vec![LabelFilter { label: "aaa".into(), value: "xxx".into(), is_negative: false, is_regexp: false }]];
    let fe = Expr::Func(FuncExpr { name: "foo".to_owned(), args: vec![Expr::Metric(me)], ..Default::default() });
    let ae = Expr::AggrFunc(AggrFuncExpr { name: "foobar".to_owned(), args: vec![fe.clone()], ..Default::default() });

    let qt = Tracer::new(false, format_args!(""));
    let put = |expr: &Expr, mut tss: Vec<Timeseries>| global().put_series(&qt, &ec, expr, window, &mut tss);
    let get = |expr: &Expr| global().get_series(&qt, &ec, expr, window);
    let check_nothing = |what: &str| {
        let (tss, new_start) = get(&fe);
        assert_eq!(new_start, ec.start, "unexpected newStart for {what}");
        assert!(tss.is_empty(), "got {} timeseries for {what}, while expecting zero", tss.len());
    };

    // empty
    check_nothing("empty");

    // Store timeseries overlapping with start, without and with an aggregate.
    for expr in [&fe, &ae] {
        reset_rollup_result_cache();
        put(expr, vec![series(&[800, 1000, 1200], &[0.0, 1.0, 2.0])]);
        let (tss, new_start) = get(expr);
        assert_eq!(new_start, 1400);
        check_equal(&tss, &[series(&[1000, 1200], &[1.0, 2.0])]);
    }

    // Store timeseries overlapping with end
    reset_rollup_result_cache();
    put(&fe, vec![series(&[1800, 2000, 2200, 2400], &[333.0, 0.0, 1.0, 2.0])]);
    check_nothing("end-overlap");

    // Store timeseries covered by [start ... end], below start and after end.
    for (what, timestamps) in
        [("full-cover", [1200, 1400, 1600]), ("before-start", [200, 400, 600]), ("after-end", [2200, 2400, 2600])]
    {
        reset_rollup_result_cache();
        put(&fe, vec![series(&timestamps, &[0.0, 1.0, 2.0])]);
        check_nothing(what);
    }

    // Store timeseries bigger than the interval [start ... end]
    let full = series(&[1000, 1200, 1400, 1600, 1800, 2000], &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
    reset_rollup_result_cache();
    put(&fe, vec![series(&[800, 1000, 1200, 1400, 1600, 1800, 2000, 2200], &[0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0])]);
    let (tss, new_start) = get(&fe);
    assert_eq!(new_start, 2200);
    check_equal(&tss, std::slice::from_ref(&full));

    // Store timeseries matching the interval [start ... end]
    reset_rollup_result_cache();
    put(&fe, vec![full.clone()]);
    let (tss, new_start) = get(&fe);
    assert_eq!(new_start, 2200);
    check_equal(&tss, std::slice::from_ref(&full));

    // Store big timeseries, so their marshaled size exceeds 64Kb.
    reset_rollup_result_cache();
    let timestamps: Arc<[i64]> = full.timestamps.clone();
    let big: Vec<Timeseries> = (0..1000)
        .map(|i| {
            let mut ts = Timeseries { values: full.values.clone(), timestamps: timestamps.clone(), ..full.clone() };
            ts.metric_name.metric_group = format!("metric {i}").into_bytes();
            ts
        })
        .collect();
    put(&fe, big.clone());
    let (tss, new_start) = get(&fe);
    assert_eq!(new_start, 2200);
    check_equal(&tss, &big);

    // Store series with identical naming (they shouldn't be stored)
    reset_rollup_result_cache();
    let duplicate = series(&[800, 1000, 1200], &[0.0, 1.0, 2.0]);
    put(&fe, vec![duplicate.clone(), duplicate]);
    check_nothing("duplicate-series");

    // Store multiple time series
    reset_rollup_result_cache();
    put(&fe, vec![series(&[800, 1000, 1200], &[0.0, 1.0, 2.0])]);
    put(&fe, vec![series(&[1800, 2000, 2200, 2400], &[333.0, 0.0, 1.0, 2.0])]);
    put(&fe, vec![series(&[1200, 1400, 1600], &[0.0, 1.0, 2.0])]);
    let (tss, new_start) = get(&fe);
    assert_eq!(new_start, 1400);
    check_equal(&tss, &[series(&[1000, 1200], &[1.0, 2.0])]);

    stop_rollup_result_cache();
}
