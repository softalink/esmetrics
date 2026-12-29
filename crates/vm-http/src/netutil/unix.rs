//! Unix sockets, which the standard library has only for Unix. Windows supports them, too.
#[cfg(unix)]
pub use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(windows)]
pub use windows::{UnixListener, UnixStream};

/// Whether `meta` belongs to the file of a socket.
#[cfg(unix)]
pub(super) fn is_socket(meta: &std::fs::Metadata) -> bool {
    std::os::unix::fs::FileTypeExt::is_socket(&meta.file_type())
}

/// Whether `meta` may belong to the file of a socket: these are neither regular files nor symlinks, but reparse points.
#[cfg(windows)]
pub(super) fn is_socket(meta: &std::fs::Metadata) -> bool {
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    std::os::windows::fs::MetadataExt::file_attributes(meta) & FILE_ATTRIBUTE_REPARSE_POINT != 0 && !meta.is_symlink()
}

#[cfg(windows)]
mod windows {
    use std::io::{self, Read, Write};
    use std::os::windows::io::{AsRawSocket, RawSocket};
    use std::path::Path;
    use std::time::Duration;

    use socket2::{Domain, SockAddr, Socket, Type};

    /// The system counts in milliseconds, and zero means no timeout.
    fn rounded_up(timeout: Option<Duration>) -> Option<Duration> {
        timeout.map(|t| t.max(Duration::from_millis(1)))
    }

    /// A connection over a unix socket.
    #[derive(Debug)]
    pub struct UnixStream(Socket);

    impl UnixStream {
        pub fn connect(path: impl AsRef<Path>) -> io::Result<Self> {
            let addr = SockAddr::unix(path.as_ref())?;
            // The system reports a missing file as a refused connection.
            std::fs::symlink_metadata(path)?;
            let socket = Socket::new(Domain::UNIX, Type::STREAM, None)?;
            socket.connect(&addr)?;
            Ok(Self(socket))
        }

        /// Returns two connected streams.
        #[cfg(test)]
        pub fn pair() -> io::Result<(Self, Self)> {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("pair.sock");
            let listener = UnixListener::bind(&path)?;
            let client = Self::connect(&path)?;
            Ok((client, listener.accept()?.0))
        }

        pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
            self.0.set_read_timeout(rounded_up(timeout))
        }

        pub fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
            self.0.set_write_timeout(rounded_up(timeout))
        }
    }

    impl Read for UnixStream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read(buf)
        }
    }

    impl Write for UnixStream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.write(buf)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl AsRawSocket for UnixStream {
        fn as_raw_socket(&self) -> RawSocket {
            self.0.as_raw_socket()
        }
    }

    #[derive(Debug)]
    pub struct UnixListener(Socket);

    impl UnixListener {
        pub fn bind(path: impl AsRef<Path>) -> io::Result<Self> {
            let socket = Socket::new(Domain::UNIX, Type::STREAM, None)?;
            socket.bind(&SockAddr::unix(path)?)?;
            socket.listen(128)?;
            Ok(Self(socket))
        }

        pub fn accept(&self) -> io::Result<(UnixStream, SockAddr)> {
            let (socket, addr) = self.0.accept()?;
            Ok((UnixStream(socket), addr))
        }
    }

    impl AsRawSocket for UnixListener {
        fn as_raw_socket(&self) -> RawSocket {
            self.0.as_raw_socket()
        }
    }
}
