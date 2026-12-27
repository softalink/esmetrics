use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

/// A connection: plain TCP, a unix socket, TLS or a wrapper around one of them.
pub trait Stream: Read + Write + Send {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()>;
    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()>;
    /// The underlying socket, for shutdown and readiness checks.
    fn raw_fd(&self) -> RawFd;
    /// Completes a TLS handshake before `deadline`, which bounds it as a whole and not just each
    /// read. Clears the socket timeouts. Does nothing for other streams.
    fn handshake(&mut self, _deadline: Instant) -> io::Result<()> {
        Ok(())
    }
    /// Whether a read returns data without waiting for the socket.
    fn has_buffered_data(&self) -> bool {
        false
    }
    /// Tells a TLS peer that nothing more will be sent. Best effort.
    fn close_notify(&mut self) {}
}

pub type BoxStream = Box<dyn Stream>;

macro_rules! socket_stream {
    ($t:ty) => {
        impl Stream for $t {
            fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
                <$t>::set_read_timeout(self, timeout)
            }
            fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
                <$t>::set_write_timeout(self, timeout)
            }
            fn raw_fd(&self) -> RawFd {
                self.as_raw_fd()
            }
        }
    };
}
socket_stream!(TcpStream);
socket_stream!(UnixStream);

impl<S: Stream + ?Sized> Stream for Box<S> {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        (**self).set_read_timeout(timeout)
    }
    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        (**self).set_write_timeout(timeout)
    }
    fn raw_fd(&self) -> RawFd {
        (**self).raw_fd()
    }
    fn handshake(&mut self, deadline: Instant) -> io::Result<()> {
        (**self).handshake(deadline)
    }
    fn has_buffered_data(&self) -> bool {
        (**self).has_buffered_data()
    }
    fn close_notify(&mut self) {
        (**self).close_notify();
    }
}

/// Enables TCP keep-alive probes every `period`.
pub(crate) fn set_keepalive(conn: &TcpStream, period: Duration) {
    let fd = conn.as_raw_fd();
    let secs = libc::c_int::try_from(period.as_secs()).unwrap_or(libc::c_int::MAX);
    let set = |level: libc::c_int, option: libc::c_int, value: libc::c_int| {
        // SAFETY: the value pointer and length describe a live c_int. Failures only disable keep-alive.
        unsafe {
            libc::setsockopt(fd, level, option, (&raw const value).cast(), size_of::<libc::c_int>() as libc::socklen_t)
        };
    };
    set(libc::SOL_SOCKET, libc::SO_KEEPALIVE, 1);
    set(libc::IPPROTO_TCP, libc::TCP_KEEPIDLE, secs);
    set(libc::IPPROTO_TCP, libc::TCP_KEEPINTVL, secs);
}

/// Shuts down both directions of a socket owned elsewhere, waking any thread blocked on it.
pub fn shutdown_fd(fd: RawFd) {
    // SAFETY: shutdown only takes the descriptor number; the caller keeps the socket open.
    unsafe { libc::shutdown(fd, libc::SHUT_RDWR) };
}

/// Shuts down the sending side of a socket owned elsewhere.
pub fn shutdown_write(fd: RawFd) {
    // SAFETY: shutdown only takes the descriptor number; the caller keeps the socket open.
    unsafe { libc::shutdown(fd, libc::SHUT_WR) };
}
