//! `lib/protoparser/datadogv2/stream`.
use std::io::Read;

use anyhow::{Context, Result};

use super::{Request, Series};
use crate::protoparser::datadogutil::{self, SANITIZE_METRIC_NAME, sanitize_name_bytes};

datadogutil::datadog_stream!("datadogv2");

/// Parses the request body of the given `Content-Type` and calls `callback` with its series.
pub fn parse(
    r: impl Read,
    encoding: &str,
    content_type: &str,
    callback: impl FnOnce(&[Series]) -> Result<()>,
) -> Result<()> {
    read(r, encoding, |data| {
        let req = match content_type {
            "application/x-protobuf" => Request::unmarshal_protobuf(data),
            _ => Request::unmarshal_json(data),
        };
        let mut req = req.map_err(|e| {
            UNMARSHAL_ERRORS.inc();
            e.context(format!("cannot unmarshal DataDog {content_type} request with size {} bytes", data.len()))
        })?;
        let mut rows = 0;
        for s in &mut req.series {
            rows += s.points.len();
            if *SANITIZE_METRIC_NAME.get() {
                s.metric = sanitize_name_bytes(&s.metric);
            }
        }
        METRICS.rows_read.add(rows as u64);
        callback(&req.series).context("error when processing imported data")
    })
}
