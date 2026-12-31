use super::*;

fn write(set: &Set) -> String {
    let mut out = String::new();
    set.write_prometheus(&mut out);
    out
}

#[test]
fn writes_counters_and_gauges() {
    crate::counter!(HITS, r#"test_hits_total{path="/x"}"#);
    crate::counter!(UNTOUCHED, "test_untouched_total");
    HITS.add(3);
    register_gauge("test_gauge", || 1.5);
    let mut out = String::new();
    write_prometheus(&mut out);
    assert!(out.contains("test_hits_total{path=\"/x\"} 3\n") && out.contains("test_gauge 1.5\n"), "{out}");
    assert!(out.contains("test_untouched_total 0\n"), "{out}");
}

// Expectations from ext/metrics/histogram_test.go.
#[test]
fn histogram_serialization() {
    let set = Set::new();
    let h = set.new_histogram("TestHistogramSerialization");
    for i in (0..100_000u32).map(f64::from) {
        h.update(1e-2 * i);
    }
    let out = write(&set);
    assert!(out.starts_with("TestHistogramSerialization_bucket{vmrange=\"0...1.000e-09\"} 1\n"), "{out}");
    assert!(out.ends_with("TestHistogramSerialization_count 100000\n"), "{out}");
    let mut n = 0;
    h.visit_non_zero_buckets(|_, count| n += count);
    assert_eq!(n, 100_000);

    let set = Set::new();
    let h = set.new_histogram(r#"m{a="b"}"#);
    for v in [0.0, 1.0, 10.0, 1e19, -1.0, f64::NAN] {
        h.update(v);
    }
    let want = "m_bucket{a=\"b\",vmrange=\"0...1.000e-09\"} 1\n\
                m_bucket{a=\"b\",vmrange=\"8.799e-01...1.000e+00\"} 1\n\
                m_bucket{a=\"b\",vmrange=\"8.799e+00...1.000e+01\"} 1\n\
                m_bucket{a=\"b\",vmrange=\"1.000e+18...+Inf\"} 1\n\
                m_sum{a=\"b\"} 1e+19\nm_count{a=\"b\"} 4\n";
    assert_eq!(write(&set), want);
}

#[test]
fn summary_serialization_and_metadata_order() {
    let set = Set::new();
    let s = set.new_summary_ext(r#"s{x="y"}"#, std::time::Duration::from_secs(60), &[0.5, 1.0]);
    set.new_counter("s_other_total");
    for v in 0..100 {
        s.update(f64::from(v));
    }
    let want = "s{x=\"y\",quantile=\"0.5\"} 50\ns{x=\"y\",quantile=\"1\"} 99\n\
                s_sum{x=\"y\"} 4950\ns_count{x=\"y\"} 100\ns_other_total 0\n";
    assert_eq!(write(&set), want);
    assert_eq!(set.list_metric_names(), ["s_other_total", r#"s{x="y"}"#]);
    assert!(!set.unregister_metric(r#"s{x="y",quantile="1"}"#));
    assert!(set.unregister_metric(r#"s{x="y"}"#));
    assert_eq!(write(&set), "s_other_total 0\n");
}

// Rows from ext/metrics/validator_test.go.
#[test]
fn validates_metric_names() {
    for ok in ["a", "_9:8", "a{}", r#"a{foo="bar"}"#, r#"foo{bar="baz", x="y\"z"}"#, r#":foo:bar{bar="a",baz="b"}"#] {
        assert!(validate_metric(ok).is_ok(), "{ok}");
    }
    for bad in ["", "{}", "9", "a b", "a{", "a}", "a{a}", "a{a=}", "a{a=\"", "a{a=\"b\",}", "a{a=\"b\"c}", "a\nb"] {
        assert!(validate_metric(bad).is_err(), "{bad}");
    }
}
