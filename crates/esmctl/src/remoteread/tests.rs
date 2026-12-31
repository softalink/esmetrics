//! Go builds the inputs of its tests with the encoders of Prometheus. They were written to `testdata/remoteread` by the
//! program in `testdata/generate`, as the encoders aren't ported.
use super::proto::Label;
use super::*;
use crate::tsdb::histogram::{FloatHistogram, Span};
use crate::vm::LabelPair;

const HISTOGRAM_CHUNK: &[u8] = include_bytes!("../../testdata/remoteread/histogram_chunk.bin");
const FLOAT_HISTOGRAM_CHUNK: &[u8] = include_bytes!("../../testdata/remoteread/float_histogram_chunk.bin");
const READ_RESPONSE: &[u8] = include_bytes!("../../testdata/remoteread/read_response.bin");
const READ_RESPONSE_NHCB: &[u8] = include_bytes!("../../testdata/remoteread/read_response_nhcb.bin");
const STREAM_RESPONSE: &[u8] = include_bytes!("../../testdata/remoteread/stream_response.bin");

/// The histogram of the Go tests, converted to floats.
fn test_histogram(mul: f64) -> FloatHistogram {
    FloatHistogram {
        schema: 0,
        count: 10.0 * mul,
        sum: 25.5 * mul,
        zero_threshold: 0.001,
        zero_count: 2.0 * mul,
        positive_spans: vec![Span { offset: 0, length: 2 }],
        // The deltas are 1 and 2.
        positive_buckets: vec![mul, 3.0 * mul],
        negative_spans: vec![Span { offset: 0, length: 1 }],
        negative_buckets: vec![4.0 * mul],
        ..FloatHistogram::default()
    }
}

fn label(name: &str, value: &str) -> Label {
    Label { name: name.to_owned(), value: value.to_owned() }
}

#[test]
fn convert_histograms() {
    let f = |samples: &[HistogramSample], labels: &[Label], expected: &[TimeSeries]| {
        assert_eq!(super::convert_histograms(samples, labels).unwrap(), expected);
    };
    let sample = |timestamp, mul| HistogramSample { timestamp, histogram: test_histogram(mul) };

    // series without samples
    f(&[], &[label("__name__", "foo")], &[]);

    // series without the metric name must be skipped
    f(&[sample(1000, 1.0)], &[label("job", "bar")], &[]);

    // native histogram must be converted to _count, _sum and _bucket series
    // in the same way as VictoriaMetrics does for Prometheus remote write protocol
    let series = |suffix: &str, vmrange: &str, values: [f64; 2]| {
        let pair = |name: &str, value: &str| LabelPair { name: name.to_owned(), value: value.to_owned() };
        let mut label_pairs = vec![pair("job", "bar")];
        if !vmrange.is_empty() {
            label_pairs.push(pair("vmrange", vmrange));
        }
        TimeSeries {
            name: format!("request_duration_seconds{suffix}"),
            label_pairs,
            timestamps: vec![1000, 2000],
            values: values.to_vec(),
        }
    };
    f(
        &[sample(1000, 1.0), sample(2000, 2.0)],
        &[label("__name__", "request_duration_seconds"), label("job", "bar")],
        &[
            series("_count", "", [10.0, 20.0]),
            series("_sum", "", [25.5, 51.0]),
            series("_bucket", "-1.000e+00...-5.000e-01", [4.0, 8.0]),
            series("_bucket", "-1.000e-03...1.000e-03", [2.0, 4.0]),
            series("_bucket", "5.000e-01...1.000e+00", [1.0, 2.0]),
            series("_bucket", "1.000e+00...2.000e+00", [3.0, 6.0]),
        ],
    );
}

#[test]
fn parse_histograms() {
    let samples = super::parse_histograms(Chunk::HISTOGRAM, HISTOGRAM_CHUNK).unwrap();
    assert_eq!(samples.len(), 2);
    for (sample, (timestamp, count, sum)) in samples.iter().zip([(1000, 10.0, 25.5), (2000, 20.0, 51.0)]) {
        assert_eq!(sample.timestamp, timestamp);
        assert_eq!(sample.histogram.count, count);
        assert_eq!(sample.histogram.sum, sum);
    }
    assert_eq!(samples[1].histogram, test_histogram(2.0));

    // unsupported chunk encoding must return error
    super::parse_histograms(Chunk::XOR, HISTOGRAM_CHUNK).unwrap_err();
}

#[test]
fn parse_float_histograms() {
    let samples = super::parse_histograms(Chunk::FLOAT_HISTOGRAM, FLOAT_HISTOGRAM_CHUNK).unwrap();
    assert_eq!(samples.len(), 1);
    assert_eq!(samples[0].timestamp, 1000);
    assert_eq!(samples[0].histogram.count, 10.0);
    assert_eq!(samples[0].histogram, test_histogram(1.0));
}

