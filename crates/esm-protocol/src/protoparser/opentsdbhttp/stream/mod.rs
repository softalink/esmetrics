//! `lib/protoparser/opentsdbhttp/stream`.
use std::io::Read;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::{Context, Result};
use esm_runtime::flag;
use esm_runtime::flagutil::Bytes;
use esm_runtime::metrics::{Counter, get_or_create_counter};
use esm_util::fasttime;

use super::Rows;
use crate::fastjson::Value;
use crate::protoparser::protoparserutil::{StreamMetrics, read_uncompressed_data};
use crate::protoparser::rows::adjust_opentsdb_timestamps;

flag!(MAX_INSERT_REQUEST_SIZE: Bytes, "opentsdbhttp.maxInsertRequestSize", Bytes::new(32 * 1024 * 1024),
    "The maximum size of OpenTSDB HTTP put request");
flag!(TRIM_TIMESTAMP: Duration, "opentsdbhttpTrimTimestamp", Duration::from_millis(1),
    "Trim timestamps for OpenTSDB HTTP data to this duration. \
     Minimum practical duration is 1ms. Higher duration (i.e. 1s) may be used for reducing disk space usage for timestamp data");

static METRICS: LazyLock<StreamMetrics> = LazyLock::new(|| StreamMetrics::new("opentsdbhttp"));
static UNMARSHAL_ERRORS: LazyLock<Arc<Counter>> =
    LazyLock::new(|| get_or_create_counter("vm_protoparser_unmarshal_errors_total{type=\"opentsdbhttp\"}"));
inventory::submit! {
    esm_runtime::metrics::Init(|| {
        LazyLock::force(&METRICS);
        LazyLock::force(&UNMARSHAL_ERRORS);
    })
}

/// Parses the body of a request with the given `Content-Encoding` and calls `callback` with the rows.
pub fn parse(body: impl Read, encoding: &str, callback: impl FnOnce(&Rows<'_>) -> Result<()>) -> Result<()> {
    METRICS.read_calls.inc();
    let max = MAX_INSERT_REQUEST_SIZE.get();
    read_uncompressed_data(body, encoding, max, MAX_INSERT_REQUEST_SIZE.name, |data| parse_data(data, callback))
        .map_err(|e| {
            METRICS.read_errors.inc();
            e.context("cannot decode opentsdb data")
        })
}

fn parse_data(data: &[u8], callback: impl FnOnce(&Rows<'_>) -> Result<()>) -> Result<()> {
    let v = Value::parse(data).map_err(|e| {
        UNMARSHAL_ERRORS.inc();
        e.context("cannot parse HTTP OpenTSDB json")
    })?;
    let mut rows = Rows::default();
    rows.unmarshal_opentsdbhttp(&v);
    METRICS.rows_read.add(rows.len() as u64);
    let now = fasttime::unix_timestamp() as i64;
    adjust_opentsdb_timestamps(&mut rows, now, TRIM_TIMESTAMP.get().as_millis() as i64, 1);
    callback(&rows).context("error when processing imported data")
}
