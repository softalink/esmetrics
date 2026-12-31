use std::io::Write;

use super::*;
use crate::prompb::MetricType;
use crate::protobuf::{write_bytes, write_varint};

fn msg(parts: &[(u32, &[u8])]) -> Vec<u8> {
    let mut dst = Vec::new();
    for &(num, data) in parts {
        write_bytes(&mut dst, num, data);
    }
    dst
}

fn varint(dst: &mut Vec<u8>, num: u32, v: u64) {
    write_varint(dst, u64::from(num << 3));
    write_varint(dst, v);
}

fn fixed64(dst: &mut Vec<u8>, num: u32, v: u64) {
    write_varint(dst, u64::from(num << 3 | 1));
    dst.extend_from_slice(&v.to_le_bytes());
}

fn sint(v: i64) -> u64 {
    ((v << 1) ^ (v >> 63)) as u64
}

const SECOND: u64 = 1_000_000_000;

fn string_value(s: &str) -> Vec<u8> {
    msg(&[(1, s.as_bytes())])
}

fn key_value(k: &str, value: &[u8]) -> Vec<u8> {
    msg(&[(1, k.as_bytes()), (2, value)])
}

fn string_kv(k: &str, v: &str) -> Vec<u8> {
    key_value(k, &string_value(v))
}

/// The attribute fields `num` of a data point.
fn attributes(num: u32, attrs: &[Vec<u8>]) -> Vec<u8> {
    let parts: Vec<(u32, &[u8])> = attrs.iter().map(|a| (num, a.as_slice())).collect();
    msg(&parts)
}

#[derive(Clone, Default)]
struct Metric {
    name: &'static str,
    description: &'static str,
    unit: &'static str,
    /// The field number and message of the metric data.
    data: (u32, Vec<u8>),
    metadata: Vec<Vec<u8>>,
}

impl Metric {
    fn encode(&self) -> Vec<u8> {
        let mut dst = msg(&[
            (1, self.name.as_bytes()),
            (2, self.description.as_bytes()),
            (3, self.unit.as_bytes()),
            (self.data.0, &self.data.1),
        ]);
        for m in &self.metadata {
            write_bytes(&mut dst, 12, m);
        }
        dst
    }
}

fn with_extra(k: &str, v: &str, extra: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let mut attrs = vec![string_kv(k, v)];
    attrs.extend_from_slice(extra);
    attrs
}

fn packed_fixed64(values: impl IntoIterator<Item = u64>) -> Vec<u8> {
    values.into_iter().flat_map(u64::to_le_bytes).collect()
}

fn gauge(name: &'static str, unit: &'static str, extra: &[Vec<u8>]) -> Metric {
    let mut p = attributes(7, &with_extra("label1", "value1", extra));
    fixed64(&mut p, 6, 15);
    fixed64(&mut p, 3, 15 * SECOND);
    let data = (5, msg(&[(1, &p)]));
    Metric { name, unit, description: "I'm a gauge", data, ..Default::default() }
}

fn gauge_unknown(name: &'static str, unit: &'static str) -> Metric {
    let mut m = gauge(name, unit, &[]);
    m.description = "I'm not a gauge";
    m.metadata.push(string_kv("prometheus.type", "unknown"));
    m
}

fn sum(name: &'static str, unit: &'static str, monotonic: bool, extra: &[Vec<u8>]) -> Metric {
    let mut p = attributes(7, &with_extra("label5", "value5", extra));
    fixed64(&mut p, 4, 15.5f64.to_bits());
    fixed64(&mut p, 3, 150 * SECOND);
    let mut data = msg(&[(1, &p)]);
    varint(&mut data, 3, u64::from(monotonic));
    let description = "I might be a counter or gauge, depending on the IsMonotonic";
    Metric { name, unit, description, data: (7, data), ..Default::default() }
}

