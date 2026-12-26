use super::histogram::{BucketSpan, NativeHistogram, format_vmrange};
use super::*;
use crate::protobuf::{write_bytes, write_varint};

fn md(
    t: u32,
    name: &'static str,
    help: &'static str,
    unit: &'static str,
    project: u32,
    account: u32,
) -> MetricMetadata<'static> {
    MetricMetadata {
        metric_type: MetricType(t),
        metric_family_name: name.as_bytes().into(),
        help: help.as_bytes().into(),
        unit: unit.as_bytes().into(),
        account_id: account,
        project_id: project,
    }
}

type Series<'a> = (&'a [(&'a str, &'a str)], &'a [(f64, i64)]);

fn wr(series: &[Series<'static>], metadata: Vec<MetricMetadata<'static>>) -> WriteRequest<'static> {
    let mut wr = WriteRequest { metadata, ..Default::default() };
    for (labels, samples) in series {
        let labels: Vec<Label> = labels.iter().map(|(n, v)| Label::new(*n, *v)).collect();
        let samples: Vec<Sample> = samples.iter().map(|&(value, timestamp)| Sample { value, timestamp }).collect();
        wr.push_series(&labels, &samples);
    }
    wr
}

#[test]
fn write_request_marshal_unmarshal() {
    // Verify that the marshaled protobuf is unmarshalled properly
    let f = |wrm: WriteRequest<'static>| {
        let mut data = Vec::new();
        wrm.marshal_protobuf(&mut data);
        let mut got = WriteRequest::default();
        got.unmarshal_protobuf(&data).unwrap();
        assert_eq!(got, wrm);
        let mut data_result = Vec::new();
        wrm.marshal_protobuf(&mut data_result);
        assert_eq!(data_result, data);
    };
    let labels: &[(&str, &str)] =
        &[("__name__", "process_cpu_seconds_total"), ("instance", "host-123:4567"), ("job", "node-exporter")];
    let samples: &[(f64, i64)] = &[(123.3434, 8939432423), (-123.3434, 18939432423)];
    let cpu =
        || md(1, "process_cpu_seconds_total", "Total user and system CPU time spent in seconds", "seconds", 123, 456);

    f(wr(&[], vec![]));
    f(wr(&[(labels, &[(1.0, 1000)])], vec![]));
    f(wr(&[(&[], samples)], vec![]));
    f(wr(&[(labels, samples)], vec![cpu()]));
    f(wr(&[(labels, samples), (&[("foo", "bar")], &[(9873.0, 0)])], vec![cpu()]));
    // only metadata
    f(wr(&[], vec![cpu()]));
    // only metadata several
    f(wr(&[], vec![cpu(), md(2, "process_memory_bytes", "Total user and system memory in bytes", "bytes", 1, 2)]));
}

fn double(dst: &mut Vec<u8>, num: u64, v: f64) {
    write_varint(dst, num << 3 | 1);
    dst.extend_from_slice(&v.to_le_bytes());
}

fn varint(dst: &mut Vec<u8>, num: u64, v: u64) {
    write_varint(dst, num << 3);
    write_varint(dst, v);
}

fn sint(v: i64) -> u64 {
    ((v << 1) ^ (v >> 63)) as u64
}

fn encode_time_series(labels: &[(&str, &str)], samples: &[(f64, i64)], histograms: &[Vec<u8>]) -> Vec<u8> {
    let mut dst = Vec::new();
    for (name, value) in labels {
        let mut msg = Vec::new();
        write_bytes(&mut msg, 1, name.as_bytes());
        write_bytes(&mut msg, 2, value.as_bytes());
        write_bytes(&mut dst, 1, &msg);
    }
    for &(value, timestamp) in samples {
        let mut msg = Vec::new();
        if value != 0.0 {
            double(&mut msg, 1, value);
        }
        if timestamp != 0 {
            varint(&mut msg, 2, timestamp as u64);
        }
        write_bytes(&mut dst, 2, &msg);
    }
    for h in histograms {
        write_bytes(&mut dst, 4, h);
    }
    dst
}

