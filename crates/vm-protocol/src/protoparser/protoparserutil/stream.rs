//! The read loop shared by the line-based stream parsers.
use std::io::Read;
use std::sync::Arc;

use anyhow::{Context, Result};
use parking_lot::Mutex;
use vm_runtime::metrics::{Counter, get_or_create_counter};
use vm_runtime::syncwg::WaitGroup;

use super::{ReadLinesError, read_lines_block_ext, schedule_unmarshal_work};

/// The `vm_protoparser_*` counters of one protocol.
pub struct StreamMetrics {
    pub read_calls: Arc<Counter>,
    pub read_errors: Arc<Counter>,
    pub rows_read: Arc<Counter>,
}

impl StreamMetrics {
    pub fn new(protocol: &str) -> Self {
        let c = |name: &str| get_or_create_counter(&format!("vm_protoparser_{name}_total{{type={protocol:?}}}"));
        Self { read_calls: c("read_calls"), read_errors: c("read_errors"), rows_read: c("rows_read") }
    }
}

/// A bounded pool of byte buffers or other reusable values.
pub struct VecPool<T> {
    items: Mutex<Vec<T>>,
}

/// The number of idle values a [`VecPool`] keeps.
const MAX_IDLE: usize = 64;

/// A value that may be kept in a [`VecPool`].
pub trait Recycle: Default {
    /// Clears the value; returns false if it grew too big to be kept.
    fn recycle(&mut self) -> bool;
}

impl Recycle for Vec<u8> {
    fn recycle(&mut self) -> bool {
        self.clear();
        self.capacity() <= 1024 * 1024
    }
}

impl<T: Recycle> VecPool<T> {
    pub const fn new() -> Self {
        Self { items: Mutex::new(Vec::new()) }
    }

    pub fn get(&self) -> T {
        self.items.lock().pop().unwrap_or_default()
    }

    pub fn put(&self, mut v: T) {
        if v.recycle() {
            let mut items = self.items.lock();
            if items.len() < MAX_IDLE {
                items.push(v);
            }
        }
    }
}

impl<T: Recycle> Default for VecPool<T> {
    fn default() -> Self {
        Self::new()
    }
}

static BLOCKS: VecPool<Vec<u8>> = VecPool::new();

/// Parses one block of lines and passes the rows to the callback; returns the callback error.
pub type BlockProcessor = Arc<dyn Fn(&mut Vec<u8>) -> Result<()> + Send + Sync>;

/// The state of a stream being read in blocks of lines.
pub struct StreamContext<'m, R> {
    r: R,
    /// The last block read.
    pub req_buf: Vec<u8>,
    tail_buf: Vec<u8>,
    max_line_len: usize,
    metrics: &'m StreamMetrics,
    /// What is being read, for the error message.
    what: &'static str,
    err: Option<anyhow::Error>,
    eof: bool,
    wg: Arc<WaitGroup>,
    callback_err: Arc<Mutex<Option<anyhow::Error>>>,
}

impl<'m, R: Read> StreamContext<'m, R> {
    pub fn new(r: R, max_line_len: usize, metrics: &'m StreamMetrics, what: &'static str) -> Self {
        Self {
            r,
            req_buf: BLOCKS.get(),
            tail_buf: BLOCKS.get(),
            max_line_len,
            metrics,
            what,
            err: None,
            eof: false,
            wg: Arc::new(WaitGroup::default()),
            callback_err: Arc::default(),
        }
    }

    /// Reads the next block into `req_buf`.
    pub fn read(&mut self) -> bool {
        self.metrics.read_calls.inc();
        if self.eof || self.err.is_some() || self.callback_err.lock().is_some() {
            return false;
        }
        match read_lines_block_ext(&mut self.r, &mut self.req_buf, &mut self.tail_buf, self.max_line_len) {
            Ok(()) => true,
            Err(ReadLinesError::Eof) => {
                self.eof = true;
                false
            }
            Err(ReadLinesError::Other(e)) => {
                self.metrics.read_errors.inc();
                self.err = Some(e.context(format!("cannot read {}", self.what)));
                false
            }
        }
    }

    /// Passes the last block to `process` in the unmarshal worker pool.
    pub fn schedule(&mut self, process: &BlockProcessor) {
        let mut block = std::mem::replace(&mut self.req_buf, BLOCKS.get());
        let process = Arc::clone(process);
        let wg = Arc::clone(&self.wg);
        let callback_err = Arc::clone(&self.callback_err);
        wg.add(1);
        schedule_unmarshal_work(move || {
            if let Err(e) = process(&mut block).context("error when processing imported data") {
                callback_err.lock().get_or_insert(e);
            }
            BLOCKS.put(block);
            wg.done();
        });
    }

    /// Waits for the scheduled blocks and returns the first error.
    pub fn finish(mut self) -> Result<()> {
        self.wg.wait();
        BLOCKS.put(std::mem::take(&mut self.req_buf));
        BLOCKS.put(std::mem::take(&mut self.tail_buf));
        if let Some(e) = self.err.take() {
            return Err(e);
        }
        match self.callback_err.lock().take() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

/// Reads `r` in blocks of lines and processes the blocks concurrently.
pub fn run_blocks(
    r: impl Read,
    max_line_len: usize,
    metrics: &StreamMetrics,
    what: &'static str,
    process: BlockProcessor,
) -> Result<()> {
    let mut ctx = StreamContext::new(r, max_line_len, metrics, what);
    while ctx.read() {
        ctx.schedule(&process);
    }
    ctx.finish()
}