fn histogram(name: &'static str, unit: &'static str, has_sum: bool) -> Metric {
    let mut p = attributes(9, &[string_kv("label2", "value2")]);
    fixed64(&mut p, 3, 30 * SECOND);
    fixed64(&mut p, 4, 15);
    if has_sum {
        fixed64(&mut p, 5, 30f64.to_bits());
    }
    write_bytes(&mut p, 6, &packed_fixed64([0, 5, 10, 0, 0]));
    write_bytes(&mut p, 7, &packed_fixed64([0.1, 0.5, 1.0, 5.0].map(f64::to_bits)));
    Metric { name, unit, description: "I'm a Histogram", data: (9, msg(&[(1, &p)])), ..Default::default() }
}

fn exp_histogram(name: &'static str, unit: &'static str) -> Metric {
    let buckets = |counts: &[u64]| {
        let mut dst = Vec::new();
        varint(&mut dst, 1, sint(2));
        let mut packed = Vec::new();
        counts.iter().for_each(|&c| write_varint(&mut packed, c));
        write_bytes(&mut dst, 2, &packed);
        dst
    };
    let mut p = attributes(1, &[string_kv("label1", "value1")]);
    fixed64(&mut p, 3, 15 * SECOND);
    fixed64(&mut p, 4, 31);
    fixed64(&mut p, 5, 588f64.to_bits());
    varint(&mut p, 6, sint(0));
    write_bytes(&mut p, 8, &buckets(&[1, 2, 3, 4, 5, 0, 0, 1]));
    write_bytes(&mut p, 9, &buckets(&[1, 2, 3, 4, 5]));
    Metric { name, unit, data: (10, msg(&[(1, &p)])), ..Default::default() }
}

fn summary(name: &'static str, unit: &'static str) -> Metric {
    let mut p = attributes(7, &[string_kv("label6", "value6")]);
    fixed64(&mut p, 3, 35 * SECOND);
    fixed64(&mut p, 4, 5);
    fixed64(&mut p, 5, 32.5f64.to_bits());
    for (quantile, value) in [(0.1f64, 7.5f64), (0.5, 10.0), (1.0, 15.0)] {
        let mut q = Vec::new();
        fixed64(&mut q, 1, quantile.to_bits());
        fixed64(&mut q, 2, value.to_bits());
        write_bytes(&mut p, 6, &q);
    }
    Metric { name, unit, description: "I'm a Summary", data: (11, msg(&[(1, &p)])), ..Default::default() }
}

fn metrics_data(metrics: &[Metric]) -> Vec<u8> {
    let resource = msg(&[(1, &string_kv("job", "vm"))]);
    let scope = msg(&[(1, b"foo"), (2, b"bar"), (3, &string_kv("abc", "qwe"))]);
    let mut scope_metrics = msg(&[(1, &scope)]);
    for m in metrics {
        write_bytes(&mut scope_metrics, 2, &m.encode());
    }
    msg(&[(1, &msg(&[(1, &resource), (2, &scope_metrics)]))])
}

type Series = (String, Vec<(String, String)>, f64, i64);
type Metadata = (String, String, MetricType, String);

fn series(naming: Naming, name: &str, t: i64, v: f64, extra: &[(&str, &str)]) -> Series {
    let scope = |n: &str| String::from_utf8(naming.label_name(&Cow::Borrowed(n.as_bytes())).into_owned()).unwrap();
    let mut labels = vec![
        ("__name__".to_owned(), name.to_owned()),
        (scope("scope.name"), "foo".to_owned()),
        (scope("scope.version"), "bar".to_owned()),
        (scope("scope.attributes.abc"), "qwe".to_owned()),
    ];
    labels.extend(extra.iter().map(|&(k, v)| (k.to_owned(), v.to_owned())));
    labels.sort();
    (name.to_owned(), labels, v, t)
}

fn metadata(name: &str, help: &str, metric_type: MetricType, unit: &str) -> Metadata {
    (name.into(), help.into(), metric_type, unit.into())
}

