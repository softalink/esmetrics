use super::*;

const NAN: f64 = f64::NAN;

fn assert_values(got: &[f64], want: &[f64]) {
    assert_eq!(got.len(), want.len(), "got {got:?}; want {want:?}");
    for (&v1, &v2) in got.iter().zip(want) {
        assert!(v1.is_nan() && v2.is_nan() || (v1 - v2).abs() <= 1e-14, "got {got:?}; want {want:?}");
    }
}

#[test]
fn incremental_aggr() {
    let default_timestamps: Arc<[i64]> = [100_000, 200_000, 300_000, 400_000].into();
    let values = [
        [1.0, NAN, 2.0, NAN],
        [3.0, NAN, NAN, 4.0],
        [NAN, NAN, 5.0, 6.0],
        [7.0, NAN, 8.0, 9.0],
        [4.0, NAN, NAN, NAN],
        [2.0, NAN, 3.0, 2.0],
        [0.0, NAN, 1.0, 1.0],
    ];
    let tss_src: Vec<Timeseries> = values
        .iter()
        .map(|vs| Timeseries { values: vs.to_vec(), timestamps: default_timestamps.clone(), ..Default::default() })
        .collect();

    let f = |name: &str, values_expected: &[f64]| {
        let callbacks = get_incremental_aggr_func_callbacks(name).unwrap();
        let ae = AggrFuncExpr { name: name.to_owned(), ..Default::default() };
        // Run the test multiple times to make sure there are no side effects on concurrency.
        for _ in 0..10 {
            let workers = 4;
            let iafc = IncrementalAggrFuncContext::new(&ae, callbacks, workers);
            let mut src = tss_src.clone();
            std::thread::scope(|s| {
                for (worker_id, chunk) in src.chunks_mut(2).enumerate() {
                    let iafc = &iafc;
                    s.spawn(move || {
                        for ts in chunk {
                            std::thread::yield_now();
                            iafc.update_timeseries(ts, worker_id);
                        }
                    });
                }
            });
            let actual = iafc.finalize_timeseries();
            assert_eq!(actual.len(), 1);
            assert_eq!(actual[0].metric_name, MetricName::default());
            assert_eq!(actual[0].timestamps, default_timestamps);
            assert_values(&actual[0].values, values_expected);
        }
    };

    f("sum", &[17.0, NAN, 19.0, 22.0]);
    f("min", &[0.0, NAN, 1.0, 1.0]);
    f("max", &[7.0, NAN, 8.0, 9.0]);
    f("avg", &[2.8333333333333335, NAN, 3.8, 4.4]);
    f("count", &[6.0, NAN, 5.0, 5.0]);
    f("sum2", &[79.0, NAN, 103.0, 138.0]);
    f("geomean", &[0.0, NAN, 2.9925557394776896, 3.365865436338599]);
}
