//! `lib/protoparser/influx/stream`: parsing of request bodies and streams.
use std::io::Read;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::{Result, anyhow};
use esm_runtime::flagutil::Bytes;
use esm_runtime::{clock, flag, panicf};
use esm_util::httperror::ErrorWithStatusCode;

use super::Rows;
use crate::protoparser::protoparserutil::{
    Recycle, StreamMetrics, VecPool, get_uncompressed_reader, read_uncompressed_data, run_blocks,
};
use crate::writeconcurrencylimiter::Reader as LimitedReader;

flag!(MAX_LINE_SIZE: Bytes, "influx.maxLineSize", Bytes::new(256 * 1024),
    "The maximum size in bytes for a single InfluxDB line during parsing. Applicable for stream mode only. \
     See https://docs.victoriametrics.com/victoriametrics/integrations/influxdb/");
flag!(MAX_REQUEST_SIZE: Bytes, "influx.maxRequestSize", Bytes::new(64 * 1024 * 1024),
    "The maximum size in bytes of a single InfluxDB request. Applicable for batch mode only. \
     See https://docs.victoriametrics.com/victoriametrics/integrations/influxdb/");
flag!(TRIM_TIMESTAMP: Duration, "influxTrimTimestamp", Duration::from_millis(1),
    "Trim timestamps for InfluxDB line protocol data to this duration. \
     Minimum practical duration is 1ms. Higher duration (i.e. 1s) may be used for reducing disk space usage for timestamp data");
flag!(FORCE_STREAM_MODE: bool, "influx.forceStreamMode", false,
    "Force stream mode parsing for ingested data. \
     See https://docs.victoriametrics.com/victoriametrics/integrations/influxdb/");

static METRICS: LazyLock<StreamMetrics> = LazyLock::new(|| StreamMetrics::new("influx"));
inventory::submit! { esm_runtime::metrics::Init(|| { LazyLock::force(&METRICS); }) }

/// The reusable arrays of one parser.
#[derive(Default)]
struct Ctx {
    rows: Rows<'static>,
    scratch: Vec<u8>,
}

impl Recycle for Ctx {
    fn recycle(&mut self) -> bool {
        Recycle::recycle(&mut self.scratch)
    }
}

static CONTEXTS: VecPool<Ctx> = VecPool::new();

const DOCS: &str = "see https://docs.victoriametrics.com/victoriametrics/integrations/influxdb/";

/// Parses `r` and calls `callback` with `db` and the parsed rows.
///
/// In batch mode the whole request is parsed first and any invalid line rejects it. In stream
/// mode invalid lines are skipped, and the callback may be called concurrently.
pub fn parse<F>(
    r: impl Read,
    encoding: &str,
    is_stream_mode: bool,
    precision: &str,
    db: &str,
    callback: F,
) -> Result<()>
where
    F: Fn(&str, &Rows<'_>) -> Result<()> + Send + Sync + 'static,
{
    let ts_multiplier = timestamp_multiplier(precision);

    if *FORCE_STREAM_MODE.get() || is_stream_mode {
        let r = LimitedReader::new(r)?;
        let reader =
            get_uncompressed_reader(r, encoding).map_err(|e| annotate(e, "cannot decode influx line protocol data"))?;
        let db = db.to_owned();
        return run_blocks(
            reader,
            usize::try_from(MAX_LINE_SIZE.get().n).unwrap_or(0),
            &METRICS,
            "influx line protocol data",
            Arc::new(move |block: &mut Vec<u8>| {
                match with_rows(block, ts_multiplier, true, |rows| callback(&db, rows)) {
                    Ok(res) => res,
                    Err(e) => panicf!("BUG: unexpected non-nil error when rows must be ignored: {:#}", e),
                }
            }),
        );
    }

    // Process the whole request in one go.
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/7090
    METRICS.read_calls.inc();
    let max_size = MAX_REQUEST_SIZE.get();
    read_uncompressed_data(r, encoding, max_size, MAX_REQUEST_SIZE.name, |data| {
        with_rows(data, ts_multiplier, false, |rows| callback(db, rows))?
    })
    .map_err(|e| {
        METRICS.read_errors.inc();
        annotate(e, "cannot process influx line protocol data")
    })
}

/// Go's `"<what>: %w; see <docs>"`, keeping the status code of `e`.
fn annotate(e: anyhow::Error, what: &str) -> anyhow::Error {
    let status = e.downcast_ref::<ErrorWithStatusCode>().map(|e| e.status_code).or_else(|| {
        // The limiter's error also comes through `Read`.
        let io = e.chain().find_map(|e| e.downcast_ref::<std::io::Error>())?;
        io.get_ref()?.downcast_ref::<ErrorWithStatusCode>().map(|e| e.status_code)
    });
    let err = anyhow!("{what}: {e:#}; {DOCS}");
    match status {
        Some(status_code) => ErrorWithStatusCode { err, status_code }.into(),
        None => err,
    }
}

/// Parses `data` with pooled arrays and passes the rows to `f`. The outer error is a parse error.
fn with_rows<T>(
    data: &[u8],
    ts_multiplier: i64,
    skip_invalid_lines: bool,
    f: impl FnOnce(&Rows<'_>) -> T,
) -> Result<T> {
    let Ctx { rows, mut scratch } = CONTEXTS.get();
    let (res, rows) = {
        let mut rows: Rows<'_> = rows.recycle();
        let res = unmarshal(&mut rows, data, &mut scratch, ts_multiplier, skip_invalid_lines).map(|()| f(&rows));
        (res, rows.recycle())
    };
    CONTEXTS.put(Ctx { rows, scratch });
    res
}

fn timestamp_multiplier(precision: &str) -> i64 {
    match precision {
        "ns" => 1_000_000,
        "u" | "us" | "µ" => 1_000,
        "ms" => 1,
        "s" => -1_000,
        "m" => -1_000 * 60,
        "h" => -1_000 * 3600,
        _ => 0,
    }
}

fn detect_timestamp(ts: i64, current_ts: i64) -> i64 {
    match ts {
        0 => current_ts,
        // nanoseconds
        t if t >= 100_000_000_000_000_000 => t / 1_000_000,
        // microseconds
        t if t >= 100_000_000_000_000 => t / 1_000,
        // milliseconds
        t if t >= 100_000_000_000 => t,
        // seconds
        t => t.wrapping_mul(1_000),
    }
}

fn unmarshal<'a>(
    rows: &mut Rows<'a>,
    data: &'a [u8],
    scratch: &'a mut Vec<u8>,
    ts_multiplier: i64,
    skip_invalid_lines: bool,
) -> Result<()> {
    rows.unmarshal(data, scratch, skip_invalid_lines)?;
    METRICS.rows_read.add(rows.len() as u64);

    let mut current_ts = clock::now_nanos() / 1_000_000;
    if ts_multiplier == 0 {
        // The default precision is 'ns', but in practice it depends on the number of digits.
        rows.for_each_timestamp(|ts| *ts = detect_timestamp(*ts, current_ts));
    } else if ts_multiplier >= 1 {
        rows.for_each_timestamp(|ts| *ts = if *ts == 0 { current_ts } else { *ts / ts_multiplier });
    } else {
        let m = -ts_multiplier;
        current_ts -= current_ts % m;
        rows.for_each_timestamp(|ts| *ts = if *ts == 0 { current_ts } else { ts.wrapping_mul(m) });
    }

    let ts_trim = TRIM_TIMESTAMP.get().as_millis() as i64;
    if ts_trim > 1 {
        rows.for_each_timestamp(|ts| *ts -= *ts % ts_trim);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
