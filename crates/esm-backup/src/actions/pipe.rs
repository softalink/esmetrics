//! A buffered pipe between a download and the writer of its data, like `io.Pipe` with a `bufio.Writer`.
use std::io::{self, BufRead, Read, Write};

use anyhow::Result;
use crossbeam_channel::{Receiver, Sender, bounded};

const CHUNK_SIZE: usize = 2 * 1024 * 1024;
/// The chunks a download may run ahead.
const MAX_PENDING_CHUNKS: usize = 2;

enum Message {
    Data(Vec<u8>),
    End(io::Result<()>),
}

pub(super) struct PipeWriter {
    buf: Vec<u8>,
    chunks: Sender<Message>,
    /// The buffers already read, for reuse.
    free: Receiver<Vec<u8>>,
}

pub(super) struct PipeReader {
    chunk: Vec<u8>,
    pos: usize,
    chunks: Option<Receiver<Message>>,
    free: Sender<Vec<u8>>,
}

pub(super) fn pipe() -> (PipeWriter, PipeReader) {
    let (chunks_tx, chunks) = bounded(MAX_PENDING_CHUNKS);
    let (free_tx, free) = bounded(MAX_PENDING_CHUNKS + 2);
    let writer = PipeWriter { buf: Vec::new(), chunks: chunks_tx, free };
    (writer, PipeReader { chunk: Vec::new(), pos: 0, chunks: Some(chunks), free: free_tx })
}

impl PipeWriter {
    /// Passes the outcome of the download to the reader. The reader fails if this isn't called.
    pub fn finish(mut self, result: Result<()>) -> Result<()> {
        let result = result.and_then(|()| Ok(self.send()?));
        // The reader may be gone after a failure on its side.
        let _ = self.chunks.send(Message::End(match &result {
            Ok(()) => Ok(()),
            Err(e) => Err(io::Error::other(format!("{e:#}"))),
        }));
        result
    }

    fn send(&mut self) -> io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let next = self.free.try_recv().unwrap_or_default();
        let chunk = std::mem::replace(&mut self.buf, next);
        self.chunks
            .send(Message::Data(chunk))
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "io: read/write on closed pipe"))
    }
}

impl Write for PipeWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.buf.reserve_exact(CHUNK_SIZE.saturating_sub(self.buf.len()));
        let n = data.len().min(CHUNK_SIZE - self.buf.len());
        self.buf.extend_from_slice(&data[..n]);
        if self.buf.len() == CHUNK_SIZE {
            self.send()?;
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.send()
    }
}

impl BufRead for PipeReader {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.pos == self.chunk.len()
            && let Some(chunks) = &self.chunks
        {
            let mut old = std::mem::take(&mut self.chunk);
            old.clear();
            let _ = self.free.try_send(old);
            self.pos = 0;
            match chunks.recv() {
                Ok(Message::Data(chunk)) => self.chunk = chunk,
                end => {
                    self.chunks = None;
                    match end {
                        Ok(Message::End(result)) => result?,
                        _ => return Err(io::ErrorKind::UnexpectedEof.into()),
                    }
                }
            }
        }
        Ok(&self.chunk[self.pos..])
    }

    fn consume(&mut self, n: usize) {
        self.pos += n;
    }
}

impl Read for PipeReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.fill_buf()?.read(buf)?;
        self.consume(n);
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;

    use super::super::parallel::run_both;
    use super::*;

    #[test]
    fn passes_data_and_errors() {
        let data: Vec<u8> = (0..5 * CHUNK_SIZE + 123).map(|i| (i % 251) as u8).collect();
        let (mut w, mut r) = pipe();
        let send = || {
            let result = data.chunks(100_000).try_for_each(|c| w.write_all(c));
            w.finish(result.map_err(Into::into))
        };
        let mut got = Vec::new();
        let (sent, received) = run_both(send, || r.read_to_end(&mut got)).unwrap();
        sent.unwrap();
        received.unwrap();
        assert!(got == data);

        let (mut w, mut r) = pipe();
        w.write_all(b"abc").unwrap();
        w.finish(Err(anyhow!("inner").context("outer"))).unwrap_err();
        assert_eq!(r.read_to_end(&mut Vec::new()).unwrap_err().to_string(), "outer: inner");

        let (w, mut r) = pipe();
        drop(w);
        assert!(r.read(&mut [0]).is_err());

        let (mut w, r) = pipe();
        drop(r);
        w.write_all(b"abc").unwrap();
        assert!(w.finish(Ok(())).is_err());
    }
}
