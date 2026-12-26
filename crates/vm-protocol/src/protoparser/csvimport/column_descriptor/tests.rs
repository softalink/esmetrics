// Generated from lib/protoparser/csvimport/column_descriptor_test.go.
use super::*;

#[test]
fn parse_column_descriptors_success() {
    let f = |s: &str, want: &[ColumnDescriptor]| {
        assert_eq!(parse_column_descriptors(s).unwrap(), want, "{s}");
    };
    f(
        "1:time:unix_s,3:metric:temperature",
        &[
            ColumnDescriptor { time_format: Some(TimeFormat::UnixSeconds), ..Default::default() },
            ColumnDescriptor { ..Default::default() },
            ColumnDescriptor { metric_name: "temperature".into(), ..Default::default() },
        ],
    );
    f(
        "2:time:unix_ns,1:metric:temperature,3:label:city,4:label:country",
        &[
            ColumnDescriptor { metric_name: "temperature".into(), ..Default::default() },
            ColumnDescriptor { time_format: Some(TimeFormat::UnixNanos), ..Default::default() },
            ColumnDescriptor { tag_name: "city".into(), ..Default::default() },
            ColumnDescriptor { tag_name: "country".into(), ..Default::default() },
        ],
    );
    f(
        "2:time:unix_ms,1:metric:temperature",
        &[
            ColumnDescriptor { metric_name: "temperature".into(), ..Default::default() },
            ColumnDescriptor { time_format: Some(TimeFormat::UnixMillis), ..Default::default() },
        ],
    );
    f(
        "2:time:rfc3339,1:metric:temperature",
        &[
            ColumnDescriptor { metric_name: "temperature".into(), ..Default::default() },
            ColumnDescriptor { time_format: Some(TimeFormat::Rfc3339), ..Default::default() },
        ],
    );
}

#[test]
fn parse_column_descriptors_failure() {
    let f = |s: &str| {
        assert!(parse_column_descriptors(s).is_err(), "{s:?}");
    };
    f("");
    f("1:time:unix_s");
    f("1:label:aaa");
    f("foo:time:unix_s,bar:metric:temp");
    f("0:metric:aaa");
    f("-123:metric:aaa");
    f(&format!("{}:metric:aaa", MAX_COLUMNS_PER_ROW + 10));
    f("1:time:unix_s,2:time:rfc3339,3:metric:aaa");
    f("1:time:custom:2006,2:time:rfc3339,3:metric:aaa");
    f("1:time:foobar,2:metric:aaa");
    f("1:time:,2:metric:aaa");
    f("1:time:sss:sss,2:metric:aaa");
    f("2:label:,1:metric:aaa");
    f("1:metric:");
    f("1:metric:aaa,2:aaaa:bbb");
    f("1:metric:a,1:metric:b");
}

#[test]
fn parse_unix_timestamp_seconds() {
    let f = |s: &str, want: i64| {
        assert_eq!(TimeFormat::UnixSeconds.parse(s.as_bytes()).unwrap(), want, "{s}");
    };
    f("0", 0);
    f("123", 123000);
    f("-123", -123000);
}

#[test]
fn parse_unix_timestamp_milliseconds() {
    let f = |s: &str, want: i64| {
        assert_eq!(TimeFormat::UnixMillis.parse(s.as_bytes()).unwrap(), want, "{s}");
    };
    f("0", 0);
    f("123", 123);
    f("-123", -123);
}

#[test]
fn parse_unix_timestamp_nanoseconds() {
    let f = |s: &str, want: i64| {
        assert_eq!(TimeFormat::UnixNanos.parse(s.as_bytes()).unwrap(), want, "{s}");
    };
    f("0", 0);
    f("123", 0);
    f("12343567", 12);
    f("-12343567", -12);
}

#[test]
fn parse_rfc_3339() {
    let f = |s: &str, want: i64| {
        assert_eq!(TimeFormat::Rfc3339.parse(s.as_bytes()).unwrap(), want, "{s}");
    };
    f("2006-01-02T15:04:05Z", 1136214245000);
    f("2020-03-11T18:23:46Z", 1583951026000);
}

#[test]
fn parse_custom_time_func() {
    let f = |layout: &str, s: &str, want: i64| {
        assert_eq!(TimeFormat::Custom(layout.into()).parse(s.as_bytes()).unwrap(), want, "{layout} {s}");
    };
    f("Mon, 02 Jan 2006 15:04:05 MST", "Mon, 29 Oct 2018 07:50:37 GMT", 1540799437000);
    f("2006-01-02 15:04:05.999Z", "2015-08-10 20:04:40.123Z", 1439237080123);
}
