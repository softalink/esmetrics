//! `lib/protoparser/native/stream`: the native export format.
//!
//! The metric name and block encodings belong to `lib/storage`, so this reads the frames and
//! the callback decodes them, filtering the rows by the time range.
use std::io::{self, BufReader, Read};
use std::sync::{Arc, LazyLock};

use anyhow::{Context, Result, anyhow, bail};
use esm_runtime::metrics::{Counter, get_or_create_counter};
use esm_runtime::syncwg::WaitGroup;
use parking_lot::Mutex;

use crate::protoparser::protoparserutil::{StreamMetrics, get_uncompressed_reader, schedule_unmarshal_work};
use crate::writeconcurrencylimiter::Reader as LimitedReader;

/// The time range of the export, in milliseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TimeRange {
    pub min_timestamp: i64,
    pub max_timestamp: i64,
}

/// One undecoded block.
pub struct Block<'b> {
    /// `storage.MetricName.Marshal` of the series.
    pub metric_name: &'b [u8],
    /// `storage.Block.MarshalPortable` of the samples.
    pub data: &'b [u8],
    pub time_range: TimeRange,
}

/// Why the callback couldn't process a block.
#[derive(Debug)]
pub enum BlockError {
    Parse(anyhow::Error),
    Process(anyhow::Error),
}

static METRICS: LazyLock<StreamMetrics> = LazyLock::new(|| StreamMetrics::new("native"));
static BLOCKS_READ: LazyLock<Arc<Counter>> =
    LazyLock::new(|| get_or_create_counter("vm_protoparser_blocks_read_total{type=\"native\"}"));
static PARSE_ERRORS: LazyLock<Arc<Counter>> =
    LazyLock::new(|| get_or_create_counter("vm_protoparser_parse_errors_total{type=\"native\"}"));
static PROCESS_ERRORS: LazyLock<Arc<Counter>> =
    LazyLock::new(|| get_or_create_counter("vm_protoparser_process_errors_total{type=\"native\"}"));
inventory::submit! {
    esm_runtime::metrics::Init(|| {
        LazyLock::force(&METRICS);
        LazyLock::force(&BLOCKS_READ);
        LazyLock::force(&PARSE_ERRORS);
        LazyLock::force(&PROCESS_ERRORS);
    })
}

const MAX_FRAME_SIZE: usize = 1024 * 1024;

/// Go's `io.ErrUnexpectedEOF` and `io.EOF`, for their texts.
fn eof_error(text: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, text)
}

/// Reads exactly `buf.len()` bytes; `Ok(false)` at the end of the stream before the first byte.
fn read_full(r: &mut impl Read, buf: &mut [u8]) -> io::Result<bool> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..]) {
            Ok(0) if n == 0 => return Ok(false),
            Ok(0) => return Err(eof_error("unexpected EOF")),
            Ok(m) => n += m,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

/// Like [`read_full`], but the end of the stream before the first byte is an error too, as for `io.ReadFull`.
fn read_exact(r: &mut impl Read, buf: &mut [u8]) -> io::Result<()> {
    if read_full(r, buf)? { Ok(()) } else { Err(eof_error("EOF")) }
}

fn read_frame(r: &mut impl Read, size: usize, what: &str) -> Result<Vec<u8>> {
    if size > MAX_FRAME_SIZE {
        PARSE_ERRORS.inc();
        bail!("too big {what} size; got {size}; shouldn't exceed {MAX_FRAME_SIZE}");
    }
    let mut buf = vec![0; size];
    read_exact(r, &mut buf).map_err(|e| {
        METRICS.read_errors.inc();
        anyhow!(e).context(format!("cannot read {what} with size {size} bytes"))
    })?;
    METRICS.read_calls.inc();
    Ok(buf)
}

fn read_size(r: &mut impl Read, what: &str) -> Result<Option<usize>> {
    let mut size = [0; 4];
    let found = read_full(r, &mut size).map_err(|e| {
        METRICS.read_errors.inc();
        anyhow!(e).context(format!("cannot read {what} size"))
    })?;
    if found {
        METRICS.read_calls.inc();
    }
    Ok(found.then(|| u32::from_be_bytes(size) as usize))
}

/// Reads the blocks of `r` and calls `callback` for each, possibly concurrently.
/// The callback returns the number of rows it read.
pub fn parse<F>(r: impl Read, content_encoding: &str, callback: F) -> Result<()>
where
    F: Fn(Block<'_>) -> std::result::Result<usize, BlockError> + Send + Sync + 'static,
{
    let r = LimitedReader::new(r)?;
    let reader = get_uncompressed_reader(r, content_encoding).context("cannot decode vmimport data")?;
    let mut br = BufReader::with_capacity(64 * 1024, reader);

    let mut header = [0; 16];
    read_exact(&mut br, &mut header).map_err(|e| {
        METRICS.read_errors.inc();
        anyhow!(e).context("cannot read time range")
    })?;
    // The timestamps are zig-zag encoded big-endian integers, as `encoding.MarshalInt64` writes.
    let int = |b: &[u8]| esm_encoding::encoding::unmarshal_int64(b);
    let time_range = TimeRange { min_timestamp: int(&header[..8]), max_timestamp: int(&header[8..]) };

    let callback = Arc::new(callback);
    let wg = Arc::new(WaitGroup::default());
    let first_err: Arc<Mutex<Option<anyhow::Error>>> = Arc::default();
    let mut read_blocks = || -> Result<()> {
        loop {
            let Some(size) = read_size(&mut br, "metricName")? else {
                return Ok(());
            };
            let metric_name = read_frame(&mut br, size, "metricName")?;
            let Some(size) = read_size(&mut br, "native block")? else {
                METRICS.read_errors.inc();
                bail!("cannot read native block size: EOF");
            };
            let data = read_frame(&mut br, size, "native block")?;
            BLOCKS_READ.inc();

            wg.add(1);
            let (callback, wg, first_err) = (Arc::clone(&callback), Arc::clone(&wg), Arc::clone(&first_err));
            schedule_unmarshal_work(move || {
                match callback(Block { metric_name: &metric_name, data: &data, time_range }) {
                    Ok(rows) => METRICS.rows_read.add(rows as u64),
                    Err(e) => {
                        let e = match e {
                            BlockError::Parse(e) => {
                                PARSE_ERRORS.inc();
                                e
                            }
                            BlockError::Process(e) => e,
                        };
                        PROCESS_ERRORS.inc();
                        first_err.lock().get_or_insert(e.context("error when processing native block"));
                    }
                }
                wg.done();
            });
        }
    };
    let res = read_blocks();
    wg.wait();
    res?;
    match first_err.lock().take() {
        Some(e) => Err(e),
        None => Ok(()),
    }
}
