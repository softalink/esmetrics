//! `lib/protoparser/datadogsketches/stream`.
use std::io::Read;

use anyhow::{Context, Result};

use super::{Sketch, SketchPayload};
use crate::protoparser::datadogutil::{self, SANITIZE_METRIC_NAME, sanitize_name_bytes};

datadogutil::datadog_stream!("datadogsketches");

/// Parses the request body and calls `callback` with its sketches.
pub fn parse(r: impl Read, encoding: &str, callback: impl FnOnce(&[Sketch]) -> Result<()>) -> Result<()> {
    read(r, encoding, |data| {
        let mut req = SketchPayload::unmarshal_protobuf(data).map_err(|e| {
            UNMARSHAL_ERRORS.inc();
            e.context(format!("cannot unmarshal DataDog Sketches request with size {} bytes", data.len()))
        })?;
        let mut rows = 0;
        for s in &mut req.sketches {
            rows += s.rows_count();
            if *SANITIZE_METRIC_NAME.get() {
                s.metric = sanitize_name_bytes(&s.metric);
            }
        }
        METRICS.rows_read.add(rows as u64);
        callback(&req.sketches).context("error when processing imported data")
    })
}
