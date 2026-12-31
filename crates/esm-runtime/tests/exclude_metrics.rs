//! The exclusion holds for the whole process, so this test has its own binary.
use esm_runtime::metrics;

#[test]
fn excluded_metrics_are_not_written() {
    metrics::new_counter(r#"foreign_total{a="b"}"#).inc();
    metrics::new_counter("own_total").inc();
    metrics::new_counter(r#"mixed_total{type="foreign"}"#).inc();
    metrics::new_counter(r#"mixed_total{type="own"}"#).inc();
    metrics::exclude_metrics(|name| name.starts_with("foreign_total") || name.contains(r#"{type="foreign""#));
    for with_metadata in [false, true] {
        metrics::expose_metadata(with_metadata);
        let mut out = String::new();
        metrics::write_prometheus(&mut out);
        let count = |s: &str| out.matches(s).count();
        assert!(out.contains("own_total 1\n") && !out.contains("foreign"), "{out}");
        assert_eq!(count("mixed_total{type=\"own\"} 1\n"), 1, "{out}");
        assert_eq!(count("# TYPE mixed_total counter\n"), usize::from(with_metadata), "{out}");
    }
}
