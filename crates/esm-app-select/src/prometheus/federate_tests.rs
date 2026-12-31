use esm_promql::storage::{MetricName, Tag};

use super::*;

fn metric_name(group: &[u8], tags: &[(&[u8], &[u8])]) -> MetricName {
    let tags = tags.iter().map(|&(key, value)| Tag { key: key.to_vec(), value: value.to_vec() }).collect();
    MetricName { metric_group: group.to_vec(), tags, ..MetricName::default() }
}

#[test]
fn federate() {
    let f = |metric_name: MetricName, values: &[f64], timestamps: &[i64], escape_scheme, expected: &str| {
        let rs = Series { metric_name, values: values.to_vec(), timestamps: timestamps.to_vec() };
        let mut dst = Vec::new();
        append_federate_line(&mut dst, &rs, escape_scheme);
        assert_eq!(String::from_utf8(dst).unwrap(), expected);
    };

    f(MetricName::default(), &[], &[], EscapeScheme::None, "");
    // Verify that < isn't encoded. See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/5431
    f(
        metric_name(b"foo", &[(b"a", b"b"), (b"qqq", b"\\"), (b"abc", b"a<b\"\\c")]),
        &[1.23],
        &[123],
        EscapeScheme::None,
        concat!(r#"foo{a="b",qqq="\\",abc="a<b\"\\c"} 1.23 123"#, "\n"),
    );
    // Verify that < isn't encoded. See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/5431
    f(
        metric_name(
            b"foo.bar",
            &[(b"some.!other", b"value.unchanged!."), (b"qqq", b"\\"), (b"!key", b"value"), (b"abc", b"a<b\"\\c")],
        ),
        &[1.23],
        &[123],
        EscapeScheme::Underscore,
        concat!(r#"foo_bar{some__other="value.unchanged!.",qqq="\\",_key="value",abc="a<b\"\\c"} 1.23 123"#, "\n"),
    );
    // Verify that < isn't encoded. See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/5431
    f(
        metric_name(
            b"foo.bar",
            &[(b"some.!other", b"value.unchanged!."), (b"qqq", b"\\"), (b"!key", b"value"), (br#"ab"c"#, b"a<b\"\\c")],
        ),
        &[1.23],
        &[123],
        EscapeScheme::Utf8,
        concat!(
            r#"{"foo.bar","some.!other"="value.unchanged!.","qqq"="\\","!key"="value","ab\"c"="a<b\"\\c"} 1.23 123"#,
            "\n"
        ),
    );
}
