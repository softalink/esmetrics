use super::*;
use crate::testutil::{tenant, tenant_with_ids};

/// Marshals `mn` like [`marshal_metric_name_raw`] does, sorting the tags of `mn`.
fn marshal_raw(mn: &mut MetricName) -> Vec<u8> {
    let mut dst = Vec::new();
    marshal_metric_name_raw(&mut dst, mn.tenant, []);
    marshal_bytes_fast(&mut dst, &[]);
    marshal_bytes_fast(&mut dst, &mn.metric_group);
    mn.sort_tags();
    for tag in &mn.tags {
        marshal_bytes_fast(&mut dst, &tag.key);
        marshal_bytes_fast(&mut dst, &tag.value);
    }
    dst
}

fn new_name(metric_group: &str, tags: &[(&str, &str)]) -> MetricName {
    let mut mn = MetricName { tenant: tenant(), metric_group: metric_group.into(), ..MetricName::default() };
    tags.iter().for_each(|(key, value)| mn.add_tag(key, value));
    mn
}

fn marshal(mn: &MetricName) -> Vec<u8> {
    let mut dst = Vec::new();
    mn.marshal(&mut dst);
    dst
}

#[test]
fn metric_name_string() {
    let check = |mn: MetricName, want: &str| assert_eq!(mn.to_string(), format!("{}{want}", tenant()));
    check(new_name("foobar", &[]), "foobar{}");
    check(new_name("abc", &[("foo", "bar"), ("baz", "123")]), r#"abc{baz="123",foo="bar"}"#);
}

#[test]
fn metric_name_sort_tags() {
    let f = |tags: &[&str], expected: &[&str]| {
        let mut mn = MetricName::default();
        tags.iter().for_each(|tag| mn.add_tag(tag, ""));
        mn.sort_tags();
        let result: Vec<_> = mn.tags.iter().map(|tag| std::str::from_utf8(&tag.key).unwrap()).collect();
        assert_eq!(result, expected);
    };
    f(&[], &[]);
    f(&["foo"], &["foo"]);
    f(&["job"], &["job"]);
    f(&["server"], &["server"]);
    f(&["host", "foo", "bar", "service"], &["service", "host", "bar", "foo"]);
    f(&["model", "foo", "job", "host", "server", "instance"], &["job", "model", "instance", "host", "server", "foo"]);
}

#[test]
fn metric_name_marshal_duplicate_keys() {
    let mut mn = new_name(
        "xxx",
        &[
            ("foo", "bar"),
            ("duplicate", "tag1"),
            ("duplicate", "tag2"),
            ("tt", "xx"),
            ("foo", "abc"),
            ("duplicate", "tag3"),
        ],
    );
    mn.sort_tags();
    let mut mn1 = MetricName::default();
    mn1.unmarshal(&marshal(&mn)).unwrap();
    assert_eq!(mn1, new_name("xxx", &[("duplicate", "tag3"), ("foo", "abc"), ("tt", "xx")]));
}

/// Calls `f` for names with special chars in tags.
fn for_each_special_name(f: impl Fn(MetricName)) {
    for i in 0..10 {
        for tags_count in 0..10 {
            let mut mn = MetricName { tenant: tenant_with_ids(i, tags_count), ..MetricName::default() };
            for j in 0..tags_count {
                mn.add_tag(format!("key_{i}_{j}_\x00\x01\x02"), format!("\x02\x00\x01value_{i}_{j}"));
            }
            f(mn);
        }
    }
}

/// Checks that `unmarshal` returns errors for broken `data`.
fn check_broken_data(data: &[u8], unmarshal: impl Fn(&[u8]) -> Result<()>) {
    // Try unmarshaling MetricName without tag value.
    let mut broken = data.to_vec();
    marshal_tag_value(&mut broken, b"foobar");
    assert!(unmarshal(&broken).is_err(), "expecting an error for MetricName without tag value");

    // Try unmarshaling MetricName with invalid tag key.
    *broken.last_mut().unwrap() = 123;
    assert!(unmarshal(&broken).is_err(), "expecting an error for MetricName with invalid tag key");

    // Try unmarshaling MetricName with invalid tag value.
    let mut broken = data.to_vec();
    marshal_tag_value(&mut broken, b"foobar");
    marshal_tag_value(&mut broken, b"aaa");
    *broken.last_mut().unwrap() = 123;
    assert!(unmarshal(&broken).is_err(), "expecting an error for MetricName with invalid tag value");
}

#[test]
fn metric_name_marshal_unmarshal() {
    for_each_special_name(|mut mn| {
        mn.sort_tags();
        let data = marshal(&mn);
        let mut mn1 = MetricName::default();
        mn1.unmarshal(&data).unwrap();
        assert_eq!(mn1, mn);
        check_broken_data(&data, |data| MetricName::default().unmarshal(data));
    });
}

#[test]
fn metric_name_marshal_unmarshal_raw() {
    for_each_special_name(|mut mn| {
        let data = marshal_raw(&mut mn);
        let mut mn1 = MetricName::default();
        mn1.unmarshal_raw(&data).unwrap();
        assert_eq!(mn1, mn);
        check_broken_data(&data, |data| MetricName::default().unmarshal_raw(data));
    });
}

#[test]
fn marshal_metric_name_raw_skips_empty_values() {
    let mut data = Vec::new();
    let labels: [(&[u8], &[u8]); 4] = [(b"a", b"1"), (b"empty", b""), (b"__name__", b"foo"), (b"\xff", b"2")];
    marshal_metric_name_raw(&mut data, tenant(), labels);
    let mut mn = MetricName::default();
    mn.unmarshal_raw(&data).unwrap();
    let mut want = new_name("foo", &[("a", "1")]);
    want.add_tag(b"\xff", "2");
    assert_eq!(mn, want);
}

#[test]
fn metric_name_copy_from() {
    let from = new_name("group", &[("key", "value")]);
    let mut to = MetricName::default();
    to.clone_from(&from);
    assert_eq!(to, new_name("group", &[("key", "value")]));
}

#[test]
fn metric_name_remove_tags_on() {
    let mut empty = new_name("name", &[("key", "value")]);
    empty.remove_tags_on::<&str>(&[]);
    assert_eq!(empty, new_name("", &[]));

    let mut as_is = new_name("name", &[("key", "value")]);
    as_is.remove_tags_on(&["__name__", "key"]);
    assert_eq!(as_is, new_name("name", &[("key", "value")]));

    let mut mn = new_name("name", &[("foo", "bar"), ("baz", "qux")]);
    mn.remove_tags_on(&["baz"]);
    assert_eq!(mn, new_name("", &[("baz", "qux")]));
}

#[test]
fn metric_name_remove_tag() {
    let mut mn = new_name("name", &[("foo", "bar"), ("baz", "qux")]);
    mn.remove_tag("__name__");
    assert!(mn.metric_group.is_empty(), "expecting empty metric group got {mn}");
    mn.remove_tag("foo");
    assert_eq!(mn, new_name("", &[("baz", "qux")]));
}

#[test]
fn metric_name_remove_tags_ignoring() {
    let mut mn = new_name("name", &[("foo", "bar"), ("baz", "qux")]);
    mn.remove_tags_ignoring(&["__name__", "foo"]);
    assert_eq!(mn, new_name("", &[("baz", "qux")]));
}

#[test]
fn set_tags() {
    let src = new_name("src", &[("a", "1"), ("b", "2"), ("c", "3")]);
    let mut mn = new_name("dst", &[("a", "0"), ("x", "y")]);
    mn.set_tags(&["a", "c", "x", "__name__"], b"", &["c"], &src);
    assert_eq!(mn, new_name("src", &[("a", "1")]));
    mn.set_tags(&["*"], b"p_", &["b"], &src);
    assert_eq!(mn, new_name("src", &[("a", "1"), ("p_a", "1"), ("p_c", "3")]));
}
