//! `lib/protoparser/promremotewrite/stream`: Prometheus and VictoriaMetrics remote write.
use std::io::Read;
use std::sync::{Arc, LazyLock};

use anyhow::{Context, Result, anyhow, bail};
use esm_encoding::encoding::decompress_zstd_limited;
use esm_encoding::snappy;
use esm_runtime::flag;
use esm_runtime::flagutil::Bytes;
use esm_runtime::metrics::{Counter, get_or_create_counter};
use esm_util::fasttime;

use crate::prompb::WriteRequest;
use crate::protoparser::protoparserutil::{StreamMetrics, read_uncompressed_data};

flag!(MAX_INSERT_REQUEST_SIZE: Bytes, "maxInsertRequestSize", Bytes::new(32 * 1024 * 1024),
    "The maximum size in bytes of a single Prometheus remote_write API request");

static METRICS: LazyLock<StreamMetrics> = LazyLock::new(|| StreamMetrics::new("promremotewrite"));
static METADATA_READ: LazyLock<Arc<Counter>> =
    LazyLock::new(|| get_or_create_counter("vm_protoparser_metadata_read_total{type=\"promremotewrite\"}"));
static UNMARSHAL_ERRORS: LazyLock<Arc<Counter>> =
    LazyLock::new(|| get_or_create_counter("vm_protoparser_unmarshal_errors_total{type=\"promremotewrite\"}"));
inventory::submit! {
    esm_runtime::metrics::Init(|| {
        LazyLock::force(&METRICS);
        LazyLock::force(&METADATA_READ);
        LazyLock::force(&UNMARSHAL_ERRORS);
    })
}

/// Reads a remote write request from `r` and calls `callback` with it.
pub fn parse(
    r: impl Read,
    is_vm_remote_write: bool,
    callback: impl FnOnce(&WriteRequest<'_>) -> Result<()>,
) -> Result<()> {
    let start = fasttime::unix_timestamp();
    METRICS.read_calls.inc();
    let max = MAX_INSERT_REQUEST_SIZE.get();
    read_uncompressed_data(r, "", max, MAX_INSERT_REQUEST_SIZE.name, |data| {
        parse_request_body(data, is_vm_remote_write, callback)
    })
    .map_err(|e| {
        METRICS.read_errors.inc();
        let secs = fasttime::unix_timestamp() - start;
        e.context(format!("cannot read prometheus remote_write data from client in {secs} seconds"))
    })
}

fn parse_request_body(
    data: &[u8],
    is_vm_remote_write: bool,
    callback: impl FnOnce(&WriteRequest<'_>) -> Result<()>,
) -> Result<()> {
    let max = MAX_INSERT_REQUEST_SIZE.get().n;
    let limit = usize::try_from(max).unwrap_or(0);
    let mut body = Vec::new();
    // Either encoding is accepted, trying the expected one first.
    let zstd = |dst: &mut Vec<u8>| {
        dst.clear();
        decompress_zstd_limited(dst, data, limit)
    };
    let snappy = |dst: &mut Vec<u8>| snappy::decode(dst, data, limit);
    if is_vm_remote_write {
        if let Err(e) = zstd(&mut body)
            && snappy(&mut body).is_err()
        {
            return Err(e.context(format!("cannot decompress zstd-encoded request with length {}", data.len())));
        }
    } else if let Err(e) = snappy(&mut body)
        && zstd(&mut body).is_err()
    {
        return Err(anyhow!(e).context(format!("cannot decompress snappy-encoded request with length {}", data.len())));
    }
    if body.len() as i64 > max {
        bail!("too big unpacked request; mustn't exceed `-maxInsertRequestSize={max}` bytes; got {} bytes", body.len());
    }
    let mut wr = WriteRequest::default();
    wr.unmarshal_protobuf(&body).map_err(|e| {
        UNMARSHAL_ERRORS.inc();
        e.context(format!("cannot unmarshal prompb.WriteRequest with size {} bytes", body.len()))
    })?;
    METRICS.rows_read.add(wr.timeseries().map(|ts| ts.samples.len() as u64).sum());
    METADATA_READ.add(wr.metadata.len() as u64);
    callback(&wr).context("error when processing imported data")
}
