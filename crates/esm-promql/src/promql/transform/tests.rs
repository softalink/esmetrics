//! Generated from `transform_test.go`.
use super::histogram::{LeTimeseries, fix_broken_buckets as fix_buckets};
use super::sort::{num_prefix, numeric_less as less};
use super::vmrange_buckets_to_le as to_le;
use crate::product::Tenant;
use crate::promql::timeseries::Timeseries;

const NAN: f64 = f64::NAN;

fn le_series(values: &[f64]) -> LeTimeseries {
    LeTimeseries { le: 0.0, ts: Timeseries { values: values.to_vec(), ..Default::default() } }
}

/// Parses the `name{labels} value timestamp` lines of the test, standing in for the
/// Prometheus protocol parser.
fn prom_metrics_to_timeseries(s: &str) -> Vec<Timeseries> {
    s.lines()
        .filter(|line| !line.is_empty())
        .map(|line| {
            let mut parts = line.rsplitn(3, ' ');
            let timestamp: i64 = parts.next().unwrap().parse().unwrap();
            let value: f64 = parts.next().unwrap().parse().unwrap();
            let series = parts.next().unwrap();
            let mut ts = Timeseries { values: vec![value], timestamps: [timestamp].into(), ..Default::default() };
            match series.split_once('{') {
                Some((name, labels)) => {
                    ts.metric_name.metric_group = name.into();
                    for label in labels.trim_end_matches('}').split("\",") {
                        let (k, v) = label.split_once("=\"").unwrap();
                        ts.metric_name.add_tag(k, v.trim_end_matches('"'));
                    }
                }
                None => ts.metric_name.metric_group = series.into(),
            }
            ts
        })
        .collect()
}

fn timeseries_to_prom_metrics(tss: &[Timeseries]) -> String {
    let mut a = Vec::new();
    for ts in tss {
        let name = ts.metric_name.to_string();
        let name = name.strip_prefix(&Tenant::default().to_string()).unwrap();
        for (v, t) in ts.values.iter().zip(ts.timestamps.iter()) {
            a.push(format!("{name} {} {t}", esm_runtime::gofmt::format_g(*v)));
        }
    }
    a.join("\n")
}

#[test]
fn fix_broken_buckets() {
    let f = |values: &[f64], expected: &[f64]| {
        let mut xss: Vec<LeTimeseries> = values.iter().map(|&v| le_series(&[v])).collect();
        fix_buckets(0, &mut xss);
        let result: Vec<f64> = xss.iter().map(|xs| xs.ts.values[0]).collect();
        assert_eq!(result, expected, "values={values:?}");
    };
    f(&[], &[]);
    f(&[1.0], &[1.0]);
    f(&[1.0, 2.0], &[1.0, 2.0]);
    f(&[2.0, 1.0], &[2.0, 2.0]);
    f(&[1.0, 2.0, 3.0, NAN, NAN], &[1.0, 2.0, 3.0, 3.0, 3.0]);
    f(&[5.0, 1.0, 2.0, 3.0, NAN], &[5.0, 5.0, 5.0, 5.0, 5.0]);
    f(&[1.0, 5.0, 2.0, NAN, 6.0, 3.0], &[1.0, 5.0, 5.0, 5.0, 6.0, 6.0]);
    f(&[5.0, 10.0, 4.0, 3.0], &[5.0, 10.0, 10.0, 10.0]);
    f(&[NAN, 2.0, NAN, 5.0], &[0.0, 2.0, 2.0, 5.0]);
    f(&[NAN, NAN, 4.0, 5.0], &[0.0, 0.0, 4.0, 5.0]);
    f(&[NAN, NAN, NAN, 4.0], &[0.0, 0.0, 0.0, 4.0]);
}

