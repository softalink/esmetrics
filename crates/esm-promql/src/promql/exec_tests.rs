//! The tests of `exec_test.go`. The tables are in `testdata/exec_tests.jsonl.zst`, extracted
//! from Go by `testdata/exec_dump_gen.go.txt`.

use std::sync::Arc;

use esm_runtime::querytracer::Tracer;
use serde_json::Value;

use super::*;
use crate::product::QueryTenants;
use crate::promql::test_storage::NoStorage;

/// Returns the rows of `kind`, checking that none of the Go calls was lost.
fn rows(kind: &str, test: &str) -> Vec<Value> {
    let data = include_bytes!("../../testdata/exec_tests.jsonl.zst");
    let mut text = Vec::new();
    esm_encoding::zstd::decompress(&mut text, data).expect("cannot decompress the test data");
    let mut lines = text.split(|&c| c == b'\n').filter(|l| !l.is_empty());
    let header: Value = serde_json::from_slice(lines.next().unwrap()).unwrap();
    let rows: Vec<Value> =
        lines.map(|l| serde_json::from_slice::<Value>(l).unwrap()).filter(|row| row["kind"] == kind).collect();
    assert_eq!(header["static"][test].as_u64(), Some(rows.len() as u64), "lost rows of {test}");
    rows
}

fn text<'a>(row: &'a Value, key: &str) -> &'a str {
    row[key].as_str().unwrap()
}

fn test_config(start: i64, end: i64, step: i64) -> EvalConfig {
    EvalConfig {
        start,
        end,
        step,
        max_points_per_series: 10_000,
        max_series: 1000,
        round_digits: 100,
        storage: Some(Arc::new(NoStorage)),
        ..EvalConfig::new(QueryTenants::for_tests())
    }
}

/// `testRowsEqual` and `testMetricNamesEqual`.
fn check_results(result: &[Timeseries], expected: &[Value]) -> Result<(), String> {
    if result.len() != expected.len() {
        return Err(format!("unexpected timeseries count; got {}; want {}", result.len(), expected.len()));
    }
    for (i, (ts, want)) in result.iter().zip(expected).enumerate() {
        let tags: Vec<(&[u8], &[u8])> =
            ts.metric_name.tags.iter().map(|t| (t.key.as_slice(), t.value.as_slice())).collect();
        let want_tags: Vec<(&[u8], &[u8])> = want["tags"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| (t[0].as_str().unwrap().as_bytes(), t[1].as_str().unwrap().as_bytes()))
            .collect();
        if ts.metric_name.metric_group != text(want, "group").as_bytes() || tags != want_tags {
            return Err(format!("unexpected name at #{i}; got {}; want {want}", ts.metric_name));
        }
        let want_timestamps: Vec<i64> =
            want["timestamps"].as_array().unwrap().iter().map(|t| t.as_i64().unwrap()).collect();
        let want_values: Vec<f64> = want["values"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| f64::from_bits(u64::from_str_radix(v.as_str().unwrap(), 16).unwrap()))
            .collect();
        let equal = *ts.timestamps == *want_timestamps
            && ts.values.len() == want_values.len()
            && ts.values.iter().zip(&want_values).all(|(&v, &e)| {
                if v.is_nan() || e.is_nan() {
                    v.is_nan() && e.is_nan()
                } else {
                    // Reduced precision, as in Go.
                    v == e || (v - e).abs() / e.abs() <= 1e-13
                }
            });
        if !equal {
            return Err(format!(
                "unexpected rows at #{i}; got {:?} at {:?}; want {want_values:?} at {want_timestamps:?}",
                ts.values, ts.timestamps
            ));
        }
    }
    Ok(())
}

/// The offset of the local time zone at the given time, which the system knows independently of
/// the code under test.
#[cfg(windows)]
fn local_offset_secs(unix_secs: i64) -> f64 {
    let script =
        format!("[TimeZoneInfo]::Local.GetUtcOffset([DateTimeOffset]::FromUnixTimeSeconds({unix_secs})).TotalSeconds");
    let out = std::process::Command::new("powershell").args(["-NoProfile", &script]).output().unwrap();
    String::from_utf8(out.stdout).unwrap().trim().parse().unwrap()
}

/// The same with `date`.
#[cfg(unix)]
fn local_offset_secs(unix_secs: i64) -> f64 {
    let out = std::process::Command::new("date")
        .args(["-d", &format!("@{unix_secs}"), "+%z"])
        .output()
        .expect("cannot run date");
    let zone = String::from_utf8(out.stdout).unwrap();
    let hhmm: i64 = zone.trim()[1..].parse().unwrap();
    let secs = hhmm / 100 * 3600 + hhmm % 100 * 60;
    (if zone.starts_with('-') { -secs } else { secs }) as f64
}

/// The expectation of `timezone_offset("Local")` depends on the machine, not on Go.
fn localize(row: &mut Value) {
    let offset = format!("{:x}", local_offset_secs(1000).to_bits());
    for value in row["results"][0]["values"].as_array_mut().unwrap() {
        *value = Value::String(offset.clone());
    }
}

#[test]
fn exec_success() {
    let qt = Tracer::new(false, format_args!(""));
    let mut failures = Vec::new();
    let mut localized = 0;
    for mut row in rows("success", "TestExecSuccess") {
        if text(&row, "name") == "TestExecSuccess/timezone_offset(Local)" {
            localize(&mut row);
            localized += 1;
        }
        let q = text(&row, "q");
        let ec = test_config(1_000_000, 2_000_000, 200_000);
        let parsed = parse_promql_with_cache(q).unwrap_or_else(|err| panic!("cannot parse {q}: {err}"));
        let original = parsed.to_string();
        for _ in 0..5 {
            let rv = exec(&qt, &ec, q, false)
                .map_err(|err| format!("unexpected error: {err:#}"))
                .and_then(|rv| check_results(&rv, row["results"].as_array().unwrap()));
            if let Err(err) = rv {
                failures.push(format!("{}: {q}: {err}", text(&row, "name")));
                break;
            }
        }
        assert_eq!(parsed.to_string(), original, "exec modified the parsed expression of {q}");
    }
    assert_eq!(localized, 1, "the test depending on the local time zone wasn't found");
    assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn exec_error() {
    let qt = Tracer::new(false, format_args!(""));
    for row in rows("error", "TestExecError") {
        let q = text(&row, "q");
        let ec = test_config(1000, 2000, 100);
        for _ in 0..4 {
            assert!(exec(&qt, &ec, q, false).is_err(), "expecting non-nil error on {q:?}");
            assert!(exec(&qt, &ec, q, true).is_err(), "expecting non-nil error on {q:?}");
        }
    }
}

#[test]
fn metricsql_is_likely_invalid_false() {
    for row in rows("valid", "TestMetricsqlIsLikelyInvalid_False") {
        let q = text(&row, "q");
        let e = parse_promql_with_cache(q).unwrap_or_else(|err| panic!("cannot parse {q}: {err}"));
        assert!(!is_likely_invalid(&e), "{q}");
    }
}

#[test]
fn metricsql_is_likely_invalid_true() {
    for row in rows("invalid", "TestMetricsqlIsLikelyInvalid_True") {
        let q = text(&row, "q");
        let e = parse_promql_with_cache(q).unwrap_or_else(|err| panic!("cannot parse {q}: {err}"));
        assert!(is_likely_invalid(&e), "{q}");
    }
}
