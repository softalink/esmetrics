//! `lib/bufferedwriter`: a buffered writer for sending moderately big responses to HTTP clients.
use std::io::{self, Write};

use parking_lot::Mutex;

use crate::pool::Pool;

/// 64KiB buffers reduce the number of chunked HTTP responses.
const BUFFER_SIZE: usize = 64 * 1024;

static BUFFERS: Pool<Vec<u8>> = Pool::new(16);

struct Inner<W> {
    w: W,
    buf: Vec<u8>,
    err: Option<(io::ErrorKind, String)>,
}

/// A thread-safe buffered writer which remembers the first error.
pub struct Writer<W: Write> {
    inner: Mutex<Inner<W>>,
}

/// Returns a buffered writer for `w`. Dropping it returns the buffer to the pool without flushing.
pub fn get<W: Write>(w: W) -> Writer<W> {
    let buf = BUFFERS.get_or(|| Vec::with_capacity(BUFFER_SIZE));
    Writer { inner: Mutex::new(Inner { w, buf, err: None }) }
}

impl<W: Write> Drop for Writer<W> {
    fn drop(&mut self) {
        let mut buf = std::mem::take(&mut self.inner.get_mut().buf);
        buf.clear();
        BUFFERS.put(buf);
    }
}

/// Errors caused by the remote side closing the connection.
fn is_trivial_network_error(kind: io::ErrorKind, msg: &str) -> bool {
    matches!(kind, io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted)
        || msg.contains("broken pipe")
        || msg.contains("reset by peer")
}

impl<W: Write> Inner<W> {
    fn flush_buf(&mut self) -> io::Result<()> {
        self.w.write_all(&self.buf)?;
        self.buf.clear();
        Ok(())
    }

    fn write(&mut self, p: &[u8]) -> io::Result<()> {
        if self.buf.len() + p.len() > BUFFER_SIZE {
            self.flush_buf()?;
            if p.len() > BUFFER_SIZE {
                return self.w.write_all(p);
            }
        }
        self.buf.extend_from_slice(p);
        Ok(())
    }

    fn error(&self) -> Option<io::Error> {
        self.err.as_ref().map(|(kind, msg)| io::Error::new(*kind, msg.clone()))
    }
}

impl<W: Write> Writer<W> {
    /// Writes `p`. It can be called from concurrent threads.
    pub fn write_shared(&self, p: &[u8]) -> io::Result<usize> {
        if p.is_empty() {
            return Ok(0);
        }
        let mut inner = self.inner.lock();
        if inner.err.is_none()
            && let Err(err) = inner.write(p)
        {
            inner.err = Some((err.kind(), format!("cannot send {} bytes to client: {err}", p.len())));
        }
        inner.error().map_or(Ok(p.len()), Err)
    }

    /// Flushes the buffer to the underlying writer.
    ///
    /// Connection close errors are ignored here, but not by writes.
    pub fn flush_shared(&self) -> io::Result<()> {
        let mut inner = self.inner.lock();
        if inner.err.is_none()
            && let Err(err) = inner.flush_buf().and_then(|()| inner.w.flush())
        {
            inner.err = Some((err.kind(), format!("cannot flush data to client: {err}")));
        }
        match &inner.err {
            Some((kind, msg)) if !is_trivial_network_error(*kind, msg) => Err(io::Error::new(*kind, msg.clone())),
            _ => Ok(()),
        }
    }

    /// Returns the first occurred error.
    pub fn error(&self) -> Option<io::Error> {
        self.inner.lock().error()
    }
}

impl<W: Write> Write for Writer<W> {
    fn write(&mut self, p: &[u8]) -> io::Result<usize> {
        self.write_shared(p)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.flush_shared()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Broken;

    impl Write for Broken {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn buffers_writes_and_keeps_the_first_error() {
        let mut out = Vec::new();
        let bw = get(&mut out);
        bw.write_shared(b"foo").unwrap();
        bw.write_shared(&vec![1; 2 * BUFFER_SIZE]).unwrap();
        bw.write_shared(b"bar").unwrap();
        bw.flush_shared().unwrap();
        drop(bw);
        assert_eq!(out.len(), 6 + 2 * BUFFER_SIZE);

        let bw = get(Broken);
        bw.write_shared(b"foo").unwrap();
        assert!(bw.flush_shared().is_ok(), "trivial errors are ignored by flush");
        assert!(bw.write_shared(b"bar").is_err());
        assert!(bw.error().is_some());
    }
}
