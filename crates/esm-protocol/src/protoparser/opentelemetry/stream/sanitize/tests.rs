// Generated from lib/protoparser/opentelemetry/stream/sanitize_test.go.
use super::*;

#[test]
fn sanitize_prometheus_label_name() {
    let f = |name: &str, want: &str, underscore: bool| {
        assert_eq!(super::sanitize_prometheus_label_name(name, underscore), want, "{name:?}");
    };
    f("", "", true);
    f("foo", "foo", true);
    f("foo_bar/baz:abc", "foo_bar_baz_abc", true);
    f("1foo", "key_1foo", true);
    f("_foo", "key_foo", true);
    f("__bar", "__bar", true);
    f("", "", false);
    f("foo", "foo", false);
    f("foo_bar", "foo_bar", false);
    f("1foo", "key_1foo", false);
    f("_foo", "_foo", false);
    f("__bar", "__bar", false);
}

#[test]
fn sanitize_prometheus_metric_name() {
    let f = |name: &str, unit: &str, metric_type: MetricType, want: &str| {
        let mm =
            MetricMetadata { name: name.as_bytes().into(), unit: unit.as_bytes(), metric_type, ..Default::default() };
        assert_eq!(super::sanitize_prometheus_metric_name(&mm), want, "{name:?} {unit:?}");
    };
    f("", "", MetricType::UNKNOWN, "");
    f("foo", "", MetricType::UNKNOWN, "foo");
    f("foo", "s", MetricType::UNKNOWN, "foo_seconds");
    f("foo_seconds", "s", MetricType::UNKNOWN, "foo_seconds");
    f("foo", "", MetricType::COUNTER, "foo_total");
    f("foo_total", "", MetricType::COUNTER, "foo_total");
    f("foo", "s", MetricType::COUNTER, "foo_seconds_total");
    f("foo_seconds", "s", MetricType::COUNTER, "foo_seconds_total");
    f("foo_total", "s", MetricType::COUNTER, "foo_seconds_total");
    f("foo_seconds_total", "s", MetricType::COUNTER, "foo_seconds_total");
    f("foo_total_seconds", "s", MetricType::COUNTER, "foo_seconds_total");
    f("foo", "1", MetricType::GAUGE, "foo_ratio");
    f("foo", "m/s", MetricType::UNKNOWN, "foo_meters_per_second");
    f("foo_second", "m/s", MetricType::UNKNOWN, "foo_second_meters");
    f("foo_meters", "m/s", MetricType::UNKNOWN, "foo_meters_per_second");
}
