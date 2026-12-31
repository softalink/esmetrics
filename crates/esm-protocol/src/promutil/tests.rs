use super::*;

#[test]
fn duration() {
    assert!(esm_util::timeutil::parse_duration("foobar").is_err(), "expecting error for invalid duration");
    let native = esm_util::timeutil::parse_duration("1w").unwrap();
    const HOUR: i64 = 3_600_000_000_000;
    assert_eq!(native, 7 * 24 * HOUR);
    let d = Duration::new(native);
    assert_eq!(d.duration().as_nanos() as i64, native);
    assert_eq!(d.to_yaml_string(), "168h0m0s");
    assert_eq!(Duration::parse("1w3d5h").unwrap().nanos, (10 * 24 + 5) * HOUR);
}

#[test]
fn labels() {
    let mut x = Labels::new(2);
    x.add("job", "bar");
    x.add("instance", "foo");
    assert_eq!(x.get("instance"), b"foo");
    assert_eq!(x.get("non-existing-label"), b"");
    assert_eq!(x.len(), 2);
    x.sort();
    // Go's SortStable: `sort` is stable.
    x.sort();
    let want = "instance: foo\njob: bar\n";
    assert_eq!(x.to_yaml(), want);
    // Go's GetLabels and PutLabels: there is no pool of `Labels`, they are plain owned values.
    let x1 = Labels::from_yaml(x.to_yaml().as_bytes()).unwrap();
    assert_eq!(x1.to_yaml(), want);
    // Go calls InternStrings here, which must not change the labels. There is no such step in the port.
    assert_eq!(x1.to_yaml(), want);
    drop(x1);
    // Go checks nil labels, whose closest counterpart is the default value.
    assert_eq!(Labels::default().len(), 0);
    let x2 = x.clone();
    assert_eq!(x2.to_yaml(), want);
    assert_eq!(x2.to_string(), r#"{instance="foo",job="bar"}"#);
}

#[test]
fn labels_unmarshal_yaml_failure() {
    let f = |s: &str| assert!(Labels::from_yaml(s.as_bytes()).is_err(), "{s}");
    f("foobar");
    f("[foo,bar]");
    f("{foo:[bar]}");
    f("[aa");
}

#[test]
fn labels_unmarshal_json_success() {
    let f = |s: &str| assert_eq!(Labels::from_json(s.as_bytes()).unwrap().to_json(), s);
    f(r#"{}"#);
    f(r#"{"foo":"bar"}"#);
    f(r#"{"a":"y","x":"b"}"#);
}

#[test]
fn labels_unmarshal_json_failure() {
    let f = |s: &str| assert!(Labels::from_json(s.as_bytes()).is_err(), "{s}");
    f("foobar");
    f("[1,2]");
    f(r#"{"foo":123}"#);
    f(r#"{"foo""#);
    f(r#""ff"#);
}

#[test]
fn labels_remove_duplicates() {
    let mut x = Labels::default();
    x.add("foo", "bar");
    x.add("foo", "baz");
    x.add("foo", "123");
    x.add("bar", "a");
    x.remove_duplicates();
    assert_eq!(x.to_string(), r#"{bar="a",foo="123"}"#);
}

#[test]
fn labels_add_from() {
    let (mut a, mut b) = (Labels::default(), Labels::default());
    a.add("z", "x");
    a.add("foo", "bar");
    b.add("foo", "baz");
    b.add("x", "y");
    a.add_from(&b);
    a.remove_duplicates();
    assert_eq!(a.to_string(), r#"{foo="baz",x="y",z="x"}"#);
}

#[test]
fn labels_remove_meta_labels() {
    let f = |metric: &str, want: &str| {
        let mut labels = Labels::must_from_string(metric);
        labels.remove_meta_labels();
        assert_eq!(labels.to_string(), want);
    };
    f(r#"{}"#, r#"{}"#);
    f(r#"{foo="bar"}"#, r#"{foo="bar"}"#);
    f(r#"{__meta_foo="bar"}"#, r#"{}"#);
    f(r#"{__meta_foo="bdffr",foo="bar",__meta_xxx="basd"}"#, r#"{foo="bar"}"#);
}

#[test]
fn labels_remove_labels_with_double_underscore_prefix() {
    let f = |metric: &str, want: &str| {
        let mut labels = Labels::must_from_string(metric);
        labels.remove_labels_with_double_underscore_prefix();
        assert_eq!(labels.to_string(), want);
    };
    f(r#"{}"#, r#"{}"#);
    f(r#"{foo="bar"}"#, r#"{foo="bar"}"#);
    f(r#"{__meta_foo="bar",a="b",__name__="foo",__vm_filepath="aa"}"#, r#"{a="b"}"#);
    f(r#"{__meta_foo="bdffr",foo="bar",__meta_xxx="basd"}"#, r#"{foo="bar"}"#);
}

#[test]
fn labels_set() {
    let f = |metric: &str, name: &str, value: &str, want: &str| {
        let mut labels = Labels::must_from_string(metric);
        labels.set(name, value);
        assert_eq!(labels.to_string(), want);
    };
    f(r#"{}"#, "", "", r#"{}"#);
    f(r#"{foo="bar"}"#, "bar", "baz", r#"{foo="bar",bar="baz"}"#);
    f(
        r#"{__meta_foo="bar",a="b",__name__="foo",__vm_filepath="aa"}"#,
        "__name__",
        "bar",
        r#"{__meta_foo="bar",a="b",__name__="bar",__vm_filepath="aa"}"#,
    );
    f(
        r#"{__meta_foo="bdffr",foo="bar",__meta_xxx="basd"}"#,
        "__name__",
        "baz",
        r#"{__meta_foo="bdffr",foo="bar",__meta_xxx="basd",__name__="baz"}"#,
    );
    f(r#"http_request_total{a="b"}"#, "__name__", "metric", r#"{__name__="metric",a="b"}"#);
    f(r#"http_request_total{a="b"}"#, "a", "c", r#"{__name__="http_request_total",a="c"}"#);
    f(r#"http_request_total{a="b"}"#, "ip", "127.0.0.1", r#"{__name__="http_request_total",a="b",ip="127.0.0.1"}"#);
}

#[test]
fn new_labels_from_string_success() {
    let f = |s: &str, want: &str| assert_eq!(Labels::from_string(s).unwrap().to_string(), want);
    f("{}", "{}");
    f("foo", r#"{__name__="foo"}"#);
    f(r#"foo{bar="baz"}"#, r#"{__name__="foo",bar="baz"}"#);
    f(r#"foo {bar="baz", a="b"}"#, r#"{__name__="foo",bar="baz",a="b"}"#);
    f(r#"{foo="bar", baz="a"}"#, r#"{foo="bar",baz="a"}"#);
    f(r#"{__name__="aaa"}"#, r#"{__name__="aaa"}"#);
    f(r#"{__name__="abc",de="fg"}"#, r#"{__name__="abc",de="fg"}"#);
}

#[test]
fn new_labels_from_string_failure() {
    let f = |s: &str| assert!(Labels::from_string(s).is_err(), "{s:?}");
    f("");
    f("foo bar");
    f(r#"foo{"#);
    f(r#"foo{bar"#);
    f(r#"foo{bar="#);
    f(r#"foo{bar=""#);
    f(r#"foo{bar="baz"#);
    f(r#"foo{bar="baz""#);
    f(r#"foo{bar="baz","#);
    f(r#"{"bar":"baz"}"#);
    f(r#"{bar:"baz"}"#);
    f(r#"{bar=~"baz"}"#);
}
