use super::*;

/// - 2592000 seconds in 30 days
/// - 3600 in one hour
/// - 2592000 / 14400 = 180 individual query "ranges" should exist, plus one because time ranges can be weird
#[test]
fn convert_retention() {
    let res = super::convert_retention("sum-1m-avg:1h:30d", 0, false).unwrap();
    assert_eq!(res.query_ranges.len(), 181);
    assert_eq!(res.meta.first_order, "sum");
    assert_eq!(res.meta.second_order, "avg");
    assert_eq!(res.meta.agg_time, "1m");
    // Invalid retention string
    super::convert_retention("sum-1m-avg:30d", 0, false).unwrap_err();
    // Invalid aggregation string
    super::convert_retention("sum-1m:1h:30d", 0, false).unwrap_err();
}

#[test]
fn convert_retention_edge_cases() {
    let ranges = |retention: &str, offset, msec_time| {
        let ranges = super::convert_retention(retention, offset, msec_time).unwrap().query_ranges;
        (ranges.len(), ranges[0].start, ranges[0].end)
    };
    assert_eq!(ranges("sum-1m-avg:1h:2h", 100, false), (2, 7300, 100));
    assert_eq!(ranges("sum-1d-avg:1h:1w", 0, false), (2, 604_800, 0));
    assert_eq!(ranges("sum-1m-avg:1h:1y", 0, true), (2191, 14_400_000, 0));
    let err = |retention: &str| format!("{:#}", super::convert_retention(retention, 0, false).unwrap_err());
    assert_eq!(err("sum-1m-avg:1h:1ms"), "ttl \"1ms\" resolves to non-positive query range 0; use a larger duration");
    assert_eq!(
        err("sum-1m-avg:1h:x"),
        "invalid ttl (second order) duration string: \"x\": invalid time duration string: \"x\""
    );
    assert_eq!(
        err("sum-1x-avg:1h:1d"),
        "invalid aggregation time duration string: \"1x\": invalid time duration string: \"1x\""
    );
    assert_eq!(
        err("sum-1m-avg:zh:1d"),
        "invalid row length (first order) duration string: \"zh\": invalid time range: \"zh\""
    );
    assert!(err("sum-1ms-avg:1ms:1d").contains("too small"));
    assert!(err("sum-1m-avg:1h:9999999999999y").contains("invalid time range"));
}

#[test]
fn modify_data() {
    let f = |metric: &str, tag: &str, normalize| {
        let m = Metric {
            metric: metric.to_owned(),
            tags: BTreeMap::from([(tag.to_owned(), "0".to_owned())]),
            timestamps: vec![0],
            values: vec![0.0],
        };
        super::modify_data(m, normalize)
    };

    // Good metric metadata
    let res = f("cpu", "core", false).unwrap();
    assert_eq!(res.metric, "cpu");
    assert!(res.tags.contains_key("core"), "{:?}", res.tags);

    // Bad first character in metric name. Metric names cannot start with _, so this metric should fail entirely
    f("_cpu", "core", false).unwrap_err();

    // Bad character in metric name. Metric names cannot have `.`, so this should be converted to `_`
    assert_eq!(f("cpu.name", "core", false).unwrap().metric, "cpu_name");

    // Bad tag prefix (__). Prometheus considers tags beginning with __ to be internal use only. This tag should be
    // dropped from the result
    let res = f("cpu", "__core", false).unwrap();
    assert!(!res.tags.contains_key("__core"));

    // Bad tag key. Tag keys cannot contain `.`, this should be replaced with `_`
    let res = f("cpu", "core.name", false).unwrap();
    assert!(!res.tags.contains_key("core.name"));

    // Test normalize. All characters should be returned lowercase
    assert_eq!(f("CPU", "core", true).unwrap().metric, "cpu");
}
