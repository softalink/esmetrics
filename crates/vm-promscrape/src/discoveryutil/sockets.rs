//! The connections of a client, so that stopping it or canceling one of its requests
//! interrupts the dials, reads and writes in progress.
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::os::fd::RawFd;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, bounded, never, select};
use parking_lot::Mutex;
use vm_http::netutil::{BoxStream, DialError, DialFunc, Stream, dial_maybe_srv};

use super::Context;
use crate::redact::redact_url;

thread_local! {
    /// The context of the request which this thread performs.
    static CURRENT: RefCell<Option<Context>> = const { RefCell::new(None) };
}

/// Ties the connections used by this thread to `ctx` until dropped.
pub(super) struct Entered(Option<Context>);

pub(super) fn enter(ctx: &Context) -> Entered {
    Entered(CURRENT.replace(Some(ctx.clone())))
}

impl Drop for Entered {
    fn drop(&mut self) {
        CURRENT.set(self.0.take());
    }
}

#[derive(Default)]
pub(crate) struct Sockets {
    /// Canceled by [`stop`](Self::stop).
    context: Context,
    next_id: u64,
    open: HashMap<u64, Open>,
}

struct Open {
    /// Stays open while the entry exists: [`Tracked`] removes it before closing.
    fd: RawFd,
    /// The context of the last request written to the connection.
    owner: u64,
}

impl Open {
    fn shutdown(&self) {
        // SAFETY: shutdown only takes the descriptor number, and the entry is in the
        // registry, whose lock the caller holds, so the socket hasn't been closed.
        unsafe { libc::shutdown(self.fd, libc::SHUT_RDWR) };
    }
}

impl Sockets {
    /// Interrupts all the connections and fails the later dials.
    pub(crate) fn stop(sockets: &Mutex<Sockets>) {
        let sockets = sockets.lock();
        sockets.context.cancel();
        sockets.open.values().for_each(Open::shutdown);
    }

    /// Interrupts the connections of the requests of `ctx`, which must be canceled already.
    pub(super) fn interrupt(sockets: &Mutex<Sockets>, ctx: &Context) {
        let sockets = sockets.lock();
        sockets.open.values().filter(|s| s.owner == ctx.id()).for_each(Open::shutdown);
    }
}

fn canceled() -> io::Error {
    io::Error::other("context canceled")
}

/// A registered connection.
struct Tracked {
    conn: BoxStream,
    id: u64,
    sockets: Arc<Mutex<Sockets>>,
}

impl Drop for Tracked {
    fn drop(&mut self) {
        // `conn` is closed after this, when the fields are dropped.
        self.sockets.lock().open.remove(&self.id);
    }
}

impl Read for Tracked {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.conn.read(buf)
    }
}

impl Write for Tracked {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        {
            let mut sockets = self.sockets.lock();
            let owner = CURRENT.with_borrow(|ctx| match ctx {
                Some(ctx) if ctx.is_canceled() => Err(canceled()),
                ctx => Ok(ctx.as_ref().map_or(0, Context::id)),
            })?;
            if let Some(s) = sockets.open.get_mut(&self.id) {
                s.owner = owner;
            }
        }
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

fn connect(unix_path: Option<&str>, addr: &str, timeout: Duration) -> Result<BoxStream, DialError> {
    match unix_path {
        Some(path) => match UnixStream::connect(path) {
            Ok(conn) => Ok(Box::new(conn)),
            Err(source) => Err(DialError { network: "unix", addr: Some(redact_url(addr).into_owned()), source }),
        },
        None => dial_maybe_srv(addr, timeout)
            .map_err(|e| DialError { addr: e.addr.map(|a| redact_url(&a).into_owned()), ..e }),
    }
}

/// A dial function whose connections can be interrupted through `sockets`.
pub(crate) fn dial_func(unix_path: Option<String>, sockets: Arc<Mutex<Sockets>>) -> DialFunc {
    Arc::new(move |addr: &str, timeout: Duration| {
        let error = || DialError { network: "tcp", addr: Some(redact_url(addr).into_owned()), source: canceled() };
        let stopped = sockets.lock().context.clone();
        let request = CURRENT.with_borrow(Clone::clone);
        let is_canceled = || stopped.is_canceled() || request.as_ref().is_some_and(Context::is_canceled);
        if is_canceled() {
            return Err(error());
        }
        // A connect can't be interrupted, so it runs aside and is abandoned on cancel. The
        // abandoned thread ends within `timeout` and closes what it got.
        let (done, result) = bounded(1);
        let (path, target) = (unix_path.clone(), addr.to_owned());
        std::thread::Builder::new()
            .name("discovery-dial".into())
            .spawn(move || {
                let _ = done.send(connect(path.as_deref(), &target, timeout));
            })
            .map_err(|source| DialError { source, ..error() })?;
        let none: Receiver<()> = never();
        let conn = select! {
            recv(result) -> res => res.map_err(|_| error())??,
            recv(stopped.done()) -> _ => return Err(error()),
            recv(request.as_ref().map_or(&none, Context::done)) -> _ => return Err(error()),
        };
        let mut all = sockets.lock();
        // Canceled while connecting: nothing would shut this connection down later.
        if is_canceled() {
            return Err(error());
        }
        all.next_id += 1;
        let id = all.next_id;
        let owner = request.as_ref().map_or(0, Context::id);
        all.open.insert(id, Open { fd: conn.raw_fd(), owner });
        drop(all);
        Ok(Box::new(Tracked { conn, id, sockets: Arc::clone(&sockets) }) as BoxStream)
    })
}