fn encode_histogram(h: &NativeHistogram) -> Vec<u8> {
    let mut dst = Vec::new();
    varint(&mut dst, 1, h.count_int);
    if h.is_count_float {
        double(&mut dst, 2, h.count_float);
    }
    if h.sum != 0.0 {
        double(&mut dst, 3, h.sum);
    }
    if h.schema != 0 {
        varint(&mut dst, 4, sint(h.schema.into()));
    }
    if h.zero_threshold != 0.0 {
        double(&mut dst, 5, h.zero_threshold);
    }
    varint(&mut dst, 6, h.zero_count_int);
    if h.is_zero_count_float {
        double(&mut dst, 7, h.zero_count_float);
    }
    let span = |s: &BucketSpan| {
        let mut msg = Vec::new();
        if s.offset != 0 {
            varint(&mut msg, 1, sint(s.offset.into()));
        }
        if s.length != 0 {
            varint(&mut msg, 2, s.length.into());
        }
        msg
    };
    let packed = |deltas: &[i64]| {
        let mut msg = Vec::new();
        deltas.iter().for_each(|&d| write_varint(&mut msg, sint(d)));
        msg
    };
    let doubles = |counts: &[f64]| counts.iter().flat_map(|c| c.to_le_bytes()).collect::<Vec<u8>>();
    for s in &h.negative_spans {
        write_bytes(&mut dst, 8, &span(s));
    }
    if !h.negative_deltas.is_empty() {
        write_bytes(&mut dst, 9, &packed(&h.negative_deltas));
    }
    if !h.negative_counts.is_empty() {
        write_bytes(&mut dst, 10, &doubles(&h.negative_counts));
    }
    for s in &h.positive_spans {
        write_bytes(&mut dst, 11, &span(s));
    }
    if !h.positive_deltas.is_empty() {
        write_bytes(&mut dst, 12, &packed(&h.positive_deltas));
    }
    if !h.positive_counts.is_empty() {
        write_bytes(&mut dst, 13, &doubles(&h.positive_counts));
    }
    if h.timestamp != 0 {
        varint(&mut dst, 15, h.timestamp as u64);
    }
    dst
}

fn spans(spans: &[(i32, u32)]) -> Vec<BucketSpan> {
    spans.iter().map(|&(offset, length)| BucketSpan { offset, length }).collect()
}

