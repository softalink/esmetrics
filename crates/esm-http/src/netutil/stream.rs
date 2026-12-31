use std::io::{self, Read, Write};
use std::net::TcpStream;
#[cfg(unix)]
use std::os::fd::AsRawFd;
#[cfg(windows)]
use std::os::windows::io::AsRawSocket;
use std::time::{Duration, Instant};

use esm_runtime::os::RawFd;

use super::unix::UnixStream;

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
            #[cfg(unix)]
            fn raw_fd(&self) -> RawFd {
                self.as_raw_fd()
            }
            #[cfg(windows)]
            fn raw_fd(&self) -> RawFd {
                self.as_raw_socket() as RawFd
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
