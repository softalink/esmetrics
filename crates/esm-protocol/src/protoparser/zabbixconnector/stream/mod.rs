//! `lib/protoparser/zabbixconnector/stream`.
use std::io::Read;
use std::sync::{Arc, LazyLock};

use anyhow::{Context, Result};
use esm_runtime::flag;
use esm_runtime::flagutil::Bytes;

use super::{Options, Rows};
use crate::protoparser::protoparserutil::{Recycle, StreamMetrics, VecPool, get_uncompressed_reader, run_blocks};
use crate::writeconcurrencylimiter::Reader as LimitedReader;

flag!(MAX_LINE_LEN: Bytes, "zabbixconnector.maxLineLen", Bytes::new(32 * 1024 * 1024),
    "The maximum length in bytes of a single line accepted by /zabbixconnector/api/v1/history");

static METRICS: LazyLock<StreamMetrics> = LazyLock::new(|| StreamMetrics::new("zabbixconnector"));
inventory::submit! { esm_runtime::metrics::Init(|| { LazyLock::force(&METRICS); }) }

/// The rows of a block and the buffer of their label names.
#[derive(Default)]
struct State {
    rows: Rows<'static>,
    scratch: Vec<u8>,
}

impl Recycle for State {
    fn recycle(&mut self) -> bool {
        Recycle::recycle(&mut self.scratch)
    }
}

static STATES: VecPool<State> = VecPool::new();

/// Parses JSON lines from `r` and calls `callback` with blocks of rows, possibly concurrently.
pub fn parse<F>(r: impl Read, encoding: &str, callback: F) -> Result<()>
where
    F: Fn(&Rows<'_>) -> Result<()> + Send + Sync + 'static,
{
    let r = LimitedReader::new(r)?;
    let reader = get_uncompressed_reader(r, encoding).context("cannot decode zabbixconnector data")?;
    let options = Options::from_flags();
    let process = move |block: &mut Vec<u8>| {
        let State { rows, mut scratch } = STATES.get();
        let mut rows: Rows = rows.recycle();
        rows.unmarshal(block, &mut scratch, &options);
        METRICS.rows_read.add(rows.len() as u64);
        let res = callback(&rows);
        let rows = rows.recycle();
        STATES.put(State { rows, scratch });
        res
    };
    let max_line_len = usize::try_from(MAX_LINE_LEN.get().n).unwrap_or(0);
    run_blocks(reader, max_line_len, &METRICS, "zabbixconnector data", Arc::new(process))
}
