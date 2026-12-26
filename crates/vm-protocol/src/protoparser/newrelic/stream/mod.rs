//! `lib/protoparser/newrelic/stream`.
use std::io::Read;
use std::sync::{Arc, LazyLock};

use anyhow::{Context, Result};
use vm_runtime::flag;
use vm_runtime::flagutil::Bytes;
use vm_runtime::metrics::{Counter, get_or_create_counter};
use vm_util::fasttime;

use super::{Row, unmarshal_rows};
use crate::protoparser::protoparserutil::{StreamMetrics, read_uncompressed_data};

flag!(MAX_INSERT_REQUEST_SIZE: Bytes, "newrelic.maxInsertRequestSize", Bytes::new(64 * 1024 * 1024),
    "The maximum size in bytes of a single NewRelic request to /newrelic/infra/v2/metrics/events/bulk");

static METRICS: LazyLock<StreamMetrics> = LazyLock::new(|| StreamMetrics::new("newrelic"));
static UNMARSHAL_ERRORS: LazyLock<Arc<Counter>> =
    LazyLock::new(|| get_or_create_counter("vm_protoparser_unmarshal_errors_total{type=\"newrelic\"}"));
inventory::submit! {
    vm_runtime::metrics::Init(|| {
        LazyLock::force(&METRICS);
        LazyLock::force(&UNMARSHAL_ERRORS);
    })
}

/// Parses the request body and calls `callback` with its rows.
pub fn parse(r: impl Read, encoding: &str, callback: impl FnOnce(&[Row]) -> Result<()>) -> Result<()> {
    METRICS.read_calls.inc();
    let max = MAX_INSERT_REQUEST_SIZE.get();
    read_uncompressed_data(r, encoding, max, MAX_INSERT_REQUEST_SIZE.name, |data| {
        let mut rows = unmarshal_rows(data).map_err(|e| {
            UNMARSHAL_ERRORS.inc();
            e.context("cannot unmarshal NewRelic request")
        })?;
        let now = fasttime::unix_timestamp() as i64 * 1000;
        for r in &mut rows {
            if r.timestamp == 0 {
                r.timestamp = now;
            }
        }
        callback(&rows).context("error when processing imported data")
    })
    .map_err(|e| {
        METRICS.read_errors.inc();
        e.context("cannot decode NewRelic data")
    })
}

#[cfg(test)]
mod tests;
