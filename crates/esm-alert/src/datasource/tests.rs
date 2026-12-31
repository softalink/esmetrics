mod client_test;
mod request_params_test;
mod vm_prom_api_test;

use super::*;

/// The labels, timestamps and values of a metric.
fn metric(labels: &[(&str, &str)], timestamp: i64, value: f64) -> Metric {
    let labels = labels.iter().map(|(name, value)| Label::new(*name, *value)).collect();
    Metric { labels, timestamps: vec![timestamp], values: vec![value] }
}

#[test]
fn metric_label() {
    let mut m = Metric::default();

    m.add_label("foo", "bar");
    assert_eq!(m.label("foo"), "bar");

    m.set_label("foo", "baz");
    assert_eq!(m.label("foo"), "baz");

    m.set_label("qux", "quux");
    assert_eq!(m.label("qux"), "quux");

    assert_eq!(m.label("non-existing"), "");
}
