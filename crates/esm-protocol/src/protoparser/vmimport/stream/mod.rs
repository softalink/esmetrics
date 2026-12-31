//! `lib/protoparser/vmimport/stream`.
use std::io::Read;
use std::sync::{Arc, LazyLock};

use anyhow::{Context, Result};
use esm_runtime::flag;
use esm_runtime::flagutil::Bytes;

use super::Rows;
use crate::protoparser::protoparserutil::{StreamMetrics, VecPool, get_uncompressed_reader, run_blocks};
use crate::writeconcurrencylimiter::Reader as LimitedReader;

flag!(MAX_LINE_LEN: Bytes, "import.maxLineLen", Bytes::new(10 * 1024 * 1024),
    "The maximum length in bytes of a single line accepted by /api/v1/import; \
     the line length can be limited with 'max_rows_per_line' query arg passed to /api/v1/export");

static METRICS: LazyLock<StreamMetrics> = LazyLock::new(|| StreamMetrics::new("vmimport"));
inventory::submit! { esm_runtime::metrics::Init(|| { LazyLock::force(&METRICS); }) }

static ROWS: VecPool<Rows<'static>> = VecPool::new();

/// Parses JSON lines from `r` and calls `callback` with blocks of rows, possibly concurrently.
pub fn parse<F>(r: impl Read, encoding: &str, callback: F) -> Result<()>
where
    F: Fn(&Rows<'_>) -> Result<()> + Send + Sync + 'static,
{
    let r = LimitedReader::new(r)?;
    let reader = get_uncompressed_reader(r, encoding).context("cannot decode vmimport data")?;
    let process = move |block: &mut Vec<u8>| {
        let mut rows: Rows = ROWS.get().recycle();
        rows.unmarshal(block);
        METRICS.rows_read.add(rows.samples_len() as u64);
        let res = callback(&rows);
        ROWS.put(rows.recycle());
        res
    };
    let max_line_len = usize::try_from(MAX_LINE_LEN.get().n).unwrap_or(0);
    run_blocks(reader, max_line_len, &METRICS, "vmimport data", Arc::new(process))
}