/// An expected series: the metric name suffix, the `vmrange` bounds, the value and the timestamp.
type Want = (&'static str, Option<(f64, f64)>, f64, i64);

// The bucket bounds are the values of Go's table, not mathematical constants.
#[allow(clippy::approx_constant)]
#[test]
fn unmarshal_time_series() {
    let f = |labels: &[(&str, &str)], histograms: &[NativeHistogram], want: &[Want]| {
        let encoded: Vec<Vec<u8>> = histograms.iter().map(encode_histogram).collect();
        let src = encode_time_series(labels, &[], &encoded);
        let mut got = WriteRequest::default();
        got.unmarshal_time_series(&src).unwrap();
        let got: Vec<(String, Vec<Sample>)> =
            got.timeseries().map(|ts| (format!("{:?}", ts.labels), ts.samples.to_vec())).collect();
        let want: Vec<(String, Vec<Sample>)> = want
            .iter()
            .map(|&(suffix, vmrange, value, timestamp)| {
                let mut ls: Vec<Label> = labels
                    .iter()
                    .map(|&(n, v)| {
                        let v = if n == "__name__" { format!("{v}{suffix}") } else { v.to_owned() };
                        Label::owned(n, v)
                    })
                    .collect();
                if let Some((lo, hi)) = vmrange {
                    ls.push(Label::owned("vmrange", format_vmrange(lo, hi)));
                }
                (format!("{ls:?}"), vec![Sample { value, timestamp }])
            })
            .collect();
        assert_eq!(got, want);
    };
    let name: &[(&str, &str)] = &[("__name__", "rpc_latency_seconds")];
    let name_job: &[(&str, &str)] = &[("__name__", "rpc_latency_seconds"), ("job", "node-exporter")];

    // classic time series with samples, no histogram
    {
        let src = encode_time_series(name_job, &[(1.5, 5000)], &[]);
        let mut got = WriteRequest::default();
        got.unmarshal_time_series(&src).unwrap();
        assert_eq!(
            got,
            wr(&[(&[("__name__", "rpc_latency_seconds"), ("job", "node-exporter")], &[(1.5, 5000)])], vec![])
        );
    }

    // basic positive histogram
    f(
        name_job,
        &[NativeHistogram {
            count_int: 13,
            sum: 175.5,
            schema: 0,
            zero_threshold: 0.00001,
            zero_count_int: 2,
            positive_spans: spans(&[(0, 4), (2, 1)]),
            positive_deltas: vec![2, -1, 2, -1, 1],
            timestamp: 1000,
            ..Default::default()
        }],
        &[
            ("_count", None, 13.0, 1000),
            ("_sum", None, 175.5, 1000),
            ("_bucket", Some((-0.00001, 0.00001)), 2.0, 1000),
            ("_bucket", Some((0.5, 1.0)), 2.0, 1000),
            ("_bucket", Some((1.0, 2.0)), 1.0, 1000),
            ("_bucket", Some((2.0, 4.0)), 3.0, 1000),
            ("_bucket", Some((4.0, 8.0)), 2.0, 1000),
            ("_bucket", Some((32.0, 64.0)), 3.0, 1000),
        ],
    );

    // basic negative histogram
    f(
        name,
        &[NativeHistogram {
            count_int: 7,
            sum: -15.0,
            timestamp: 2000,
            negative_spans: spans(&[(1, 2)]),
            negative_deltas: vec![3, 1],
            ..Default::default()
        }],
        &[
            ("_count", None, 7.0, 2000),
            ("_sum", None, -15.0, 2000),
            ("_bucket", Some((-2.0, -1.0)), 3.0, 2000),
            ("_bucket", Some((-4.0, -2.0)), 4.0, 2000),
        ],
    );

    // float histogram
    let float = |count_float: f64, timestamp: i64, positive: &[(i32, u32)], negative_counts: &[f64]| NativeHistogram {
        is_count_float: true,
        count_float,
        sum: 1.0,
        schema: 1,
        zero_threshold: 0.00001,
        is_zero_count_float: true,
        zero_count_float: 0.5,
        timestamp,
        positive_spans: spans(positive),
        positive_counts: vec![1.5, 1.0],
        negative_counts: negative_counts.to_vec(),
        ..Default::default()
    };
    f(
        name,
        &[float(2.5, 3000, &[(0, 2)], &[])],
        &[
            ("_count", None, 2.5, 3000),
            ("_sum", None, 1.0, 3000),
            ("_bucket", Some((-0.00001, 0.00001)), 0.5, 3000),
            ("_bucket", Some((0.7071, 1.0)), 1.5, 3000),
            ("_bucket", Some((1.0, 1.414)), 1.0, 3000),
        ],
    );

    // count-only histogram: no buckets, just count and sum
    f(
        name,
        &[NativeHistogram { count_int: 10, sum: 42.0, schema: 3, timestamp: 4000, ..Default::default() }],
        &[("_count", None, 10.0, 4000), ("_sum", None, 42.0, 4000)],
    );

    // verify histogram fields are correctly reused
    let mut h1 = float(2.5, 3000, &[(1, 2)], &[]);
    h1.negative_spans = spans(&[(0, 1)]);
    let mut h2 = float(0.0, 4000, &[(0, 2)], &[1.5, 0.0]);
    h2.negative_spans = spans(&[(0, 1)]);
    f(
        name,
        &[h1, h2],
        &[
            ("_count", None, 2.5, 3000),
            ("_sum", None, 1.0, 3000),
            ("_bucket", Some((-0.00001, 0.00001)), 0.5, 3000),
            ("_bucket", Some((1.0, 1.414)), 1.5, 3000),
            ("_bucket", Some((1.414, 2.0)), 1.0, 3000),
            ("_count", None, 0.0, 4000),
            ("_sum", None, 1.0, 4000),
            ("_bucket", Some((-0.00001, 0.00001)), 0.5, 4000),
            ("_bucket", Some((0.7071, 1.0)), 1.5, 4000),
            ("_bucket", Some((1.0, 1.414)), 1.0, 4000),
            ("_bucket", Some((-1.0, -0.7071)), 1.5, 4000),
        ],
    );
}

#[test]
fn write_request_unmarshaler_reset_after_error() {
    let mut wr = WriteRequest::default();
    let metadata = |t: MetricType| {
        let mut m = Vec::new();
        varint(&mut m, 1, t.0.into());
        m
    };

    // Decode a valid request
    let mut good = Vec::new();
    write_bytes(&mut good, 3, &metadata(MetricType::GAUGE));
    write_bytes(&mut good, 1, &encode_time_series(&[("job", "a")], &[(1.0, 1)], &[]));

    // Bad request: includes samples and a native histogram
    let mut bad = Vec::new();
    write_bytes(&mut bad, 3, &metadata(MetricType::COUNTER));
    let histogram = encode_histogram(&NativeHistogram::default());
    write_bytes(&mut bad, 1, &encode_time_series(&[("__name__", "stale")], &[(42.0, 1000)], &[histogram]));

    // Good request: omitted proto3 fields must decode as zero values
    let mut next = Vec::new();
    write_bytes(&mut next, 3, b"");
    let mut label = Vec::new();
    write_bytes(&mut label, 2, b"v");
    let mut series = Vec::new();
    write_bytes(&mut series, 1, &label);
    write_bytes(&mut series, 2, b"");
    write_bytes(&mut next, 1, &series);

    wr.unmarshal_protobuf(&good).unwrap();
    assert!(wr.unmarshal_protobuf(&bad).is_err(), "expecting non-nil error");
    wr.unmarshal_protobuf(&next).unwrap();
    let mut want = self::wr(&[(&[("", "v")], &[(0.0, 0)])], vec![]);
    want.metadata.push(MetricMetadata::default());
    assert_eq!(wr, want);
}
