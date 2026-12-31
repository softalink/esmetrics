//! `lib/protoparser/clusternative/stream`: reading blocks of rows from `vminsert`.
//!
//! The rows are unmarshaled and passed to the callbacks by the unmarshal workers of `protoparserutil`, so a block may be
//! acknowledged before it is processed.
use std::io::Write;
use std::sync::{Arc, LazyLock};

use anyhow::{Context, Result, anyhow, ensure};
use esm_encoding::encoding;
use esm_http::handshake::{BufferedConn, Conn, is_eof, read_full};
use esm_http::writeconcurrencylimiter::Reader;
use esm_protocol::protoparser::protoparserutil::{VecPool, schedule_unmarshal_work};
use esm_runtime::metrics::{Counter, get_or_create_counter};
use esm_runtime::syncwg::WaitGroup;
use esm_runtime::{clock, counter, errorf};
use esm_storage::storage::{MetricRowRef, ReadOnlyError, metricsmetadata, unmarshal_metric_rows};
use parking_lot::Mutex;

use crate::consts::{MAX_INSERT_PACKET_SIZE_FOR_VMSTORAGE, STORAGE_STATUS_ACK, STORAGE_STATUS_READ_ONLY};

/// The number of rows passed to a callback at once. It limits the memory needed for big blocks.
const MAX_ROWS_PER_CALLBACK: usize = 10_000;

const ACK_TIMEOUT_NANOS: i64 = 5_000_000_000;

