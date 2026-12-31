use esm_promql::storage::Tag;

use super::*;

fn metric_name(group: &[u8], tags: &[(&[u8], &[u8])]) -> MetricName {
    let tags = tags.iter().map(|&(key, value)| Tag { key: key.to_vec(), value: value.to_vec() }).collect();
    MetricName { metric_group: group.to_vec(), tags, ..MetricName::default() }
}

fn csv_header(field_names: &[&str]) -> String {
    let mut dst = Vec::new();
    append_csv_header(&mut dst, field_names);
    String::from_utf8(dst).unwrap()
}

fn csv_line(mn: &MetricName, timestamps: &[i64], values: &[f64], field_names: &[&str]) -> String {
    let mut dst = Vec::new();
    append_csv_lines(&mut dst, ExportBlock { mn, timestamps, values }, field_names, Zone::Utc);
    String::from_utf8(dst).unwrap()
}

#[test]
fn export_csv_header() {
    let f = |field_names: &[&str], expected: &str| assert_eq!(csv_header(field_names), expected);

    f(&[], "");
    f(&[], "");
    f(&["__value__"], "__value__\n");
    f(&["__timestamp__"], "__timestamp__\n");
    f(&["__timestamp__:rfc3339"], "__timestamp__:rfc3339\n");
    f(&["__name__"], "__name__\n");
    f(&["job"], "job\n");
    f(&["__timestamp__:rfc3339", "__value__"], "__timestamp__:rfc3339,__value__\n");
    f(&["__value__", "__timestamp__"], "__value__,__timestamp__\n");
    f(&["job", "instance"], "job,instance\n");
    f(&["__name__", "__value__", "__timestamp__:unix_s"], "__name__,__value__,__timestamp__:unix_s\n");
    f(&["job", "instance", "__value__", "__timestamp__:unix_ms"], "job,instance,__value__,__timestamp__:unix_ms\n");
    f(
        &["__timestamp__:custom:2006-01-02", "__value__", "host", "dc", "env"],
        "__timestamp__:custom:2006-01-02,__value__,host,dc,env\n",
    );
    f(&["__value__", "__value__"], "__value__,__value__\n");
    f(&["__timestamp__", "__timestamp__:rfc3339"], "__timestamp__,__timestamp__:rfc3339\n");
}

#[test]
fn export_csv_line() {
    let f = |mn: &MetricName, timestamps: &[i64], values: &[f64], field_names: &[&str], expected: &str| {
        assert_eq!(csv_line(mn, timestamps, values, field_names), expected);
    };
    let mn = &metric_name(b"cpu_usage", &[(b"job", b"node"), (b"instance", b"localhost:9090")]);

    // empty inputs
    f(mn, &[], &[], &["__value__"], "");
    f(mn, &[], &[], &["__value__"], "");
    f(mn, &[1000], &[1.5], &[], "");
    f(mn, &[1000], &[1.5], &[], "");
    f(mn, &[1000], &[42.5], &["__value__"], "42.5\n");
    f(mn, &[1704067200000], &[1.0], &["__timestamp__"], "1704067200000\n");
    f(mn, &[1704067200000], &[1.0], &["__timestamp__:unix_s"], "1704067200\n");
    f(mn, &[1704067200000], &[1.0], &["__timestamp__:unix_ms"], "1704067200000\n");
    f(mn, &[1704067200000], &[1.0], &["__timestamp__:unix_ns"], "1704067200000000000\n");
    f(mn, &[1704067200000], &[1.0], &["__timestamp__:rfc3339"], "2024-01-01T00:00:00Z\n");
    f(mn, &[1000], &[1.0], &["__name__"], "cpu_usage\n");
    f(mn, &[1000], &[1.0], &["job"], "node\n");
    f(mn, &[1000], &[1.0], &["instance"], "localhost:9090\n");
    f(mn, &[1000], &[1.0], &["missing_label"], "\n");
    // multiple fields
    f(mn, &[1704067200000], &[99.9], &["__timestamp__:unix_s", "__value__", "job"], "1704067200,99.9,node\n");
    // multiple rows
    f(mn, &[1000, 2000], &[1.1, 2.2], &["__value__", "__timestamp__"], "1.1,1000\n2.2,2000\n");
    f(mn, &[1000, 2000, 3000], &[10.0, 20.0, 30.0], &["__timestamp__:unix_s", "__value__"], "1,10\n2,20\n3,30\n");
    // escaping for special characters in tag values
    f(&metric_name(b"m", &[(b"desc", b"a,b")]), &[1000], &[1.0], &["desc"], "\"a,b\"\n");
    f(&metric_name(b"m", &[(b"desc", br#"say "hello""#)]), &[1000], &[1.0], &["desc"], "\"say \\\"hello\\\"\"\n");
    f(&metric_name(b"m", &[(b"desc", b"line1\nline2")]), &[1000], &[1.0], &["desc"], "\"line1\\nline2\"\n");

    // header and data line field counts must match
    let field_names = ["__name__", "job", "instance", "__value__", "__timestamp__:unix_s"];
    let commas = |s: String| s.matches(',').count();
    let header_commas = commas(csv_header(&field_names));
    assert_eq!(header_commas, commas(csv_line(mn, &[1704067200000], &[99.9], &field_names)));
    assert_eq!(header_commas, field_names.len() - 1);
}

#[test]
fn quotes_custom_time_formats_like_the_go_template() {
    let line = csv_line(&MetricName::default(), &[0], &[1.0], &["__timestamp__:custom:Jan 2", "__timestamp__:foo"]);
    assert_eq!(line, "Jan 1,Unsupported timeFormat=foo\n");
}

#[test]
fn other_formats() {
    let mn = metric_name(b"foo", &[(b"a", b"b\"\\\n")]);
    let xb = ExportBlock { mn: &mn, timestamps: &[1000, 1500], values: &[1.5, f64::INFINITY] };
    let text = |append: fn(&mut Vec<u8>, ExportBlock), xb| {
        let mut dst = Vec::new();
        append(&mut dst, xb);
        String::from_utf8(dst).unwrap()
    };
    let expected = concat!(r#"foo{a="b\"\\\n"} 1.5 1000"#, "\n", r#"foo{a="b\"\\\n"} +Inf 1500"#, "\n");
    assert_eq!(text(append_prometheus_lines, xb), expected);
    let metric = r#"{"metric":{"__name__":"foo","a":"b\"\\\n"},"#;
    let expected = format!("{metric}\"values\":[1.5,\"Infinity\"],\"timestamps\":[1000,1500]}}\n");
    assert_eq!(text(append_json_line, xb), expected);
    let nan = ExportBlock { values: &[f64::NAN, f64::NEG_INFINITY], ..xb };
    assert!(text(append_json_line, nan).contains(r#""values":[null,"-Infinity"]"#));
    let expected = format!("{metric}\"values\":[[1,\"1.5\"],[1.5,\"+Inf\"]]}}");
    assert_eq!(text(append_prom_api_line, xb), expected);
    let empty = ExportBlock { timestamps: &[], values: &[], ..xb };
    assert_eq!(text(append_json_line, empty) + &text(append_prometheus_lines, empty), "");
}
