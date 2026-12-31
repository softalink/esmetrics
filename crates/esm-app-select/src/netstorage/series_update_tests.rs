use super::*;

#[test]
fn series_update_context() {
    let name = |metric_group: &str, tags: &[(&str, &str)]| {
        let mut mn = MetricName { metric_group: metric_group.into(), ..MetricName::default() };
        tags.iter().for_each(|(key, value)| mn.add_tag(key, value));
        let mut name = Vec::new();
        mn.marshal(&mut name);
        name
    };
    let f = |series: &[Vec<u8>], is_update_expected: &[bool], lookup: &[Vec<u8>], expected: &[&[&[u32]]]| {
        let mut updates = SeriesUpdates::new("rev").unwrap();
        for (i, (name, is_update)) in series.iter().zip(is_update_expected).enumerate() {
            assert_eq!(updates.try_add(name, i).unwrap(), *is_update, "unexpected isUpdate at series #{i}");
        }
        updates.sort();
        assert_eq!((series.len(), lookup.len()), (is_update_expected.len(), expected.len()));
        for (name, expected) in lookup.iter().zip(expected) {
            let segments = |updates: &[Update]| updates.iter().map(|u| u.segment).collect::<Vec<_>>();
            let got: Vec<_> = updates.find(name).map(segments).collect();
            assert_eq!(got, *expected, "unexpected updates for lookup {}", String::from_utf8_lossy(name));
        }
    };

    // no series
    f(&[], &[], &[name("foo", &[])], &[&[]]);

    // series without revision label
    f(&[name("foo", &[("job", "a")]), name("bar", &[])], &[false, false], &[name("foo", &[("job", "a")])], &[&[]]);

    // single update
    f(
        &[name("foo", &[("job", "a")]), name("foo", &[("job", "a"), ("rev", "1")])],
        &[false, true],
        &[name("foo", &[("job", "a")])],
        &[&[&[1]]],
    );

    // updates are sorted by revision and updates with the same revision are grouped
    f(
        &[
            name("foo", &[("rev", "10")]),
            name("foo", &[("rev", "10")]),
            name("foo", &[("rev", "2")]),
            name("foo", &[]),
            name("foo", &[("rev", "-5")]),
            name("foo", &[("rev", "2")]),
        ],
        &[true, true, true, false, true, true],
        &[name("foo", &[])],
        &[&[&[4], &[2, 5], &[0, 1]]],
    );

    // updates are returned per series
    f(
        &[
            name("foo", &[("rev", "1")]),
            name("bar", &[("rev", "1")]),
            name("foo", &[("job", "b"), ("rev", "2")]),
            name("foo", &[("rev", "0")]),
        ],
        &[true, true, true, true],
        &[name("bar", &[]), name("foo", &[]), name("foo", &[("job", "b")])],
        &[&[&[1]], &[&[3], &[0]], &[&[2]]],
    );

    // lookup of unknown series
    f(&[name("foo", &[("rev", "1")])], &[true], &[name("bar", &[])], &[&[]]);

    // Not in Go's test: different spellings of a number are the same revision.
    f(
        &[name("foo", &[("rev", "+1")]), name("foo", &[("rev", "01")]), name("foo", &[("rev", "")])],
        &[true, true, false],
        &[name("foo", &[])],
        &[&[&[0, 1]]],
    );
}

#[test]
fn invalid_revision() {
    let f = |value: &str, expected: &str| {
        let mut mn = MetricName { metric_group: b"foo".to_vec(), ..MetricName::default() };
        mn.add_tag("rev", value);
        let mut name = Vec::new();
        mn.marshal(&mut name);
        let err = SeriesUpdates::new("rev").unwrap().try_add(&name, 0).unwrap_err();
        let want = format!(
            r#"cannot parse update revision from "rev" label value of series {mn}: strconv.ParseInt: parsing "{value}": {expected}"#
        );
        assert_eq!(format!("{err:#}"), want);
    };
    f("a", "invalid syntax");
    f("-", "invalid syntax");
    f("1_0", "invalid syntax");
    f("1.0", "invalid syntax");
    f("9223372036854775808", "value out of range");
    f("-9223372036854775809", "value out of range");
    // Go parses the digits as uint64 at first, and stops at the first problem.
    f("9223372036854775808x", "invalid syntax");
    f("18446744073709551616x", "value out of range");
    f("+", "invalid syntax");
    f("++1", "invalid syntax");
    assert!(SeriesUpdates::new("").is_none());

    // Invalid UTF-8 is escaped.
    let mut mn = MetricName { metric_group: b"foo".to_vec(), ..MetricName::default() };
    mn.add_tag("rev", b"1\xff");
    let mut name = Vec::new();
    mn.marshal(&mut name);
    let err = format!("{:#}", SeriesUpdates::new("rev").unwrap().try_add(&name, 0).unwrap_err());
    assert!(err.ends_with(r#"strconv.ParseInt: parsing "1\xff": invalid syntax"#), "{err}");
}

#[test]
fn merge_result() {
    let f = |dst: &[i64], update: &[i64], timestamps: &[i64], values: &[f64]| {
        let series = |timestamps: &[i64], value: f64| Series {
            timestamps: timestamps.to_vec(),
            values: vec![value; timestamps.len()],
            ..Series::default()
        };
        let mut dst = series(dst, 0.0);
        super::merge_result(&mut dst, &series(update, 1.0));
        assert_eq!(dst.timestamps, timestamps, "unexpected timestamps");
        assert_eq!(dst.values, values, "unexpected values");
    };

    // empty update
    f(&[1, 2], &[], &[1, 2], &[0.0, 0.0]);

    // empty origin
    f(&[], &[1, 2], &[1, 2], &[1.0, 1.0]);

    // update before origin
    f(&[5, 6], &[1, 2], &[1, 2, 5, 6], &[1.0, 1.0, 0.0, 0.0]);

    // update after origin
    f(&[1, 2], &[5, 6], &[1, 2, 5, 6], &[0.0, 0.0, 1.0, 1.0]);

    // update touches origin edges
    f(&[1, 2, 3], &[3, 4], &[1, 2, 3, 4], &[0.0, 0.0, 1.0, 1.0]);
    f(&[3, 4, 5], &[1, 3], &[1, 3, 4, 5], &[1.0, 1.0, 0.0, 0.0]);

    // update inside origin replaces the whole covered range
    f(&[1, 2, 3, 4, 5, 6], &[2, 5], &[1, 2, 5, 6], &[0.0, 1.0, 1.0, 0.0]);
    f(&[1, 3, 5], &[2, 4], &[1, 2, 4, 5], &[0.0, 1.0, 1.0, 0.0]);

    // update covers origin
    f(&[2, 3], &[1, 4], &[1, 4], &[1.0, 1.0]);
}
