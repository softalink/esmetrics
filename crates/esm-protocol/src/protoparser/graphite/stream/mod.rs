//! `lib/protoparser/graphite/stream`.
use std::io::Read;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::{Context, Result};
use esm_runtime::flag;
use esm_util::fasttime;

use super::Rows;
use crate::protoparser::protoparserutil::{StreamMetrics, get_uncompressed_reader, run_blocks};
use crate::protoparser::rows::ROWS_POOL;
use crate::writeconcurrencylimiter::Reader as LimitedReader;

flag!(TRIM_TIMESTAMP: Duration, "graphiteTrimTimestamp", Duration::from_secs(1),
    "Trim timestamps for Graphite data to this duration. \
     Minimum practical duration is 1s. Higher duration (i.e. 1m) may be used for reducing disk space usage for timestamp data");

static METRICS: LazyLock<StreamMetrics> = LazyLock::new(|| StreamMetrics::new("graphite"));
inventory::submit! { esm_runtime::metrics::Init(|| { LazyLock::force(&METRICS); }) }

/// Parses one block, fills the missing timestamps and converts them to milliseconds.
fn unmarshal<'a>(rows: &mut Rows<'a>, block: &'a [u8]) {
    rows.unmarshal_graphite(block);
    METRICS.rows_read.add(rows.len() as u64);
    let now = fasttime::unix_timestamp() as i64;
    let trim = TRIM_TIMESTAMP.get().as_millis() as i64;
    rows.for_each_timestamp(|ts| {
        if *ts == 0 || *ts == -1 {
            *ts = now;
        }
        *ts = ts.wrapping_mul(1000);
        if trim > 1000 {
            *ts -= *ts % trim;
        }
    });
}

/// Parses Graphite lines from `r` and calls `callback` with blocks of rows, possibly concurrently.
pub fn parse<F>(r: impl Read, encoding: &str, callback: F) -> Result<()>
where
    F: Fn(&Rows<'_>) -> Result<()> + Send + Sync + 'static,
{
    let r = LimitedReader::new(r)?;
    let reader = get_uncompressed_reader(r, encoding).context("cannot decode graphite data")?;
    let process = move |block: &mut Vec<u8>| {
        let mut rows: Rows = ROWS_POOL.get().recycle();
        unmarshal(&mut rows, block);
        let res = callback(&rows);
        ROWS_POOL.put(rows.recycle());
        res
    };
    run_blocks(reader, 256 * 1024, &METRICS, "graphite plaintext protocol data", Arc::new(process))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protoparser::protoparserutil::StreamContext;
    use crate::protoparser::rows::{OwnedRow, owned_row, owned_rows};

    #[test]
    fn stream_context_read() {
        let f = |s: &str, want: OwnedRow| {
            let mut ctx = StreamContext::new(s.as_bytes(), 256 * 1024, &METRICS, "data");
            assert!(ctx.read(), "expecting successful read");
            let mut rows = Rows::default();
            unmarshal(&mut rows, &ctx.req_buf);
            assert_eq!(owned_rows(&rows), [want]);
        };
        // Full line without tags
        f("aaa 1123 345", owned_row("aaa", &[], 1123.0, 345_000));
        // Full line with tags
        f("aaa;x=y 1123 345", owned_row("aaa", &[("x", "y")], 1123.0, 345_000));
        // missing timestamp, and a -1 timestamp.
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/610
        let now = || fasttime::unix_timestamp() as i64 * 1000;
        f("aaa 1123", owned_row("aaa", &[], 1123.0, now()));
        f("aaa 1123 -1", owned_row("aaa", &[], 1123.0, now()));
    }
}
