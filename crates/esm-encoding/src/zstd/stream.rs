//! Streaming zstd reader and writer.
use std::io::{self, Read, Write};

use zstd_safe::{CCtx, DCtx, InBuffer, OutBuffer};

fn zstd_error(prefix: &str, code: usize) -> io::Error {
    io::Error::other(format!("{prefix}: {}", zstd_safe::get_error_name(code)))
}

/// Decompresses the zstd stream read from the underlying reader.
///
/// As in Go, the end of the underlying reader is the end of the stream, even in the middle of a frame:
/// `lib/handshake` peers close connections without finishing the frame.
pub struct Reader<R> {
    r: R,
    dctx: DCtx<'static>,
    in_buf: Vec<u8>,
    in_pos: usize,
    /// The previous call filled the whole output, so zstd may hold more decompressed data.
    has_pending_output: bool,
}

impl<R: Read> Reader<R> {
    pub fn new(r: R) -> Self {
        Self { r, dctx: DCtx::create(), in_buf: Vec::new(), in_pos: 0, has_pending_output: false }
    }

    /// Starts reading a new stream from `r`, reusing the allocated memory.
    pub fn reset(&mut self, r: R) -> io::Result<()> {
        self.r = r;
        self.in_buf.clear();
        self.in_pos = 0;
        self.has_pending_output = false;
        self.dctx.init().map(drop).map_err(|code| zstd_error("cannot reset zstd reader", code))
    }

    /// Reads more compressed data. Returns false at the end of the underlying reader.
    fn fill_in_buf(&mut self) -> io::Result<bool> {
        self.in_buf.resize(DCtx::in_size(), 0);
        self.in_pos = 0;
        let result = loop {
            match self.r.read(&mut self.in_buf) {
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                result => break result,
            }
        };
        self.in_buf.truncate(*result.as_ref().unwrap_or(&0));
        result.map(|n| n > 0)
    }
}

impl<R: Read> Read for Reader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if self.in_pos == self.in_buf.len() && !self.has_pending_output && !self.fill_in_buf()? {
                return Ok(0);
            }
            let mut input = InBuffer::around(&self.in_buf);
            input.set_pos(self.in_pos);
            let mut output = OutBuffer::around(buf);
            let result = self.dctx.decompress_stream(&mut output, &mut input);
            let n = output.pos();
            self.in_pos = input.pos();
            result.map_err(|code| zstd_error("cannot decompress data", code))?;
            self.has_pending_output = n == buf.len();
            if n > 0 {
                return Ok(n);
            }
        }
    }
}

/// Compresses the written data into the underlying writer.
///
/// Call [`Writer::finish`] in order to finalize the stream. Dropping the writer discards buffered data.
pub struct Writer<W> {
    w: W,
    cctx: CCtx<'static>,
    out_buf: Box<[u8]>,
}

impl<W: Write> Writer<W> {
    pub fn new(w: W, level: i32) -> io::Result<Self> {
        let mut cctx = CCtx::create();
        cctx.init(level).map_err(|code| zstd_error("cannot initialize zstd writer", code))?;
        Ok(Self { w, cctx, out_buf: vec![0; CCtx::out_size()].into() })
    }

    /// Writes the end of the zstd frame and returns the underlying writer.
    pub fn finish(mut self) -> io::Result<W> {
        self.drain(|cctx, out| cctx.end_stream(out))?;
        self.w.flush()?;
        Ok(self.w)
    }

    /// Calls `step` until it reports that nothing is left in the internal zstd buffers.
    fn drain(
        &mut self,
        mut step: impl FnMut(&mut CCtx<'static>, &mut OutBuffer<'_, [u8]>) -> Result<usize, usize>,
    ) -> io::Result<()> {
        loop {
            let mut output = OutBuffer::around(&mut *self.out_buf);
            let result = step(&mut self.cctx, &mut output);
            let n = output.pos();
            let remaining = result.map_err(|code| zstd_error("cannot flush zstd stream", code))?;
            self.w.write_all(&self.out_buf[..n])?;
            if remaining == 0 {
                return Ok(());
            }
        }
    }
}

impl<W: Write> Write for Writer<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut input = InBuffer::around(buf);
        while input.pos() < buf.len() {
            let mut output = OutBuffer::around(&mut *self.out_buf);
            let result = self.cctx.compress_stream(&mut output, &mut input);
            let n = output.pos();
            result.map_err(|code| zstd_error("cannot compress data", code))?;
            self.w.write_all(&self.out_buf[..n])?;
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.drain(|cctx, out| cctx.flush_stream(out))?;
        self.w.flush()
    }
}
