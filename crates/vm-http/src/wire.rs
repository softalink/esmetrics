//! An HTTP/1.1 connection: its read buffer and the framing of the current message body.
//! Used by the server, where the request body and the response writer share it, and by the client.
mod chunks;

use std::io::{self, Read, Write};
use std::sync::Arc;
use std::time::Instant;

use parking_lot::Mutex;

pub use chunks::{ChunkSizes, MAX_CHUNK_LINE, check_chunk_end};

use crate::netutil::BoxStream;

const READ_CHUNK: usize = 4 * 1024;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Framing {
    /// No body, or the whole body has been read.
    Done,
    /// The remaining bytes of a `Content-Length` body.
    Length(u64),
    /// Before a chunk size line.
    ChunkSize,
    /// Inside a chunk with the remaining bytes.
    ChunkData(u64),
    Failed,
    /// The body ends when the peer closes the connection.
    UntilClose,
}

pub(crate) struct Wire {
    pub stream: BoxStream,
    /// Bytes read from the stream; `buf[pos..]` aren't consumed yet.
    pub buf: Vec<u8>,
    pub pos: usize,
    pub framing: Framing,
    /// The client waits for `100 Continue` before sending the body.
    pub expect_continue: bool,
    /// The response head is on the wire, so no interim response may follow.
    pub response_sent: bool,
    /// When set, reads and writes fail after it.
    pub deadline: Option<Instant>,
    chunk_sizes: ChunkSizes,
}

/// Sends the TLS `close_notify`, without which a body ending with the connection looks cut off.
impl Drop for Wire {
    fn drop(&mut self) {
        self.stream.close_notify();
    }
}

pub(crate) type SharedWire = Arc<Mutex<Wire>>;

fn unexpected_eof() -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, "unexpected EOF")
}

fn malformed(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.to_owned())
}

impl Wire {
    pub fn new(stream: BoxStream) -> Self {
        Self {
            stream,
            buf: Vec::new(),
            pos: 0,
            framing: Framing::Done,
            expect_continue: false,
            response_sent: false,
            deadline: None,
            chunk_sizes: ChunkSizes::default(),
        }
    }

