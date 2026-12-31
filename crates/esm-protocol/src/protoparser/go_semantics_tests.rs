//! Behaviour of Go that Rust doesn't share; the expectations are the output of Go probes.
use parking_lot::Mutex;
use std::sync::Arc;

use super::opentelemetry::firehose;
use super::{datadogv1, gotime, graphite, newrelic, opentsdb, opentsdbhttp, prometheus, vmimport};

/// `int64(f)` on amd64 for NaN and values out of range.
const MIN: i64 = i64::MIN;

#[test]
fn float_timestamps_convert_as_on_amd64() {
    for ts in ["nan", "1e300", "-1e300", "inf"] {
        let line = format!("foo 1 {ts}");
        let mut rows = graphite::Rows::default();
        rows.unmarshal_graphite(line.as_bytes());
        assert_eq!(rows.iter().next().unwrap().timestamp, MIN, "graphite {ts}");

        let mut scratch = Vec::new();
        let mut rows = prometheus::Rows::default();
        rows.unmarshal_with_err_logger(line.as_bytes(), &mut scratch, None);
        assert_eq!(rows.iter().next().unwrap().timestamp, MIN, "prometheus {ts}");

        let line = format!("put foo {ts} 1 a=b");
        let mut rows = opentsdb::Rows::default();
        rows.unmarshal_opentsdb(line.as_bytes());
        assert_eq!(rows.iter().next().unwrap().timestamp, MIN, "opentsdb {ts}");

        let body = format!(r#"[{{"Events":[{{"eventType":"SystemSample","timestamp":{ts},"cpu":1}}]}}]"#);
        let rows = newrelic::unmarshal_rows(body.as_bytes()).unwrap();
        // Go compares before scaling, so `-1e300` counts as seconds too and stays out of range.
        assert_eq!(rows[0].timestamp, MIN, "newrelic {ts}");
    }
    assert_eq!(datadogv1::Point(1e300, 1.0).timestamp(), MIN);
}

#[test]
fn streams_scale_out_of_range_timestamps_with_wrapping() {
    // `math.MinInt64 * 1000` wraps to 0 in Go, after the check for a missing timestamp.
    let got = Arc::new(Mutex::new(Vec::new()));
    let dst = Arc::clone(&got);
    graphite::stream::parse(&b"foo 1 nan\n"[..], "", move |rows| {
        dst.lock().extend(rows.iter().map(|r| r.timestamp));
        Ok(())
    })
    .unwrap();
    let dst = Arc::clone(&got);
    opentsdb::stream::parse(&b"put foo nan 1 a=b\n"[..], move |rows| {
        dst.lock().extend(rows.iter().map(|r| r.timestamp));
        Ok(())
    })
    .unwrap();
    let body = br#"{"metric":"foo","timestamp":nan,"value":1,"tags":{"a":"b"}}"#;
    opentsdbhttp::stream::parse(&body[..], "", |rows| {
        got.lock().extend(rows.iter().map(|r| r.timestamp));
        Ok(())
    })
    .unwrap();
    assert_eq!(*got.lock(), [0, 0, 0]);
}

#[test]
fn custom_time_layouts() {
    for (layout, value, want) in [
        ("2006-002", "2024-061", Some(1_709_251_200_000)),
        ("2006-002", "2023-061", Some(1_677_715_200_000)),
        ("2006-002", "2024-060", Some(1_709_164_800_000)),
        ("2006-002", "2024-366", Some(1_735_603_200_000)),
        ("2006-002", "2023-366", None),
        ("2006-002", "2024-000", None),
        ("2006-002", "2024-61", None),
        ("2006-__2", "2024- 61", Some(1_709_251_200_000)),
        ("2006-__2", "2024-  1", Some(1_704_067_200_000)),
        ("2006-__2", "2024-061", Some(1_709_251_200_000)),
        ("2006-__2", "2024-7", Some(1_704_585_600_000)),
        ("2006-01-002", "2024-03-061", Some(1_709_251_200_000)),
        ("2006-01-002", "2024-04-061", None),
        ("2006-002-02", "2024-061-01", Some(1_709_251_200_000)),
        ("2006-002-02", "2024-061-02", None),
        ("2006-01-02 __2", "2024-03-01 061", Some(1_709_251_200_000)),
        ("02/01/2006 03:04 PM", "05/02/2024 07:15 pm", None),
        ("02/01/2006 03:04 PM", "05/02/2024 07:15 PM", Some(1_707_160_500_000)),
        ("02/01/2006 03:04 pm", "05/02/2024 07:15 pm", Some(1_707_160_500_000)),
        ("02/01/2006 03:04 pm", "05/02/2024 07:15 PM", None),
        ("02/01/2006 03:04 PM", "05/02/2024 12:15 AM", Some(1_707_092_100_000)),
        ("03:04 PM", "13:15 PM", None),
        // A fraction element later in the layout takes the one after the seconds.
        ("/05-.999", "/09.5-.5", None),
        // `UTC` and `Z` win over a numeric offset.
        ("MST-07", "UTC+07", Some(-6_826_986_978_871)),
        ("-07Z0700", "+07Z", Some(-6_826_986_978_871)),
        // A space in the layout matches any run of spaces, including none at the end.
        ("055 ", "366", Some(-6_826_986_972_871)),
        // Both of AM and PM count, and PM wins.
        ("PMPM", "PMAM", Some(-6_826_943_778_871)),
        // `Jan` and `Mon` followed by a lower case letter are literal text.
        ("Janx", "febx", None),
        ("MSTT", "UTCT", Some(-6_826_986_978_871)),
        // Every element is range checked, even if a later one overrides it.
        ("2006 11", "2024 312", None),
        ("2006 04 04", "2024 99 05", None),
        // Fractions are elements of their own, not only after the seconds.
        ("2006.999", "2024.5", Some(1_704_067_200_500)),
        ("2006.999", "2024", Some(1_704_067_200_000)),
        ("2006,000", "2024.500", Some(1_704_067_200_500)),
        ("2006.000", "2024.5", None),
        ("2006.000", "2024", None),
        ("2006 05.000", "2024 09.5", None),
        ("_2006", "_2024", Some(1_704_067_200_000)),
        ("Jan _2 2006", "FEB  5 2024", Some(1_707_091_200_000)),
    ] {
        assert_eq!(gotime::parse_millis(layout, value).ok(), want, "{layout:?} {value:?}");
    }
}

#[test]
fn times_outside_the_unix_nano_range_wrap() {
    // Go computes `t.UnixNano() / 1e6`, which overflows for year 0.
    assert_eq!(gotime::parse_millis("5", "9").ok(), Some(-6_826_986_969_871));
    assert_eq!(gotime::parse_millis("-", "-").ok(), Some(-6_826_986_978_871));
}

#[test]
fn surrogate_escapes_are_kept_as_fastjson_keeps_them() {
    for (escaped, want) in [
        (r"\ud800b", r"\ud800b"),
        (r"\udc00", r"\udc00"),
        (r"\ud800\u12", r"\ud800\u12"),
        (r"\ud800\u0041", "\u{FFFD}"),
        (r"\ud83d\ude00", "\u{1F600}"),
        (r"\u+123", r"\u+123"),
    ] {
        let line = format!(r#"{{"metric":{{"a":"{escaped}"}},"values":[1],"timestamps":[1]}}"#);
        let mut rows = vmimport::Rows::default();
        rows.unmarshal(line.as_bytes());
        let value = rows.iter().next().unwrap().tags[0].value.clone();
        assert_eq!(String::from_utf8_lossy(&value), want, "{escaped}");
    }
}

#[test]
fn firehose_base64_may_have_trailing_bits() {
    let body = br#"{"records":[{"data":"A2NkZD=="}]}"#;
    assert_eq!(firehose::process_request_body(body).unwrap(), b"cdd");
}
