//! An accepted connection whose pending read can be interrupted from another thread, which Go does
//! by moving the read deadline to the past.
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::Duration;

use parking_lot::Mutex;
use vm_http::handshake::Conn;
use vm_http::netutil::BoxStream;
use vm_runtime::clock;
use vm_runtime::os::{self, POLLIN, PollFd, RawFd, Waker};

pub(super) struct ServerConn {
    /// A second descriptor of the connection, for waiting for data and for closing it.
    socket: TcpStream,
    /// Reads are made only when data is there, so they don't hold the lock against writes.
    stream: Mutex<BoxStream>,
    peer: String,
    waker: Waker,
    interrupted: AtomicBool,
    /// On `clock::monotonic_nanos`; 0 stands for none.
    read_deadline: AtomicI64,
}

fn timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "i/o timeout")
}

impl ServerConn {
    pub(super) fn new(stream: BoxStream, peer: String) -> io::Result<Self> {
        // SAFETY: the descriptor is open while `stream` is alive, which outlives the call.
        let socket = unsafe { os::dup_tcp(stream.raw_fd()) }?;
        Ok(Self {
            socket,
            stream: Mutex::new(stream),
            peer,
            waker: Waker::new()?,
            interrupted: AtomicBool::new(false),
            read_deadline: AtomicI64::new(0),
        })
    }

    pub(super) fn fd(&self) -> RawFd {
        os::tcp_fd(&self.socket)
    }

    /// Fails the pending and the following reads until [`Self::resume`].
    pub(super) fn interrupt(&self) {
        self.interrupted.store(true, Ordering::SeqCst);
        self.waker.wake();
    }

    pub(super) fn resume(&self) {
        if self.interrupted.swap(false, Ordering::SeqCst) {
            self.waker.clear();
        }
    }

    /// Waits until the socket has data, the end of the stream or an error.
    fn wait_readable(&self) -> io::Result<()> {
        loop {
            if self.interrupted.load(Ordering::SeqCst) {
                return Err(timeout());
            }
            let timeout = match self.read_deadline.load(Ordering::Acquire) {
                0 => None,
                deadline => {
                    let left = deadline.saturating_sub(clock::monotonic_nanos());
                    if left <= 0 {
                        return Err(timeout());
                    }
                    Some(Duration::from_millis(left.unsigned_abs() / 1_000_000 + 1))
                }
            };
            let pollfd = |fd| PollFd { fd, events: POLLIN, revents: 0 };
            let mut fds = [pollfd(self.fd()), pollfd(self.waker.fd())];
            if let Err(err) = os::poll(&mut fds, timeout) {
                if err.kind() != io::ErrorKind::Interrupted {
                    return Err(err);
                }
            } else if fds[0].revents != 0 && !self.interrupted.load(Ordering::SeqCst) {
                return Ok(());
            }
        }
    }
}

impl Conn for ServerConn {
    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        self.wait_readable()?;
        self.stream.lock().read(buf)
    }

    fn write(&self, buf: &[u8]) -> io::Result<usize> {
        self.stream.lock().write(buf)
    }

    fn flush(&self) -> io::Result<()> {
        self.stream.lock().flush()
    }

    fn set_read_deadline(&self, deadline: Option<i64>) -> io::Result<()> {
        self.read_deadline.store(deadline.unwrap_or(0), Ordering::Release);
        Ok(())
    }

    /// Writes have no deadline.
    fn set_write_deadline(&self, _deadline: Option<i64>) -> io::Result<()> {
        Ok(())
    }

    fn close(&self) {
        let _ = self.socket.shutdown(Shutdown::Both);
    }

    fn remote_addr(&self) -> String {
        self.peer.clone()
    }
}
