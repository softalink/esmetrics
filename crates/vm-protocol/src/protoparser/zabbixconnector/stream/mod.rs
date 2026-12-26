//! `lib/protoparser/zabbixconnector/stream`.
use std::io::Read;
use std::sync::{Arc, LazyLock};

use anyhow::{Context, Result};
use vm_runtime::flag;
use vm_runtime::flagutil::Bytes;

use super::{Options, Row, unmarshal_rows};
use crate::protoparser::protoparserutil::{StreamMetrics, get_uncompressed_reader, run_blocks};
use crate::writeconcurrencylimiter::Reader as LimitedReader;

flag!(MAX_LINE_LEN: Bytes, "zabbixconnector.maxLineLen", Bytes::new(32 * 1024 * 1024),
    "The maximum length in bytes of a single line accepted by /zabbixconnector/api/v1/history");

static METRICS: LazyLock<StreamMetrics> = LazyLock::new(|| StreamMetrics::new("zabbixconnector"));
inventory::submit! { vm_runtime::metrics::Init(|| { LazyLock::force(&METRICS); }) }

/// Parses JSON lines from `r` and calls `callback` with blocks of rows, possibly concurrently.
pub fn parse<F>(r: impl Read, encoding: &str, callback: F) -> Result<()>
where
    F: Fn(&[Row]) -> Result<()> + Send + Sync + 'static,
{
    let r = LimitedReader::new(r)?;
    let reader = get_uncompressed_reader(r, encoding).context("cannot decode zabbixconnector data")?;
    let options = Options::from_flags();
    let process = move |block: &mut Vec<u8>| {
        let rows = unmarshal_rows(block, &options);
        METRICS.rows_read.add(rows.len() as u64);
        callback(&rows)
    };
    let max_line_len = usize::try_from(MAX_LINE_LEN.get().n).unwrap_or(0);
    run_blocks(reader, max_line_len, &METRICS, "zabbixconnector data", Arc::new(process))
}