fn sort_series(s: &mut [Series]) {
    s.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)).then(a.2.total_cmp(&b.2)));
}

fn check(naming: Naming, metrics: &[Metric], mut want: Vec<Series>, want_metadata: &[Metadata]) {
    let data = metrics_data(metrics);
    sort_series(&mut want);
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gzip.write_all(&data).unwrap();
    let mut zstd = Vec::new();
    esm_encoding::zstd::compress_level(&mut zstd, &data, 3);
    for (encoding, body) in [("", data.clone()), ("gzip", gzip.finish().unwrap()), ("zstd", zstd)] {
        let mut calls = 0;
        parse_stream_with(&body[..], encoding, None, naming, |wr| {
            calls += 1;
            let s = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
            let mut got: Vec<Series> = wr
                .timeseries()
                .map(|ts| {
                    let mut labels: Vec<(String, String)> =
                        ts.labels.iter().map(|l| (s(&l.name), s(&l.value))).collect();
                    labels.sort();
                    let name = labels.iter().find(|l| l.0 == "__name__").map_or(String::new(), |l| l.1.clone());
                    let [sample] = ts.samples else { panic!("unexpected samples count") };
                    (name, labels, sample.value, sample.timestamp)
                })
                .collect();
            sort_series(&mut got);
            assert_eq!(got, want, "{encoding}");
            let got_metadata: Vec<Metadata> =
                wr.metadata.iter().map(|m| (s(&m.metric_family_name), s(&m.help), m.metric_type, s(&m.unit))).collect();
            assert_eq!(got_metadata, want_metadata, "{encoding}");
            Ok(())
        })
        .unwrap();
        assert_eq!(calls, 1);
    }
}

