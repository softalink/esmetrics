//! `lib/protoparser/datadogv1/stream`.
use std::io::Read;

use anyhow::{Context, Result};

use super::{Request, Series};
use crate::protoparser::datadogutil::{self, SANITIZE_METRIC_NAME, sanitize_name};

datadogutil::datadog_stream!("datadogv1");

/// Parses the request body and calls `callback` with its series.
pub fn parse(r: impl Read, encoding: &str, callback: impl FnOnce(&[Series]) -> Result<()>) -> Result<()> {
    read(r, encoding, |data| {
        let mut req = Request::unmarshal(data).map_err(|e| {
            UNMARSHAL_ERRORS.inc();
            e.context(format!("cannot unmarshal DataDog POST request with size {} bytes", data.len()))
        })?;
        let mut rows = 0;
        for s in &mut req.series {
            rows += s.points.len();
            if *SANITIZE_METRIC_NAME.get() {
                s.metric = sanitize_name(&s.metric);
            }
        }
        METRICS.rows_read.add(rows as u64);
        callback(&req.series).context("error when processing imported data")
    })
}
