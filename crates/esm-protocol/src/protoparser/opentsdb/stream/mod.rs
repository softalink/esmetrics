//! `lib/protoparser/opentsdb/stream`.
use std::io::Read;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::Result;
use esm_runtime::flag;
use esm_util::fasttime;

use super::Rows;
use crate::protoparser::protoparserutil::{StreamMetrics, run_blocks};
use crate::protoparser::rows::ROWS_POOL;
use crate::protoparser::rows::adjust_opentsdb_timestamps;
use crate::writeconcurrencylimiter::Reader as LimitedReader;

flag!(TRIM_TIMESTAMP: Duration, "opentsdbTrimTimestamp", Duration::from_secs(1),
    "Trim timestamps for OpenTSDB 'telnet put' data to this duration. \
     Minimum practical duration is 1s. Higher duration (i.e. 1m) may be used for reducing disk space usage for timestamp data");

static METRICS: LazyLock<StreamMetrics> = LazyLock::new(|| StreamMetrics::new("opentsdb"));
inventory::submit! { esm_runtime::metrics::Init(|| { LazyLock::force(&METRICS); }) }

/// Parses `put` lines from `r` and calls `callback` with blocks of rows, possibly concurrently.
pub fn parse<F>(r: impl Read, callback: F) -> Result<()>
where
    F: Fn(&Rows<'_>) -> Result<()> + Send + Sync + 'static,
{
    let r = LimitedReader::new(r)?;
    let process = move |block: &mut Vec<u8>| {
        let mut rows: Rows = ROWS_POOL.get().recycle();
        rows.unmarshal_opentsdb(block);
        METRICS.rows_read.add(rows.len() as u64);
        let now = fasttime::unix_timestamp() as i64;
        adjust_opentsdb_timestamps(&mut rows, now, TRIM_TIMESTAMP.get().as_millis() as i64, 1000);
        let res = callback(&rows);
        ROWS_POOL.put(rows.recycle());
        res
    };
    run_blocks(r, 256 * 1024, &METRICS, "OpenTSDB put protocol data", Arc::new(process))
}
