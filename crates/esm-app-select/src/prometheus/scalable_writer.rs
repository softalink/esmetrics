//! `scalableWriter`: per-worker buffers in front of the response writer.
use std::io::{self, Write};

use esm_http::httpserver::ResponseWriter;
use esm_util::atomicutil::CachePadded;
use esm_util::bufferedwriter;
use parking_lot::Mutex;

use crate::netstorage::NetStorage;

/// A worker sends its buffer when it reaches this size.
const FLUSH_SIZE: usize = 256 * 1024;

/// Passes data to the response without sending it on `flush`, like the `Flush` of Go's `bufio`.
/// The server then sends small responses at once, with their length.
pub(super) struct ResponseSink<'a>(&'a mut ResponseWriter);

impl Write for ResponseSink<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) type Writer<'a> = bufferedwriter::Writer<ResponseSink<'a>>;

/// Returns a buffered writer of the response.
pub(super) fn buffered(w: &mut ResponseWriter) -> Writer<'_> {
    bufferedwriter::get(ResponseSink(w))
}

/// An item per worker of [`NetStorage::export_blocks`] or of a parallel processing of results.
pub(super) struct PerWorker<T>(Vec<CachePadded<Mutex<T>>>);

impl<T: Default> PerWorker<T> {
    pub(super) fn new() -> Self {
        Self((0..NetStorage::max_export_workers()).map(|_| CachePadded::default()).collect())
    }

    /// Runs `f` with the item of the worker. The lock is never contended.
    pub(super) fn with<R>(&self, worker_id: usize, f: impl FnOnce(&mut T) -> R) -> R {
        f(&mut self.0[worker_id].lock())
    }
}

/// Lets workers generate the parts of a response concurrently.
pub(super) struct ScalableWriter<'a> {
    pub(super) bw: Writer<'a>,
    buffers: PerWorker<Vec<u8>>,
}

impl<'a> ScalableWriter<'a> {
    pub(super) fn new(w: &'a mut ResponseWriter) -> Self {
        Self { bw: buffered(w), buffers: PerWorker::new() }
    }

    /// Appends a part of the response, which `append` generates. Parts of different workers are
    /// sent in any order, but they are never mixed.
    pub(super) fn write(&self, worker_id: usize, append: impl FnOnce(&mut Vec<u8>)) -> io::Result<()> {
        if let Some(e) = self.bw.error() {
            return Err(e);
        }
        self.buffers.with(worker_id, |dst| {
            append(dst);
            if dst.len() < FLUSH_SIZE {
                return Ok(());
            }
            let result = self.bw.write_shared(dst);
            dst.clear();
            result.map(drop)
        })
    }

    /// Moves the buffers of the workers to `bw` after the workers are finished.
    pub(super) fn flush_buffers(&self) -> io::Result<()> {
        self.buffers.0.iter().try_for_each(|dst| self.bw.write_shared(&std::mem::take(&mut *dst.lock())).map(drop))
    }

    /// Sends everything.
    pub(super) fn flush(&self) -> io::Result<()> {
        self.flush_buffers()?;
        self.bw.flush_shared()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sends_every_part_once() {
        let mut w = ResponseWriter::recorder();
        let sw = ScalableWriter::new(&mut w);
        let big = vec![b'x'; FLUSH_SIZE];
        sw.write(0, |dst| dst.extend_from_slice(b"foo")).unwrap();
        sw.write(0, |dst| dst.extend_from_slice(&big)).unwrap();
        sw.write(0, |dst| dst.extend_from_slice(b"bar")).unwrap();
        sw.flush_buffers().unwrap();
        sw.bw.write_shared(b"footer").unwrap();
        sw.flush().unwrap();
        drop(sw);
        assert_eq!(w.body(), [b"foo", big.as_slice(), b"barfooter"].concat());
    }
}
