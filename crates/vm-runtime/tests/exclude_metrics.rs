//! The exclusion holds for the whole process, so this test has its own binary.
use vm_runtime::metrics;

#[test]
fn excluded_metrics_are_not_written() {
    metrics::new_counter(r#"foreign_total{a="b"}"#).inc();
    metrics::new_counter("own_total").inc();
    metrics::exclude_metrics(|name| name == "foreign_total");
    for with_metadata in [false, true] {
        metrics::expose_metadata(with_metadata);
        let mut out = String::new();
        metrics::write_prometheus(&mut out);
        assert!(out.contains("own_total 1\n") && !out.contains("foreign_total"), "{out}");
    }
}
