use super::*;

#[test]
fn ldexp_at_the_limits() {
    assert_eq!(ldexp(0.5, -127), 2f64.powi(-128));
    assert_eq!(ldexp(0.5, -1073), f64::from_bits(1));
    assert_eq!(ldexp(0.75, -1073), f64::from_bits(2));
    assert_eq!(ldexp(0.5, -1075), 0.0);
    assert_eq!(ldexp(1.0, i64::MIN), 0.0);
    assert_eq!(ldexp(0.5, 1024), 2f64.powi(1023));
    assert_eq!(ldexp(0.5, 1025), f64::INFINITY);
    assert_eq!(ldexp(0.7071067811865475, 1024), 0.7071067811865475 * 2.0 * 2f64.powi(1023));
}

/// The buckets of valid histograms are tested together with the chunks.
#[test]
fn invalid_histograms() {
    let span = |offset, length| Span { offset, length };
    let h = FloatHistogram {
        positive_spans: vec![span(i32::MAX, u32::MAX), span(-5, 0), span(7, 3)],
        positive_buckets: vec![1.0, 2.0],
        negative_spans: vec![span(3, 1)],
        negative_buckets: vec![1.0, 2.0, 3.0],
        ..FloatHistogram::default()
    };
    // As in Go, wrong lengths of the spans are no errors.
    assert_eq!(h.buckets().unwrap().len(), 3);

    let err = |h: FloatHistogram| h.with_supported_schema().and_then(|h| h.buckets()).unwrap_err().to_string();
    assert!(err(FloatHistogram { schema: 9, ..h.clone() }).contains("negative"));
    assert!(err(FloatHistogram { schema: 9, positive_spans: vec![span(1, 1)], ..h.clone() }).contains("spans need 1"));
    assert!(err(FloatHistogram { schema: 53, ..h.clone() }).ends_with("got schema 53"));
    assert!(err(FloatHistogram { schema: -10, ..h.clone() }).contains("unknown schema"));

    let custom = FloatHistogram { schema: CUSTOM_BUCKETS_SCHEMA, custom_values: vec![1.0], ..h };
    assert!(err(custom.clone()).contains("negative buckets"));
    let custom = FloatHistogram { negative_buckets: vec![], ..custom };
    assert!(err(custom.clone()).contains("out of bounds for custom bounds of length 1"));
    let custom = FloatHistogram { zero_count: 5.0, positive_spans: vec![span(0, 2)], ..custom };
    let bucket = |lower, upper, count| Bucket { lower, upper, count };
    let want = [bucket(f64::NEG_INFINITY, 1.0, 1.0), bucket(1.0, f64::INFINITY, 2.0)];
    assert_eq!(custom.buckets().unwrap(), want);
}

/// The expected buckets are the ones of `FloatHistogram.ReduceResolution` in Go.
#[test]
fn reduces_the_resolution_of_high_schemas() {
    let span = |offset, length| Span { offset, length };
    for schema in [39, 40, 41, 45, 52] {
        let h = FloatHistogram {
            schema,
            positive_spans: vec![span(-1000, 2), span(2000, 1)],
            positive_buckets: vec![1.0, 2.0, 4.0],
            negative_spans: vec![span(2_147_483_000, 1)],
            negative_buckets: vec![8.0],
            ..FloatHistogram::default()
        };
        let h = h.with_supported_schema().unwrap();
        assert_eq!((h.schema, h.positive_spans, h.positive_buckets), (8, vec![span(0, 2)], vec![3.0, 4.0]), "{schema}");
        assert_eq!((h.negative_spans, h.negative_buckets), (vec![span(1, 1)], vec![8.0]), "{schema}");
    }
}
