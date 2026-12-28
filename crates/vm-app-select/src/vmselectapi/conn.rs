//! An accepted connection whose pending read can be interrupted from another thread, which Go does
//! by moving the read deadline to the past.
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::os::fd::{AsRawFd, BorrowedFd};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use parking_lot::Mutex;
use vm_http::handshake::Conn;
use vm_http::netutil::BoxStream;
use vm_runtime::clock;

pub(super) struct ServerConn {
    /// A second descriptor of the connection, for waiting for data and for closing it.
    socket: Arc<TcpStream>,
    /// Reads are made only when data is there, so they don't hold the lock against writes.
    stream: Mutex<BoxStream>,
    peer: String,
    wake_rx: UnixStream,
    wake_tx: UnixStream,
    interrupted: AtomicBool,
    /// On `clock::monotonic_nanos`; 0 stands for none.
    read_deadline: AtomicI64,
}

fn timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "i/o timeout")
}

impl ServerConn {
    pub(super) fn new(stream: BoxStream, peer: String) -> io::Result<Self> {
        // SAFETY: the descriptor is open while `stream` is alive, which outlives the borrow.
        let fd = unsafe { BorrowedFd::borrow_raw(stream.raw_fd()) };
        let socket = Arc::new(TcpStream::from(fd.try_clone_to_owned()?));
        let (wake_rx, wake_tx) = UnixStream::pair()?;
        Ok(Self {
            socket,
            stream: Mutex::new(stream),
            peer,
            wake_rx,
            wake_tx,
            interrupted: AtomicBool::new(false),
            read_deadline: AtomicI64::new(0),
        })
    }

    pub(super) fn socket(&self) -> &Arc<TcpStream> {
        &self.socket
    }

    /// Fails the pending and the following reads until [`Self::resume`].
    pub(super) fn interrupt(&self) {
        self.interrupted.store(true, Ordering::SeqCst);
        // A single byte always fits into the empty buffer of the pair.
        let _ = (&self.wake_tx).write(&[0]);
    }

    pub(super) fn resume(&self) {
        if self.interrupted.swap(false, Ordering::SeqCst) {
            let _ = (&self.wake_rx).read(&mut [0]);
        }
    }

    /// Waits until the socket has data, the end of the stream or an error.
    fn wait_readable(&self) -> io::Result<()> {
        loop {
            if self.interrupted.load(Ordering::SeqCst) {
                return Err(timeout());
            }
            let millis = match self.read_deadline.load(Ordering::Acquire) {
                0 => -1,
                deadline => {
                    let left = deadline.saturating_sub(clock::monotonic_nanos());
                    if left <= 0 {
                        return Err(timeout());
                    }
                    i32::try_from(left / 1_000_000 + 1).unwrap_or(i32::MAX)
                }
            };
            let pollfd = |fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
            let mut fds = [pollfd(self.socket.as_raw_fd()), pollfd(self.wake_rx.as_raw_fd())];
            // SAFETY: `fds` holds two valid pollfd structs.
            let n = unsafe { libc::poll(fds.as_mut_ptr(), 2, millis) };
            if n < 0 {
                let err = io::Error::last_os_error();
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
