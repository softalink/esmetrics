//! An accepted connection which can be read and written by different threads, and whose reads can be made not to wait.
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::Duration;

use esm_http::handshake::Conn;
use esm_http::netutil::BoxStream;
use esm_runtime::clock;
use esm_runtime::os::{self, POLLIN, PollFd, RawFd};
use parking_lot::Mutex;

pub(super) struct ServerConn {
    /// A second descriptor of the connection, for waiting for data and for closing it.
    socket: TcpStream,
    /// Reads are made only when data is there, so they don't hold the lock against writes.
    stream: Mutex<BoxStream>,
    peer: String,
    nonblocking_reads: AtomicBool,
    /// Whether [`Conn::read`] has data, but a write holds the lock.
    read_wanted: AtomicBool,
    /// Whether the server is being stopped.
    stopping: Arc<AtomicBool>,
    /// On `clock::monotonic_nanos`; 0 stands for none.
    read_deadline: AtomicI64,
}

/// How long to wait for data on Windows before looking at `stopping`.
const MAX_POLL: Duration = Duration::from_millis(200);

/// How long a write lets a reader go first. Longer than the pause between two looks at the connection.
const MAX_READER_WAIT_MS: u32 = 50;

fn timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "i/o timeout")
}

impl ServerConn {
    pub(super) fn new(stream: BoxStream, peer: String, stopping: Arc<AtomicBool>) -> io::Result<Self> {
        // SAFETY: the descriptor is open while `stream` is alive, which outlives the call.
        let socket = unsafe { os::dup_tcp(stream.raw_fd()) }?;
        Ok(Self {
            socket,
            stream: Mutex::new(stream),
            peer,
            nonblocking_reads: AtomicBool::new(false),
            read_wanted: AtomicBool::new(false),
            stopping,
            read_deadline: AtomicI64::new(0),
        })
    }

    pub(super) fn fd(&self) -> RawFd {
        os::tcp_fd(&self.socket)
    }

    /// Whether reads fail with a timeout instead of waiting for data.
    pub(super) fn set_nonblocking_reads(&self, nonblocking: bool) {
        self.nonblocking_reads.store(nonblocking, Ordering::SeqCst);
        self.read_wanted.store(false, Ordering::SeqCst);
    }

    /// Waits until the socket has data, the end of the stream or an error.
    fn wait_readable(&self) -> io::Result<()> {
        loop {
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
            if self.stopping.load(Ordering::SeqCst) {
                return Ok(());
            }
            // Windows doesn't tell a poll which starts later that the connection was shut down here.
            let timeout = if cfg!(windows) { Some(timeout.map_or(MAX_POLL, |t| t.min(MAX_POLL))) } else { timeout };
            match os::poll(&mut [PollFd { fd: self.fd(), events: POLLIN, revents: 0 }], timeout) {
                Ok(0) => {}
                Ok(_) => return Ok(()),
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) => return Err(err),
            }
        }
    }

    fn read_if_ready(&self, buf: &mut [u8]) -> io::Result<usize> {
        let mut fds = [PollFd { fd: self.fd(), events: POLLIN, revents: 0 }];
        if os::poll(&mut fds, Some(Duration::ZERO))? == 0 {
            return Err(timeout());
        }
        // A client which doesn't read its response may block a write for long.
        let stream = self.stream.try_lock();
        self.read_wanted.store(stream.is_none(), Ordering::SeqCst);
        stream.ok_or_else(timeout)?.read(buf)
    }
}

impl Conn for ServerConn {
    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        if self.stopping.load(Ordering::SeqCst) {
            return Ok(0);
        }
        if self.nonblocking_reads.load(Ordering::SeqCst) {
            return self.read_if_ready(buf);
        }
        self.wait_readable()?;
        // Shut down, but the system may not know it yet.
        if self.stopping.load(Ordering::SeqCst) {
            return Ok(0);
        }
        self.stream.lock().read(buf)
    }

    fn write(&self, buf: &[u8]) -> io::Result<usize> {
        // The client has sent something during the response, which is rare. Large responses leave the lock free only for
        // moments, in which the reader would hardly ever come.
        for _ in 0..MAX_READER_WAIT_MS {
            if !self.read_wanted.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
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
        os::shutdown_fd(self.fd());
    }

    fn remote_addr(&self) -> String {
        self.peer.clone()
    }
}