    /// Limits the next socket operation to the time left until `deadline`.
    fn apply_deadline(&self) -> io::Result<()> {
        let Some(deadline) = self.deadline else { return Ok(()) };
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "context deadline exceeded"));
        }
        self.stream.set_read_timeout(Some(left))?;
        self.stream.set_write_timeout(Some(left))
    }

    pub fn buffered(&self) -> &[u8] {
        &self.buf[self.pos..]
    }

    /// Reads more bytes into the buffer; returns 0 at EOF.
    pub fn fill(&mut self) -> io::Result<usize> {
        if self.pos > 0 {
            self.buf.drain(..self.pos);
            self.pos = 0;
        }
        let len = self.buf.len();
        self.buf.resize(len + READ_CHUNK, 0);
        let result = self.apply_deadline().and_then(|()| self.stream.read(&mut self.buf[len..]));
        self.buf.truncate(len + result.as_ref().copied().unwrap_or(0));
        result
    }

    /// Frees the buffer of an idle connection, unless it holds pipelined data.
    pub fn release_buffer(&mut self) {
        if self.pos == self.buf.len() {
            self.buf = Vec::new();
            self.pos = 0;
        }
    }

    /// Takes body bytes from the buffer, then reads directly into `out`.
    fn read_raw(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let buffered = self.buffered();
        if buffered.is_empty() {
            self.apply_deadline()?;
            return self.stream.read(out);
        }
        let n = buffered.len().min(out.len());
        out[..n].copy_from_slice(&buffered[..n]);
        self.pos += n;
        Ok(n)
    }

    /// Reads until `n` bytes are buffered.
    fn fill_to(&mut self, n: usize) -> io::Result<()> {
        while self.buffered().len() < n {
            if self.fill()? == 0 {
                return Err(unexpected_eof());
            }
        }
        Ok(())
    }

    /// Reads a line of the chunked encoding, with the line break.
    fn read_line(&mut self) -> io::Result<Vec<u8>> {
        loop {
            if let Some(i) = self.buffered().iter().position(|&b| b == b'\n') {
                let line = self.buffered()[..=i].to_vec();
                self.pos += i + 1;
                return Ok(line);
            }
            if self.buffered().len() >= MAX_CHUNK_LINE {
                return Err(malformed("header line too long"));
            }
            if self.fill()? == 0 {
                return Err(unexpected_eof());
            }
        }
    }

    /// The CRLF after the data of a chunk.
    fn end_chunk(&mut self) -> io::Result<()> {
        self.fill_to(2)?;
        check_chunk_end(&self.buffered()[..2])?;
        self.pos += 2;
        Ok(())
    }

    fn next_chunk(&mut self) -> io::Result<()> {
        let line = self.read_line()?;
        let size = self.chunk_sizes.parse(&line)?;
        if size == 0 {
            self.read_trailers()?;
            self.chunk_sizes = ChunkSizes::default();
            self.framing = Framing::Done;
        } else {
            self.framing = Framing::ChunkData(size);
        }
        Ok(())
    }

    /// Checks and drops the trailers with the empty line which ends them.
    fn read_trailers(&mut self) -> io::Result<()> {
        self.fill_to(2)?;
        if self.buffered().starts_with(b"\r\n") {
            self.pos += 2;
            return Ok(());
        }
        let len = loop {
            let head = &self.buffered()[..self.buffered().len().min(MAX_CHUNK_LINE)];
            if let Some(i) = head.windows(4).position(|w| w == b"\r\n\r\n") {
                break i + 4;
            }
            if self.buffered().len() >= MAX_CHUNK_LINE {
                return Err(malformed("http: suspiciously long trailer after chunked body"));
            }
            if self.fill()? == 0 {
                return Err(unexpected_eof());
            }
        };
        let len = check_trailers(&self.buffered()[..len])?;
        self.pos += len;
        Ok(())
    }

    fn read_framed(&mut self, out: &mut [u8]) -> io::Result<usize> {
        loop {
            let (left, chunked) = match self.framing {
                Framing::Done => return Ok(0),
                Framing::UntilClose => {
                    let n = self.read_raw(out)?;
                    if n == 0 {
                        self.framing = Framing::Done;
                    }
                    return Ok(n);
                }
                Framing::Failed => return Err(unexpected_eof()),
                Framing::Length(left) => (left, false),
                Framing::ChunkData(left) => (left, true),
                Framing::ChunkSize => {
                    self.next_chunk()?;
                    continue;
                }
            };
            let max = usize::try_from(left).unwrap_or(usize::MAX).min(out.len());
            let n = self.read_raw(&mut out[..max])?;
            if n == 0 {
                return Err(unexpected_eof());
            }
            let left = left - n as u64;
            self.framing = match (left, chunked) {
                (0, false) => Framing::Done,
                (0, true) => {
                    self.end_chunk()?;
                    Framing::ChunkSize
                }
                (_, false) => Framing::Length(left),
                (_, true) => Framing::ChunkData(left),
            };
            return Ok(n);
        }
    }

    pub fn read_body(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() || self.framing == Framing::Done {
            return Ok(0);
        }
        if std::mem::take(&mut self.expect_continue) && !self.response_sent {
            self.stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
            self.stream.flush()?;
        }
        let result = self.read_framed(out);
        if let Err(e) = &result
            && e.kind() != io::ErrorKind::Interrupted
        {
            self.framing = Framing::Failed;
        }
        result
    }

    pub fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        self.apply_deadline()?;
        self.stream.write_all(data)?;
        self.stream.flush()
    }
}

/// The checks of Go's `textproto.ReadMIMEHeader` on a block holding an empty line. Returns the
/// length up to the first one, which may end with a bare LF; what follows isn't a trailer.
fn check_trailers(block: &[u8]) -> io::Result<usize> {
    let bad = || malformed("malformed MIME header line");
    let mut len = 0;
    for (i, line) in block.split_inclusive(|&b| b == b'\n').enumerate() {
        len += line.len();
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            break;
        }
        let value = if matches!(line[0], b' ' | b'\t') {
            // A continuation of the previous line.
            if i == 0 {
                return Err(bad());
            }
            line
        } else {
            let colon = line.iter().position(|&b| b == b':').ok_or_else(bad)?;
            let name = |b: &u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~ ".contains(b);
            if colon == 0 || !line[..colon].iter().all(name) {
                return Err(bad());
            }
            &line[colon + 1..]
        };
        if value.iter().any(|&b| b != b'\t' && (b < b' ' || b == 0x7f)) {
            return Err(bad());
        }
    }
    Ok(len)
}

#[cfg(test)]
mod tests;
