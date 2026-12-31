//! `lib/protoparser/csvimport/stream`.
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::{Context, Result};
use esm_runtime::{clock, flag};

use super::{ColumnDescriptor, Rows, parse_column_descriptors};
use crate::protoparser::protoparserutil::{BlockProcessor, StreamContext, StreamMetrics, get_uncompressed_reader};
use crate::protoparser::rows::ROWS_POOL;
use crate::writeconcurrencylimiter::Reader as LimitedReader;

flag!(TRIM_TIMESTAMP: Duration, "csvTrimTimestamp", Duration::from_millis(1),
    "Trim timestamps when importing csv data to this duration. \
     Minimum practical duration is 1ms. Higher duration (i.e. 1s) may be used for reducing disk space usage for timestamp data");

static METRICS: LazyLock<StreamMetrics> = LazyLock::new(|| StreamMetrics::new("csvimport"));
inventory::submit! { esm_runtime::metrics::Init(|| { LazyLock::force(&METRICS); }) }

/// Parses the body of an import request. `format` is the query arg and `encoding` the
/// `Content-Encoding`. `callback` may be called concurrently.
pub fn parse<F>(body: impl Read, format: &str, encoding: &str, callback: F) -> Result<()>
where
    F: Fn(&Rows<'_>) -> Result<()> + Send + Sync + 'static,
{
    let cds = parse_column_descriptors(format).context("cannot parse the provided csv format")?;
    let r = LimitedReader::new(body)?;
    let reader = get_uncompressed_reader(r, encoding).context("cannot decode csv data")?;

    let callback = Arc::new(callback);
    let processor = |first_block: bool, cds: Vec<ColumnDescriptor>, callback: Arc<F>| -> BlockProcessor {
        let first = AtomicBool::new(first_block);
        Arc::new(move |block: &mut Vec<u8>| {
            let mut rows: Rows = ROWS_POOL.get().recycle();
            if first.load(Ordering::Relaxed) {
                rows.unmarshal_csv_detect_header(block, &cds);
            } else {
                rows.unmarshal_csv(block, &cds);
            }
            METRICS.rows_read.add(rows.len() as u64);
            let now = clock::now_nanos() / 1_000_000;
            let trim = TRIM_TIMESTAMP.get().as_millis() as i64;
            rows.for_each_timestamp(|ts| {
                if *ts == 0 {
                    *ts = now;
                }
                if trim > 1 {
                    *ts -= *ts % trim;
                }
            });
            let res = callback(&rows);
            ROWS_POOL.put(rows.recycle());
            res
        })
    };
    let first = processor(true, cds.clone(), Arc::clone(&callback));
    let rest = processor(false, cds, callback);

    let mut ctx = StreamContext::new(reader, 256 * 1024, &METRICS, "csv data");
    let mut process = &first;
    while ctx.read() {
        ctx.schedule(process);
        process = &rest;
    }
    ctx.finish()
}
