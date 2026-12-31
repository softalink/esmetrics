//! The read loop shared by the line-based stream parsers.
use std::io::Read;
use std::sync::Arc;

use anyhow::{Context, Result};
use esm_runtime::metrics::{Counter, get_or_create_counter};
use esm_runtime::syncwg::WaitGroup;
use parking_lot::Mutex;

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

#[cfg(test)]
mod tests {
    use super::super::compress_reader::Body;
    use super::*;

    /// The equivalent of Go's test for the pool of `writeRequestContext`. An OTLP request has no such buffer here, since it
    /// borrows the names and values from the body. So this checks the pool of the bodies with the cases of Go.
    #[test]
    fn put_big_write_request_context() {
        const MB: usize = 1024 * 1024;
        let f = |len: usize, capacity: usize, want_capacity: usize| {
            let pool = VecPool::new();
            let mut body = Body(Vec::with_capacity(capacity));
            body.0.resize(len, 0);
            pool.put(body);
            let body = pool.get().0;
            assert_eq!((body.len(), body.capacity()), (0, want_capacity), "len={len}, capacity={capacity}");
        };

        // The space is used: keep the buffer.
        f(1, 1, 1);
        f(1000, 1000, 1000);
        f(4 * MB, 5 * MB, 5 * MB);
        f(MB + 5, 4 * MB + 1, 4 * MB + 1);
        f(16 * MB, 16 * MB, 16 * MB);

        // The space isn't used, but the buffer is small: keep it.
        f(1, MB, MB);

        // The space isn't used, and the buffer is big: drop it. Go keeps the first two, since its limit is 4 MB instead of 1 MB.
        f(1, MB + 1, 0);
        f(1, 4 * MB, 0);
        f(1, 4 * MB + 1, 0);
        f(MB, 4 * MB + 1, 0);

        // The buffer is too big, even if the space is used. Go has no such limit.
        f(16 * MB + 1, 16 * MB + 1, 0);
    }
}