#[test]
fn fix_broken_buckets_multiple_values() {
    let f = |values: &[&[f64]], expected: &[&[f64]]| {
        let mut xss: Vec<LeTimeseries> = values.iter().map(|v| le_series(v)).collect();
        for i in 0..values[0].len() {
            fix_buckets(i, &mut xss);
        }
        let result: Vec<&[f64]> = xss.iter().map(|xs| xs.ts.values.as_slice()).collect();
        assert_eq!(result, expected, "values={values:?}");
    };
    f(&[&[10.0, 1.0], &[11.0, 2.0], &[13.0, 3.0]], &[&[10.0, 1.0], &[11.0, 2.0], &[13.0, 3.0]]);
    f(&[&[NAN, NAN], &[11.0, 2.0], &[13.0, 3.0]], &[&[0.0, 0.0], &[11.0, 2.0], &[13.0, 3.0]]);
    f(
        &[&[NAN, NAN, NAN], &[11.0, 2.0, 3.0], &[13.0, 3.0, 4.0]],
        &[&[0.0, 0.0, 0.0], &[11.0, 2.0, 3.0], &[13.0, 3.0, 4.0]],
    );
}

#[test]
fn vmrange_buckets_to_le() {
    let f = |buckets: &str, expected: &str| {
        let result = to_le(prom_metrics_to_timeseries(buckets));
        assert_eq!(timeseries_to_prom_metrics(&result), expected, "buckets={buckets}");
    };
    f(
        r#"foo{vmrange="4.084e+02...4.642e+02"} 2 123"#,
        r#"foo{le="4.084e+02"} 0 123
foo{le="4.642e+02"} 2 123
foo{le="+Inf"} 2 123"#,
    );
    f(r#"foo{vmrange="0...+Inf"} 5 123"#, r#"foo{le="+Inf"} 5 123"#);
    f(
        r#"foo{vmrange="-Inf...0"} 4 123"#,
        r#"foo{le="-Inf"} 0 123
foo{le="0"} 4 123
foo{le="+Inf"} 4 123"#,
    );
    f(
        r#"foo{vmrange="-Inf...+Inf"} 1.23 456"#,
        r#"foo{le="-Inf"} 0 456
foo{le="+Inf"} 1.23 456"#,
    );
    f(
        r#"foo{vmrange="0...0"} 5.3 0"#,
        r#"foo{le="0"} 5.3 0
foo{le="+Inf"} 5.3 0"#,
    );
    f(
        r#"foo{vmrange="7.743e+05...8.799e+05"} 5 123
foo{vmrange="6.813e+05...7.743e+05"} 0 123"#,
        r#"foo{le="7.743e+05"} 0 123
foo{le="8.799e+05"} 5 123
foo{le="+Inf"} 5 123"#,
    );
    f(
        r#"foo{vmrange="7.743e+05...8.799e+05"} 5 123
foo{vmrange="6.813e+05...7.743e+05"} 0 123
foo{vmrange="5.813e+05...6.813e+05"} 0 123
"#,
        r#"foo{le="7.743e+05"} 0 123
foo{le="8.799e+05"} 5 123
foo{le="+Inf"} 5 123"#,
    );
    f(
        r#"foo{vmrange="8.799e+05...9.813e+05"} 0 123
foo{vmrange="7.743e+05...8.799e+05"} 5 123
foo{vmrange="6.813e+05...7.743e+05"} 0 123
foo{vmrange="5.813e+05...6.813e+05"} 0 123
"#,
        r#"foo{le="7.743e+05"} 0 123
foo{le="8.799e+05"} 5 123
foo{le="+Inf"} 5 123"#,
    );
    f(
        r#"foo{vmrange="4.084e+02...4.642e+02"} 2 123
foo{vmrange="1.234e+02...4.084e+02"} 3 123
"#,
        r#"foo{le="1.234e+02"} 0 123
foo{le="4.084e+02"} 3 123
foo{le="4.642e+02"} 5 123
foo{le="+Inf"} 5 123"#,
    );
    f(
        r#"foo{vmrange="1...2"} 2 123
foo{vmrange="4...6"} 3 123
"#,
        r#"foo{le="1"} 0 123
foo{le="2"} 2 123
foo{le="4"} 2 123
foo{le="6"} 5 123
foo{le="+Inf"} 5 123"#,
    );
    f(
        r#"foo{vmrange="1...5"} 2 123
foo{vmrange="4...6"} 3 123
"#,
        r#"foo{le="1"} 0 123
foo{le="5"} 2 123
foo{le="4"} 2 123
foo{le="6"} 5 123
foo{le="+Inf"} 5 123"#,
    );
    f(
        r#"foo{vmrange="1...5"} 2 123
foo{vmrange="0...5"} 3 123
"#,
        r#"foo{le="1"} 0 123
foo{le="5"} 2 123
foo{le="0"} 2 123
foo{le="+Inf"} 2 123"#,
    );
    f(r#"foo{vmrange="0...1"} 0 123"#, r#""#);
    f(r#"foo{vmrange="0...+Inf"} 0 123"#, r#""#);
    f(r#"foo{vmrange="-Inf...0"} 0 123"#, r#""#);
    f(r#"foo{vmrange="0...0"} 0 0"#, r#""#);
    f(r#"foo{vmrange="-Inf...+Inf"} 0 456"#, r#""#);
    f(
        r#"foo{vmrange="2...3"} 0 123
foo{vmrange="1...2"} 0 123"#,
        r#""#,
    );
    f(r#"foo{vmrange="4.084e+02...4.642e+02"} -5 1"#, r#""#);
    f(r#"foo 3 6"#, r#""#);
    f(r#"foo{le="456"} 3 6"#, r#"foo{le="456"} 3 6"#);
    f(r#"foo{vmrange="foo...bar"} 1 1"#, r#""#);
    f(r#"foo{vmrange="4.084e+02"} 1 1"#, r#""#);
    f(r#"foo{vmrange="4.084e+02...foo"} 1 1"#, r#""#);
}

#[test]
fn get_num_prefix() {
    let f = |s: &str, expected: &str| {
        let prefix = num_prefix(s.as_bytes());
        assert_eq!(prefix, expected.as_bytes(), "num_prefix({s:?})");
        if !prefix.is_empty() {
            assert!(std::str::from_utf8(prefix).unwrap().parse::<f64>().is_ok());
        }
    };
    f("", "");
    f("foo", "");
    f("-", "");
    f(".", "");
    f("-.", "");
    f("+..", "");
    f("1", "1");
    f("12", "12");
    f("1foo", "1");
    f("-123", "-123");
    f("-123bar", "-123");
    f("+123", "+123");
    f("+123.", "+123.");
    f("+123..", "+123.");
    f("+123.-", "+123.");
    f("12.34..", "12.34");
    f("-12.34..", "-12.34");
    f("-12.-34..", "-12.");
}

#[test]
fn numeric_less() {
    let f = |a: &str, b: &str, want: bool| {
        assert_eq!(less(a.as_bytes(), b.as_bytes()), want, "numeric_less({a:?}, {b:?})");
    };
    // 309-digit numbers - must not panic (regression test for GHSA-9g98-8jgr-x2vv)
    let big = "9".repeat(309);
    f("", "", false);
    f("", "321", true);
    f("321", "", false);
    f("", "abc", true);
    f("abc", "", false);
    f("foo", "123", false);
    f("123", "foo", true);
    f("123", "321", true);
    f("321", "123", false);
    f("123", "123", false);
    f("a", "b", true);
    f("b", "a", false);
    f("a", "a", false);
    f("foo123", "foo", false);
    f("foo", "foo123", true);
    f("foo", "foo", false);
    f("123foo", "123bar", false);
    f("123bar", "123foo", true);
    f("123bar", "123bar", false);
    f("1:0:0", "1:0:2", true);
    f("1:0:15", "1:0:2", false);
    f("0", "00", false);
    f("aa", "ab", true);
    f("ab", "abc", true);
    f("a0001", "a0000001", false);
    f("a10", "abcdefgh2", true);
    f("a1b", "a01b", false);
    f("a001b01", "a01b001", false);
    f("a01b001", "a001b01", false);
    f("a01b001", "a001b01", false);
    f("a1", "a1x", true);
    f("1b", "1ax", false);
    f("082", "83", true);
    f("083a", "9a", false);
    f("083a", "94a", true);
    f("-123", "123", true);
    f("-123", "+123", true);
    f("-123", "-123", false);
    f("123", "-123", false);
    f("12.9", "12.56", false);
    f("12.56", "12.9", true);
    f("12.9", "12.9", false);
    f(&big, "1", false);
    f("1", &big, true);
    f(&big, &big, false);
    f(&format!("-{big}"), &big, true);
    f(&big, &format!("-{big}"), false);
}
