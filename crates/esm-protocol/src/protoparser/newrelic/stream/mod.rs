//! `lib/protoparser/newrelic/stream`.
use std::io::Read;
use std::sync::{Arc, LazyLock};

use anyhow::{Context, Result};
use esm_runtime::flag;
use esm_runtime::flagutil::Bytes;
use esm_runtime::metrics::{Counter, get_or_create_counter};
use esm_util::fasttime;

use super::{Row, unmarshal_rows};
use crate::protoparser::protoparserutil::read_uncompressed_data;

flag!(MAX_INSERT_REQUEST_SIZE: Bytes, "newrelic.maxInsertRequestSize", Bytes::new(64 * 1024 * 1024),
    "The maximum size in bytes of a single NewRelic request to /newrelic/infra/v2/metrics/events/bulk");

/// Unlike the other protocols, Go has no rows counter here.
struct Metrics {
    read_calls: Arc<Counter>,
    read_errors: Arc<Counter>,
    unmarshal_errors: Arc<Counter>,
}

static METRICS: LazyLock<Metrics> = LazyLock::new(|| {
    let c = |name: &str| get_or_create_counter(&format!("vm_protoparser_{name}_total{{type=\"newrelic\"}}"));
    Metrics { read_calls: c("read_calls"), read_errors: c("read_errors"), unmarshal_errors: c("unmarshal_errors") }
});
inventory::submit! { esm_runtime::metrics::Init(|| { LazyLock::force(&METRICS); }) }

/// Parses the request body and calls `callback` with its rows.
pub fn parse(r: impl Read, encoding: &str, callback: impl FnOnce(&[Row]) -> Result<()>) -> Result<()> {
    METRICS.read_calls.inc();
    let max = MAX_INSERT_REQUEST_SIZE.get();
    read_uncompressed_data(r, encoding, max, MAX_INSERT_REQUEST_SIZE.name, |data| {
        let mut rows = unmarshal_rows(data).map_err(|e| {
            METRICS.unmarshal_errors.inc();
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
