//! Behaviour of Go that Rust doesn't share; the expectations are the output of Go probes.
use parking_lot::Mutex;
use std::sync::Arc;

use super::{datadogv1, gotime, graphite, newrelic, opentsdb, opentsdbhttp, prometheus};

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
        ("_2006", "_2024", Some(1_704_067_200_000)),
        ("Jan _2 2006", "FEB  5 2024", Some(1_707_091_200_000)),
    ] {
        assert_eq!(gotime::parse_millis(layout, value).ok(), want, "{layout:?} {value:?}");
    }
}
