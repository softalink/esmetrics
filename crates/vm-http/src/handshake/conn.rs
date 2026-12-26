//! A connection usable through a shared reference, with deadlines on `vm_runtime::clock`.
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use parking_lot::{Condvar, Mutex};
use vm_runtime::clock;

/// Go's `net.Conn`, as far as the handshake and the RPC need it.
pub trait Conn: Send + Sync {
    fn read(&self, buf: &mut [u8]) -> io::Result<usize>;
    fn write(&self, buf: &[u8]) -> io::Result<usize>;
    fn flush(&self) -> io::Result<()> {
        Ok(())
    }
    /// A deadline on `clock::monotonic_nanos` for the reads and writes to come.
    fn set_deadline(&self, deadline: Option<i64>) -> io::Result<()>;
    fn close(&self);
    fn remote_addr(&self) -> String;
}

/// Zero stands for no deadline.
fn time_left(deadline: &AtomicI64) -> io::Result<Option<Duration>> {
    match deadline.load(Ordering::Acquire) {
        0 => Ok(None),
        d => {
            let left = d.saturating_sub(clock::monotonic_nanos());
            if left <= 0 {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "i/o timeout"));
            }
            Ok(Some(Duration::from_nanos(left.unsigned_abs())))
        }
    }
}

/// A TCP connection as a [`Conn`].
pub struct SocketConn {
    stream: TcpStream,
    deadline: AtomicI64,
}

impl SocketConn {
    pub fn new(stream: TcpStream) -> Self {
        Self { stream, deadline: AtomicI64::new(0) }
    }
}

impl Conn for SocketConn {
    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream.set_read_timeout(time_left(&self.deadline)?)?;
        (&self.stream).read(buf)
    }

    fn write(&self, buf: &[u8]) -> io::Result<usize> {
        self.stream.set_write_timeout(time_left(&self.deadline)?)?;
        (&self.stream).write(buf)
    }

    fn set_deadline(&self, deadline: Option<i64>) -> io::Result<()> {
        self.deadline.store(deadline.unwrap_or(0), Ordering::Release);
        Ok(())
    }

    fn close(&self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }

    fn remote_addr(&self) -> String {
        self.stream.peer_addr().map_or_else(|_| "unknown".to_owned(), |a| a.to_string())
    }
}

#[derive(Default)]
struct Half {
    data: Mutex<(VecDeque<u8>, bool)>,
    changed: Condvar,
}

impl Half {
    fn close(&self) {
        self.data.lock().1 = true;
        self.changed.notify_all();
    }
}

/// One end of an in-memory connection, like `net.Pipe` but buffered. Dropping it closes it.
pub struct PipeConn {
    incoming: Arc<Half>,
    outgoing: Arc<Half>,
    deadline: AtomicI64,
}

/// An in-memory connection pair.
pub fn pipe() -> (PipeConn, PipeConn) {
    let (a, b): (Arc<Half>, Arc<Half>) = Default::default();
    let end = |incoming: &Arc<Half>, outgoing: &Arc<Half>| PipeConn {
        incoming: Arc::clone(incoming),
        outgoing: Arc::clone(outgoing),
        deadline: AtomicI64::new(0),
    };
    (end(&a, &b), end(&b, &a))
}

impl Conn for PipeConn {
    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        let mut data = self.incoming.data.lock();
        loop {
            let has_deadline = time_left(&self.deadline)?.is_some();
            if !data.0.is_empty() || buf.is_empty() {
                return data.0.read(buf);
            }
            if data.1 {
                return Ok(0);
            }
            if has_deadline {
                // The clock may be fake, so it is polled.
                self.incoming.changed.wait_for(&mut data, Duration::from_millis(1));
            } else {
                self.incoming.changed.wait(&mut data);
            }
        }
    }

    fn write(&self, buf: &[u8]) -> io::Result<usize> {
        time_left(&self.deadline)?;
        let mut data = self.outgoing.data.lock();
        if data.1 {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "io: read/write on closed pipe"));
        }
        data.0.extend(buf);
        self.outgoing.changed.notify_all();
        Ok(buf.len())
    }

    fn set_deadline(&self, deadline: Option<i64>) -> io::Result<()> {
        self.deadline.store(deadline.unwrap_or(0), Ordering::Release);
        self.incoming.changed.notify_all();
        Ok(())
    }

    fn close(&self) {
        self.incoming.close();
        self.outgoing.close();
    }

    fn remote_addr(&self) -> String {
        "pipe".to_owned()
    }
}

impl Drop for PipeConn {
    fn drop(&mut self) {
        self.close();
    }
}
