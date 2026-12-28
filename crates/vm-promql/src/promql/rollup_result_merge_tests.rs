use super::*;
use crate::product::QueryTenants;

const NAN: f64 = f64::NAN;

fn ts(name: &str, timestamps: &[i64], values: &[f64]) -> Timeseries {
    let mut ts = Timeseries { values: values.to_vec(), timestamps: timestamps.into(), ..Default::default() };
    ts.metric_name.metric_group = name.into();
    ts
}

fn assert_series(got: Option<Vec<Timeseries>>, want: &[Timeseries]) {
    let got = got.expect("unexpected failure to merge series");
    assert_eq!(got.len(), want.len());
    for (a, b) in got.iter().zip(want) {
        assert_eq!(a.metric_name, b.metric_name);
        assert_eq!(a.timestamps, b.timestamps);
        assert_eq!(a.values.len(), b.values.len());
        for (&x, &y) in a.values.iter().zip(&b.values) {
            assert!(x.is_nan() && y.is_nan() || x == y, "got {:?}; want {:?}", a.values, b.values);
        }
    }
}

#[test]
fn merge_series() {
    let ec = EvalConfig {
        start: 1000,
        end: 2000,
        step: 200,
        max_points_per_series: 10_000,
        ..EvalConfig::new(QueryTenants::for_tests())
    };
    let b_start = 1400;
    let qt = Tracer::default();
    let merge = |a: Vec<Timeseries>, b: Vec<Timeseries>, b_start: i64| super::merge_series(&qt, a, b, b_start, &ec);
    let all = [1000, 1200, 1400, 1600, 1800, 2000];
    let head = [1000, 1200];
    let tail = [1400, 1600, 1800, 2000];

    // bStart=ec.Start
    let tss = merge(vec![], vec![ts("", &all, &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0])], 1000);
    assert_series(tss, &[ts("", &all, &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0])]);

    // a-empty
    let tss = merge(vec![], vec![ts("", &tail, &[3.0, 4.0, 5.0, 6.0])], b_start);
    assert_series(tss, &[ts("", &all, &[NAN, NAN, 3.0, 4.0, 5.0, 6.0])]);

    // b-empty
    let tss = merge(vec![ts("", &head, &[2.0, 1.0])], vec![], b_start);
    assert_series(tss, &[ts("", &all, &[2.0, 1.0, NAN, NAN, NAN, NAN])]);

    // non-empty
    let tss = merge(vec![ts("", &head, &[2.0, 1.0])], vec![ts("", &tail, &[3.0, 4.0, 5.0, 6.0])], b_start);
    assert_series(tss, &[ts("", &all, &[2.0, 1.0, 3.0, 4.0, 5.0, 6.0])]);

    // non-empty-distinct-metric-names
    let tss = merge(vec![ts("bar", &head, &[2.0, 1.0])], vec![ts("foo", &tail, &[3.0, 4.0, 5.0, 6.0])], b_start);
    assert_series(
        tss,
        &[ts("foo", &all, &[NAN, NAN, 3.0, 4.0, 5.0, 6.0]), ts("bar", &all, &[2.0, 1.0, NAN, NAN, NAN, NAN])],
    );

    // duplicate-series-a
    let tss = merge(
        vec![ts("", &head, &[2.0, 1.0]), ts("", &head, &[3.0, 3.0])],
        vec![ts("", &tail, &[3.0, 4.0, 5.0, 6.0])],
        b_start,
    );
    assert!(tss.is_none(), "expecting failure to merge series");

    // duplicate-series-b
    let tss = merge(
        vec![ts("", &head, &[1.0, 2.0])],
        vec![ts("", &tail, &[3.0, 4.0, 5.0, 6.0]), ts("", &tail, &[13.0, 14.0, 15.0, 16.0])],
        b_start,
    );
    assert!(tss.is_none(), "expecting failure to merge series");
}
