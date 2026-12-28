use super::*;

fn mn(group: &str, tags: &[(&str, &str)]) -> MetricName {
    let tags = tags.iter().map(|(k, v)| Tag { key: (*k).into(), value: (*v).into() }).collect();
    MetricName { metric_group: group.into(), tags, ..MetricName::default() }
}

fn ts(metric_name: MetricName, values: &[f64], timestamps: &[i64]) -> Timeseries {
    Timeseries { metric_name, values: values.to_vec(), timestamps: timestamps.into() }
}

#[test]
fn marshal_timeseries_fast() {
    let f = |mut tss: Vec<Timeseries>| {
        let mut data = Vec::new();
        super::marshal_timeseries_fast(&mut data, &mut tss, 1_000_000_000, 10);
        let tss2 = unmarshal_timeseries_fast(&data).unwrap_or_else(|err| panic!("cannot unmarshal timeseries: {err}"));
        assert_eq!(tss.len(), tss2.len());
        for (a, b) in tss.iter().zip(&tss2) {
            assert_eq!(a.metric_name, b.metric_name);
            assert_eq!(a.values, b.values);
            assert_eq!(a.timestamps, b.timestamps);
        }
    };

    // Single series
    f(vec![ts(mn("", &[]), &[], &[])]);
    f(vec![ts(mn("foobar", &[("tag1", "value1"), ("tag2", "value2")]), &[1.0, 2.0, 3.234], &[10, 20, 30])]);

    // Multiple series
    f(vec![
        ts(mn("foobar", &[("tag1", "value1"), ("tag2", "value2")]), &[1.0, 2.34, -33.0], &[-10, 0, 10]),
        ts(mn("baz", &[("tag12", "value13")]), &[4.0, 1.0, 2.34], &[-10, 0, 10]),
    ]);
}
