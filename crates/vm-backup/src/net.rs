//! Connections which are interrupted when a context is canceled.
use std::io::{self, Read, Write};
use std::os::fd::RawFd;
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, select};
use vm_http::netutil::{BoxStream, DialError, DialFunc, Stream};

use crate::Context;
use crate::context::Canceled;

/// Closes the socket after it was removed from the context.
struct Tracked {
    conn: BoxStream,
    id: u64,
    ctx: Context,
}

impl Drop for Tracked {
    fn drop(&mut self) {
        self.ctx.remove_socket(self.id);
    }
}

impl Read for Tracked {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.conn.read(buf)
    }
}

impl Write for Tracked {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.conn.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.conn.flush()
    }
}

impl Stream for Tracked {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.conn.set_read_timeout(timeout)
    }

    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.conn.set_write_timeout(timeout)
    }

    fn raw_fd(&self) -> RawFd {
        self.conn.raw_fd()
    }

    fn handshake(&mut self, deadline: Instant) -> io::Result<()> {
        self.conn.handshake(deadline)
    }

    fn close_notify(&mut self) {
        self.conn.close_notify();
    }
}

/// Wraps `dial`, so that its connections are shut down when `ctx` is canceled.
pub(crate) fn cancelable(ctx: &Context, dial: DialFunc) -> DialFunc {
    let ctx = ctx.clone();
    std::sync::Arc::new(move |addr: &str, timeout: Duration| {
        let error = |source| DialError { network: "tcp", addr: Some(addr.to_owned()), source };
        let canceled = || error(io::Error::other(Canceled));
        if ctx.is_canceled() {
            return Err(canceled());
        }
        // A connect can't be interrupted, so it runs aside and is abandoned on cancel. The abandoned thread ends
        // within the timeout.
        let (done, result) = bounded(1);
        let (dial, target) = (dial.clone(), addr.to_owned());
        std::thread::Builder::new()
            .name("backup-dial".into())
            .spawn(move || drop(done.send(dial(&target, timeout))))
            .map_err(error)?;
        let conn = select! {
            recv(result) -> res => res.map_err(|_| canceled())??,
            recv(ctx.done()) -> _ => return Err(canceled()),
        };
        let id = ctx.add_socket(conn.raw_fd()).ok_or_else(canceled)?;
        Ok(Box::new(Tracked { conn, id, ctx: ctx.clone() }) as BoxStream)
    })
}
