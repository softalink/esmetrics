use super::*;
use crate::promutil::Labels;
use crate::protoparser::opentelemetry::stream::parse_stream;

// Both files are extracted from `lib/protoparser/opentelemetry/firehose/parser_test.go`.
const REQUEST: &str = include_str!("testdata_request.json");
const EXPECTED: &str = include_str!("testdata_expected.txt");

#[test]
fn test_process_request_body() {
    let mut calls = 0;
    parse_stream(REQUEST.as_bytes(), "", Some(process_request_body), |wr| {
        calls += 1;
        let mut got = String::new();
        for ts in wr.timeseries() {
            let labels = Labels { labels: ts.labels.to_vec() };
            for s in ts.samples {
                got.push_str(&format!("{labels} {} {}\n", esm_runtime::gofmt::format_g(s.value), s.timestamp));
            }
        }
        assert_eq!(got, EXPECTED);
        Ok(())
    })
    .unwrap();
    assert_eq!(calls, 1);
}

/// `gA==` is a single 0x80 byte, an incomplete varint which once caused an infinite loop.
#[test]
fn process_request_body_incomplete_varint() {
    let data = br#"{"records":[{"data":"gA=="}]}"#;
    // An infinite loop must fail the test instead of hanging it.
    let res = esm_testutil::with_go_timeout(std::time::Duration::from_secs(5), || process_request_body(data));
    assert!(res.is_err(), "expected error for incomplete varint input");
}