#[test]
fn test_parse_stream() {
    let plain = Naming { labels: false, metric_names: false, underscore_sanitization: true };
    let prom = Naming { labels: true, metric_names: true, ..plain };
    let names_only = Naming { metric_names: true, ..plain };
    let job = ("job", "vm");
    let l1 = ("label1", "value1");
    let l2 = ("label2", "value2");
    let l5 = ("label5", "value5");
    let l6 = ("label6", "value6");
    let gauge_help = "I'm a gauge";
    let sum_help = "I might be a counter or gauge, depending on the IsMonotonic";

    // All metric types
    let p = |name: &str, t: i64, v: f64, extra: &[(&str, &str)]| series(plain, name, t, v, extra);
    let mut want = vec![
        p("my-gauge", 15000, 15.0, &[job, l1]),
        p("my-gauge-unknown", 15000, 15.0, &[job, l1]),
        p("my-sum", 150000, 15.5, &[job, l5]),
        p("my-summary_sum", 35000, 32.5, &[job, l6]),
        p("my-summary_count", 35000, 5.0, &[job, l6]),
        p("my-summary", 35000, 7.5, &[job, l6, ("quantile", "0.1")]),
        p("my-summary", 35000, 10.0, &[job, l6, ("quantile", "0.5")]),
        p("my-summary", 35000, 15.0, &[job, l6, ("quantile", "1")]),
        p("my-histogram_count", 30000, 15.0, &[job, l2]),
        p("my-histogram_sum", 30000, 30.0, &[job, l2]),
        p("my-sumless-histogram_count", 30000, 15.0, &[job, l2]),
    ];
    for name in ["my-histogram_bucket", "my-sumless-histogram_bucket"] {
        for (le, v) in [("0.1", 0.0), ("0.5", 5.0), ("1", 15.0), ("5", 15.0), ("+Inf", 15.0)] {
            want.push(p(name, 30000, v, &[job, l2, ("le", le)]));
        }
    }
    check(
        plain,
        &[
            gauge("my-gauge", "", &[]),
            gauge_unknown("my-gauge-unknown", ""),
            histogram("my-histogram", "", true),
            histogram("my-sumless-histogram", "", false),
            sum("my-sum", "", false, &[]),
            summary("my-summary", ""),
        ],
        want,
        &[
            metadata("my-gauge", gauge_help, MetricType::GAUGE, ""),
            metadata("my-gauge-unknown", "I'm not a gauge", MetricType::UNKNOWN, ""),
            metadata("my-histogram", "I'm a Histogram", MetricType::HISTOGRAM, ""),
            metadata("my-sumless-histogram", "I'm a Histogram", MetricType::HISTOGRAM, ""),
            metadata("my-sum", sum_help, MetricType::GAUGE, ""),
            metadata("my-summary", "I'm a Summary", MetricType::SUMMARY, ""),
        ],
    );

    // Gauge
    check(
        plain,
        &[gauge("my-gauge", "", &[])],
        vec![p("my-gauge", 15000, 15.0, &[job, l1])],
        &[metadata("my-gauge", gauge_help, MetricType::GAUGE, "")],
    );

    // Gauges with units and Prometheus naming
    let gauge_case = |metric: &'static str, unit: &'static str, want_name: &str| {
        check(
            prom,
            &[gauge(metric, unit, &[])],
            vec![series(prom, want_name, 15000, 15.0, &[job, l1])],
            &[metadata(want_name, gauge_help, MetricType::GAUGE, unit)],
        );
    };
    // unit
    gauge_case("my-gauge", "ms", "my_gauge_milliseconds");
    // unit inside the metric name
    gauge_case("my-gauge-milliseconds", "ms", "my_gauge_milliseconds");
    // ratio suffix
    gauge_case("my-gauge-milliseconds", "1", "my_gauge_milliseconds_ratio");

    let mut without_metadata = gauge("my-gauge-without-meta", "", &[]);
    without_metadata.description = "";
    check(
        prom,
        &[gauge("my-gauge-milliseconds", "ms", &[]), without_metadata],
        vec![
            series(prom, "my_gauge_milliseconds", 15000, 15.0, &[job, l1]),
            series(prom, "my_gauge_without_meta", 15000, 15.0, &[job, l1]),
        ],
        &[
            metadata("my_gauge_milliseconds", gauge_help, MetricType::GAUGE, "ms"),
            metadata("my_gauge_without_meta", "", MetricType::GAUGE, ""),
        ],
    );

    // Sums with the total suffix, which may already be in the name, and with a complex unit
    for (metric, unit, want_name) in [
        ("my-sum", "ms", "my_sum_milliseconds_total"),
        ("my-total-sum", "ms", "my_sum_milliseconds_total"),
        ("my-total-sum", "m/s", "my_sum_meters_per_second_total"),
    ] {
        check(
            prom,
            &[sum(metric, unit, true, &[])],
            vec![series(prom, want_name, 150000, 15.5, &[job, l5])],
            &[metadata(want_name, sum_help, MetricType::COUNTER, unit)],
        );
    }

    // Exponential histograms
    let bucket = |range: &str, v: f64| {
        series(prom, "test_histogram_meters_per_second_bucket", 15000, v, &[job, l1, ("vmrange", range)])
    };
    check(
        prom,
        &[exp_histogram("test-histogram", "m/s")],
        vec![
            bucket("6.400e+01...1.280e+02", 5.0),
            bucket("4.000e+00...8.000e+00", 1.0),
            bucket("8.000e+00...1.600e+01", 2.0),
            bucket("1.600e+01...3.200e+01", 3.0),
            bucket("3.200e+01...6.400e+01", 4.0),
            bucket("5.120e+02...1.024e+03", 1.0),
            bucket("-8.000e+00...-4.000e+00", 1.0),
            bucket("-1.600e+01...-8.000e+00", 2.0),
            bucket("-3.200e+01...-1.600e+01", 3.0),
            bucket("-6.400e+01...-3.200e+01", 4.0),
            bucket("-1.280e+02...-6.400e+01", 5.0),
            series(prom, "test_histogram_meters_per_second_count", 15000, 31.0, &[job, l1]),
            series(prom, "test_histogram_meters_per_second_sum", 15000, 588.0, &[job, l1]),
        ],
        &[metadata("test_histogram_meters_per_second", "", MetricType::HISTOGRAM, "m/s")],
    );

    // Gauge with deeply nested attributes
    let int = |v: u64| {
        let mut dst = Vec::new();
        varint(&mut dst, 3, v);
        dst
    };
    let double = |v: f64| {
        let mut dst = Vec::new();
        fixed64(&mut dst, 4, v.to_bits());
        dst
    };
    let array = msg(&[(1, &string_value("value5")), (1, &msg(&[(6, b"")]))]);
    let nested_kv_list = msg(&[
        (1, &key_value("integer", &int(15))),
        (1, &key_value("double", &double(5.1))),
        (1, &string_kv("string", "value2")),
    ]);
    let nested = msg(&[
        (1, &msg(&[(1, b"empty_value")])),
        (1, &string_kv("value_top_2", "valuetop")),
        (1, &key_value("nested_kv_list", &msg(&[(6, &nested_kv_list)]))),
    ]);
    let attrs = [
        string_kv("label1", "value1"),
        key_value("emptylabelvalue", b""),
        msg(&[(1, b"emptylabel")]),
        key_value("label_array", &msg(&[(5, &array)])),
        key_value("nested_label", &msg(&[(6, &nested)])),
    ];
    let mut point = attributes(7, &attrs);
    fixed64(&mut point, 6, 15);
    fixed64(&mut point, 3, 15 * SECOND);
    let deep =
        Metric { name: "my-gauge", description: "it's a test", data: (5, msg(&[(1, &point)])), ..Default::default() };
    check(
        plain,
        &[deep],
        vec![p(
            "my-gauge",
            15000,
            15.0,
            &[
                job,
                l1,
                ("label_array", r#"["value5",{}]"#),
                ("nested_label.value_top_2", "valuetop"),
                ("nested_label.nested_kv_list.integer", "15"),
                ("nested_label.nested_kv_list.double", "5.1"),
                ("nested_label.nested_kv_list.string", "value2"),
            ],
        )],
        &[metadata("my-gauge", "it's a test", MetricType::GAUGE, "")],
    );

    // Translation of metric names only
    let service = ("service.name", "dev");
    let extra = [string_kv(service.0, service.1)];
    check(
        names_only,
        &[sum("my-total-sum", "m/s", true, &extra)],
        vec![series(names_only, "my_sum_meters_per_second_total", 150000, 15.5, &[job, l5, service])],
        &[metadata("my_sum_meters_per_second_total", sum_help, MetricType::COUNTER, "m/s")],
    );
    check(
        names_only,
        &[gauge("my-gauge-milliseconds", "1", &extra)],
        vec![series(names_only, "my_gauge_milliseconds_ratio", 15000, 15.0, &[job, l1, service])],
        &[metadata("my_gauge_milliseconds_ratio", gauge_help, MetricType::GAUGE, "1")],
    );
}

/// The buffers of a request are reused by the next ones, so nothing of a bigger request may remain.
#[test]
fn requests_of_different_sizes() {
    let naming = Naming { labels: false, metric_names: false, underscore_sanitization: true };
    for size in [10, 3 << 20, 1, 100_000, 5 << 19, 1000, 1] {
        let value = "x".repeat(size);
        check(
            naming,
            &[gauge("my-gauge", "", &[string_kv("size", &value)])],
            vec![series(naming, "my-gauge", 15000, 15.0, &[("job", "vm"), ("label1", "value1"), ("size", &value)])],
            &[metadata("my-gauge", "I'm a gauge", MetricType::GAUGE, "")],
        );
    }
}