/// Processes rows. It may be called concurrently, also for the rows of one connection.
pub type RowsCallback = Arc<dyn Fn(&[MetricRowRef<'_>]) -> Result<()> + Send + Sync>;

/// Processes metadata rows, see [`RowsCallback`].
pub type MetadataCallback = Arc<dyn Fn(&[metricsmetadata::Row]) -> Result<()> + Send + Sync>;

/// The counters of one type of blocks.
struct BlockMetrics {
    read_errors: Arc<Counter>,
    rows_read: Arc<Counter>,
    blocks_read: Arc<Counter>,
    parse_errors: Arc<Counter>,
    process_errors: Arc<Counter>,
}

impl BlockMetrics {
    fn new(block_type: &str) -> Self {
        let c = |name: &str| {
            let labels = format!("{{type=\"clusternative\",block_type=\"{block_type}\"}}");
            get_or_create_counter(&format!("vm_protoparser_{name}_total{labels}"))
        };
        Self {
            read_errors: c("read_errors"),
            rows_read: c("rows_read"),
            blocks_read: c("blocks_read"),
            parse_errors: c("parse_errors"),
            process_errors: c("process_errors"),
        }
    }
}

static ROWS: LazyLock<BlockMetrics> = LazyLock::new(|| BlockMetrics::new("metric_rows"));
static METADATA: LazyLock<BlockMetrics> = LazyLock::new(|| BlockMetrics::new("metricsmetadata_rows"));
counter!(WRITE_ERRORS, r#"vm_protoparser_write_errors_total{type="clusternative",block_type="metric_rows"}"#);
esm_runtime::inventory::submit! {
    esm_runtime::metrics::Init(|| {
        LazyLock::force(&ROWS);
        LazyLock::force(&METADATA);
    })
}

/// Decompressed blocks.
static BUFFERS: VecPool<Vec<u8>> = VecPool::new();

/// Parses the blocks of a connection in the format without RPC, until the connection is closed.
///
/// If `is_read_only` returns true, the block is dropped and the client gets the read-only status.
///
/// Returns an error for a closed connection too, see [`is_eof`].
pub fn parse(bc: &BufferedConn, callback: &RowsCallback, is_read_only: &dyn Fn() -> bool) -> Result<()> {
    let mut r = Reader::new(bc)?;
    let wg = Arc::new(WaitGroup::new());
    let callback_err: Arc<Mutex<Option<anyhow::Error>>> = Arc::default();
    let err = loop {
        let block = match read_block(&mut r, &ROWS) {
            Ok(block) => block,
            Err(e) => break e,
        };
        if is_read_only() {
            if let Err(e) = send_ack(bc, STORAGE_STATUS_READ_ONLY) {
                WRITE_ERRORS.inc();
                break e.context("cannot send readonly status to vminsert");
            }
            continue;
        }
        wg.add(1);
        let (callback, work_wg, work_err) = (Arc::clone(callback), Arc::clone(&wg), Arc::clone(&callback_err));
        schedule_unmarshal_work(move || {
            unmarshal_rows(&block, &|rows| {
                if let Err(e) = callback(rows) {
                    ROWS.process_errors.inc();
                    work_err.lock().get_or_insert(e.context("error when processing native block"));
                }
            });
            work_wg.done();
        });
        // The packet has been received and scheduled for processing.
        if let Err(e) = send_ack(bc, STORAGE_STATUS_ACK) {
            WRITE_ERRORS.inc();
            break e.context("cannot send `ack` to vminsert");
        }
    };
    wg.wait();
    let callback_err = callback_err.lock().take();
    match callback_err {
        Some(callback_err) if !is_eof(&err) => Err(anyhow!("{err:#}\n{callback_err:#}")),
        _ => Err(err),
    }
}

/// Parses a compressed block of rows.
///
/// If `is_read_only` returns true, the block is dropped and the error is [`ReadOnlyError`].
pub fn parse_block(bc: &BufferedConn, callback: &RowsCallback, is_read_only: &dyn Fn() -> bool) -> Result<()> {
    let block = read_block(&mut Reader::new(bc)?, &ROWS)?;
    if is_read_only() {
        return Err(ReadOnlyError.into());
    }
    let callback = Arc::clone(callback);
    schedule_unmarshal_work(move || {
        with_decompressed(&block, "block", &ROWS, |data| {
            unmarshal_rows(data, &|rows| {
                if let Err(e) = callback(rows) {
                    ROWS.process_errors.inc();
                    errorf!("error when processing native block: {:#}", e);
                }
            });
        });
    });
    Ok(())
}

/// Parses a compressed block of metrics metadata, see [`parse_block`].
pub fn parse_metrics_metadata_block(
    bc: &BufferedConn,
    callback: &MetadataCallback,
    is_read_only: &dyn Fn() -> bool,
) -> Result<()> {
    let block = match read_block(&mut Reader::new(bc)?, &METADATA) {
        // The remote end gracefully closed the connection.
        Err(e) if is_eof(&e) && e.chain().len() == 1 => return Ok(()),
        block => block?,
    };
    if is_read_only() {
        return Err(ReadOnlyError.into());
    }
    let callback = Arc::clone(callback);
    schedule_unmarshal_work(move || {
        with_decompressed(&block, "metricsmetadata block", &METADATA, |data| unmarshal_metadata(data, &callback));
    });
    Ok(())
}

/// Reads the next block. The error for a connection closed before the block has no context.
fn read_block(r: &mut Reader<&BufferedConn>, metrics: &BlockMetrics) -> Result<Vec<u8>> {
    let mut size = [0; 8];
    if let Err((_, e)) = read_full(r, &mut size) {
        let err = anyhow::Error::new(e);
        if is_eof(&err) {
            return Err(err);
        }
        metrics.read_errors.inc();
        return Err(err.context("cannot read packet size"));
    }
    let size = u64::from_be_bytes(size);
    if size > MAX_INSERT_PACKET_SIZE_FOR_VMSTORAGE as u64 {
        metrics.parse_errors.inc();
        return Err(anyhow!("too big packet size: {size}; shouldn't exceed {MAX_INSERT_PACKET_SIZE_FOR_VMSTORAGE}"));
    }
    // The zeroed memory isn't touched before the data arrives.
    let mut block = vec![0; size as usize];
    read_full(r, &mut block).map_err(|(n, e)| {
        metrics.read_errors.inc();
        anyhow::Error::new(e).context(format!("cannot read packet with size {size} bytes; read only {n} bytes"))
    })?;
    metrics.blocks_read.inc();
    Ok(block)
}

fn send_ack(bc: &BufferedConn, status: u8) -> Result<()> {
    bc.set_write_deadline(Some(clock::monotonic_nanos() + ACK_TIMEOUT_NANOS)).context("cannot set write deadline")?;
    let mut w = bc;
    w.write_all(&[status])?;
    w.flush()?;
    Ok(())
}

/// Calls `f` with the decompressed block, unless it is broken.
fn with_decompressed(block: &[u8], what: &str, metrics: &BlockMetrics, f: impl FnOnce(&[u8])) {
    let mut data = BUFFERS.get();
    match decompress(&mut data, block) {
        Ok(()) => f(&data),
        Err(e) => {
            metrics.parse_errors.inc();
            errorf!("cannot decompress clusternative {} with size {} : {:#}", what, block.len(), e);
        }
    }
    BUFFERS.put(data);
}

fn decompress(dst: &mut Vec<u8>, block: &[u8]) -> Result<()> {
    encoding::decompress_zstd_limited(dst, block, MAX_INSERT_PACKET_SIZE_FOR_VMSTORAGE)?;
    ensure!(dst.len() <= MAX_INSERT_PACKET_SIZE_FOR_VMSTORAGE, "too big decompressed block: {} bytes", dst.len());
    Ok(())
}

fn unmarshal_rows(mut data: &[u8], callback: &dyn Fn(&[MetricRowRef<'_>])) {
    let mut rows = Vec::new();
    while !data.is_empty() {
        let size = data.len();
        rows.clear();
        if let Err(e) = unmarshal_metric_rows(&mut rows, &mut data, MAX_ROWS_PER_CALLBACK) {
            ROWS.parse_errors.inc();
            errorf!(
                "cannot unmarshal MetricRow from clusternative block with size {} (remaining {} bytes): {:#}",
                size,
                data.len(),
                e
            );
            return;
        }
        ROWS.rows_read.add(rows.len() as u64);
        callback(&rows);
    }
}

fn unmarshal_metadata(mut data: &[u8], callback: &MetadataCallback) {
    let mut rows = Vec::new();
    while !data.is_empty() {
        let size = data.len();
        rows.clear();
        if let Err(e) = metricsmetadata::unmarshal_rows(&mut rows, &mut data, MAX_ROWS_PER_CALLBACK) {
            METADATA.parse_errors.inc();
            errorf!(
                "cannot unmarshal metricsmetadata.Row from clusternative block with size {} (remaining {} bytes): {:#}",
                size,
                data.len(),
                e
            );
            return;
        }
        METADATA.rows_read.add(rows.len() as u64);
        if let Err(e) = callback(&rows) {
            METADATA.process_errors.inc();
            errorf!("error when processing metrics metadata block: {:#}", e);
        }
    }
}