fn collect(process: impl FnOnce(&mut StreamCallback<'_>) -> Result<()>) -> Result<Vec<TimeSeries>> {
    let mut tss = Vec::new();
    process(&mut |ts| {
        tss.push(ts);
        Ok(())
    })?;
    Ok(tss)
}

#[test]
fn process_response() {
    let tss = collect(|callback| super::process_response(READ_RESPONSE, callback)).unwrap();
    // 1 float series + _count + _sum + 4 buckets
    assert_eq!(tss.len(), 7);
    assert_eq!((tss[0].name.as_str(), &tss[0].values[..]), ("cpu_usage", &[1.5][..]));
    assert_eq!((tss[1].name.as_str(), &tss[1].values[..]), ("request_duration_seconds_count", &[10.0][..]));
    assert_eq!((tss[2].name.as_str(), &tss[2].values[..]), ("request_duration_seconds_sum", &[25.5][..]));
    for ts in &tss[3..] {
        assert_eq!(ts.name, "request_duration_seconds_bucket");
    }
}

#[test]
fn process_response_with_custom_buckets() {
    let tss = collect(|callback| super::process_response(READ_RESPONSE_NHCB, callback)).unwrap();
    let got: Vec<String> = tss.iter().map(|ts| format!("{ts} {:?} {:?}", ts.timestamps, ts.values)).collect();
    let name = "request_duration_seconds";
    let bucket = |vmrange: &str, n: f64| format!("{name}_bucket{{job=\"bar\",vmrange=\"{vmrange}\"}} [-5] [{n:?}]");
    assert_eq!(
        got,
        [
            format!("{name}{{job=\"bar\"}} [-1, 0] [inf, 0.0]"),
            format!("{name}_count{{job=\"bar\"}} [-5] [15.0]"),
            format!("{name}_sum{{job=\"bar\"}} [-5] [18.4]"),
            bucket("-Inf...5.000e-01", 3.0),
            bucket("5.000e-01...1.250e+00", 5.0),
            bucket("7.000e+09...+Inf", 7.0),
        ]
    );
}

#[test]
fn process_stream_response() {
    let tss = collect(|callback| super::process_stream_response(STREAM_RESPONSE, callback)).unwrap();
    // _count + _sum + 4 buckets + 1 float series + 1 float series from UNKNOWN chunk
    assert_eq!(tss.len(), 8);
    assert_eq!((tss[0].name.as_str(), &tss[0].values[..]), ("request_duration_seconds_count", &[10.0][..]));
    assert_eq!((tss[1].name.as_str(), &tss[1].values[..]), ("request_duration_seconds_sum", &[25.5][..]));
    for ts in &tss[2..6] {
        assert_eq!(ts.name, "request_duration_seconds_bucket");
    }
    assert_eq!((tss[6].name.as_str(), &tss[6].values[..]), ("cpu_usage", &[1.5][..]));
    assert_eq!((tss[7].name.as_str(), &tss[7].values[..]), ("memory_usage", &[1.5][..]));
}

#[test]
fn corrupted_responses_are_errors() {
    for len in 1..STREAM_RESPONSE.len() {
        collect(|callback| super::process_stream_response(&STREAM_RESPONSE[..len], callback)).unwrap_err();
    }
    // The connection was closed after the frame.
    struct CutOff;
    impl Read for CutOff {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::UnexpectedEof.into())
        }
    }
    collect(|callback| super::process_stream_response(STREAM_RESPONSE.chain(CutOff), callback)).unwrap_err();
    let too_big = [0xff, 0xff, 0xff, 0xff, 0x0f, 0, 0, 0, 0];
    let err = collect(|callback| super::process_stream_response(&too_big[..], callback)).unwrap_err();
    assert!(err.to_string().starts_with("chunkedReader: message size exceeded the limit 50000000 bytes"), "{err}");

    let mut data = Vec::new();
    snappy::decode(&mut data, READ_RESPONSE, 0).unwrap();
    for i in 0..data.len() {
        // Neither of them may panic.
        let _ = ReadResponse::unmarshal(&data[..i]);
        for flip in [0x01, 0x07, 0x80, 0xff] {
            let mut data = data.clone();
            data[i] ^= flip;
            let mut compressed = Vec::new();
            snappy::encode(&mut compressed, &data);
            let _ = collect(|callback| super::process_response(&compressed[..], callback));
        }
    }
}

#[test]
fn marshals_requests() {
    let matcher = |name: &str, value: &str| LabelMatcher { name: name.to_owned(), value: value.to_owned() };
    let matchers = [matcher("__name__", ".*"), matcher("job", "")];
    let mut request = ReadRequest {
        start_timestamp_ms: 1000,
        end_timestamp_ms: 1999,
        matchers: &matchers,
        accept_streamed_chunks: true,
    };
    assert_eq!(request.marshal(), include_bytes!("../../testdata/remoteread/read_request_stream.bin"));
    request = ReadRequest { start_timestamp_ms: 0, end_timestamp_ms: -1, matchers: &[], accept_streamed_chunks: false };
    assert_eq!(request.marshal(), include_bytes!("../../testdata/remoteread/read_request_samples.bin"));
}

#[test]
fn appends_the_path() {
    for (addr, want) in [
        ("http://u:p@host:1", "http://u:p@host:1/api/v1/read"),
        ("http://host/prom/", "http://host/prom/api/v1/read"),
        ("http://host/a?b=c", "http://host/a/api/v1/read?b=c"),
    ] {
        assert_eq!(join_path(addr).as_deref(), Some(want));
    }
}
