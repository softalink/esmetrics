use parking_lot::Mutex;

use super::*;
use crate::protoparser::influx::Row;

type OwnedRow = (String, Vec<(String, String)>, Vec<(String, f64)>, i64);

fn s(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn owned(r: Row) -> OwnedRow {
    (
        s(r.measurement),
        r.tags.iter().map(|t| (s(t.key), s(t.value))).collect(),
        r.fields.iter().map(|f| (s(f.key), f.value)).collect(),
        r.timestamp,
    )
}

#[test]
fn detect_timestamp() {
    let ts_default = 123;
    let f = |ts: i64, want: i64| assert_eq!(super::detect_timestamp(ts, ts_default), want, "{ts}");
    f(0, ts_default);
    f(1, 1_000);
    f(10_000_000, 10_000_000_000);
    f(100_000_000, 100_000_000_000);
    f(1_000_000_000, 1_000_000_000_000);
    f(10_000_000_000, 10_000_000_000_000);
    f(100_000_000_000, 100_000_000_000);
    f(1_000_000_000_000, 1_000_000_000_000);
    f(10_000_000_000_000, 10_000_000_000_000);
    f(100_000_000_000_000, 100_000_000_000);
    f(1_000_000_000_000_000, 1_000_000_000_000);
    f(10_000_000_000_000_000, 10_000_000_000_000);
    f(100_000_000_000_000_000, 100_000_000_000);
    f(1_000_000_000_000_000_000, 1_000_000_000_000);
}

#[test]
fn parse_stream() {
    let f = |data: &'static str, want: &[OwnedRow], is_stream_mode: bool, bad_data: bool| {
        let rows = Arc::new(Mutex::new(Vec::new()));
        let dst = Arc::clone(&rows);
        let res = parse(data.as_bytes(), "", is_stream_mode, "ns", "test", move |_, rs| {
            dst.lock().extend(rs.iter().map(owned));
            Ok(())
        });
        if bad_data && !is_stream_mode {
            assert!(res.is_err(), "expected error on bad data in batch mode");
        }
        let mut rows = rows.lock().clone();
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(rows, want);
    };
    let row = |m: &str, location: &str, v: f64| -> OwnedRow {
        (m.into(), vec![("location".into(), location.into())], vec![("temperature".into(), v)], 1_727_879_909_390)
    };
    let good_data = "foo1,location=us-midwest1 temperature=81 1727879909390000000
foo2,location=us-midwest2 temperature=82 1727879909390000000
foo3,location=us-midwest3 temperature=83 1727879909390000000";
    let good = [row("foo1", "us-midwest1", 81.0), row("foo2", "us-midwest2", 82.0), row("foo3", "us-midwest3", 83.0)];
    // batch mode
    f(good_data, &good, false, false);
    // stream mode
    f(good_data, &good, true, false);

    let bad_data = "foo1,location=us-midwest1 temperature=81 1727879909390000000
foo2, ,location=us-midwest2 temperature=82 1727879909390000000
foo3,location=us-midwest3 temperature=83 1727879909390000000";
    // batch mode with errors
    f(bad_data, &[], false, true);
    // stream mode with errors
    f(bad_data, &[good[0].clone(), good[2].clone()], true, false);
}

#[test]
fn batch_errors_are_worded_as_gos() {
    let err = parse(&b"bad"[..], "", false, "", "", |_, _| Ok(())).unwrap_err();
    assert_eq!(
        format!("{err:#}"),
        "cannot process influx line protocol data: incorrect influx line \"bad\": cannot find Whitespace I in \"bad\"; \
         see https://docs.victoriametrics.com/victoriametrics/integrations/influxdb/"
    );
    let busy = || esm_util::httperror::ErrorWithStatusCode { err: anyhow::anyhow!("busy"), status_code: 503 };
    let err = parse(&b"a b=1"[..], "", false, "", "", move |_, _| Err(busy().into())).unwrap_err();
    let status = err.downcast_ref::<esm_util::httperror::ErrorWithStatusCode>().map(|e| e.status_code);
    assert_eq!(status, Some(503), "{err:#}");
}
