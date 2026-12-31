use std::io;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use esm_runtime::metrics::{self, Counter};
use esm_runtime::os::RawFd;

use super::connslots::ConnSlots;
use super::tcplistener::is_aborted_conn;
use super::unix::{UnixListener as StdUnixListener, UnixStream, is_socket};
use super::{ConnMetrics, StatStream};

/// A unix socket listener gathering connection stats.
pub struct UnixListener {
    inner: StdUnixListener,
    addr: String,
    accepts: Arc<Counter>,
    accept_errors: Arc<Counter>,
    cm: ConnMetrics,
}

impl UnixListener {
    /// Listens on the socket file `addr`, removing a stale one. `name` is used in metrics.
    pub fn new(name: &str, addr: &str) -> Result<Self> {
        remove_previous_socket_file(addr)?;
        let inner = StdUnixListener::bind(addr).with_context(|| format!("listen unix {addr}"))?;
        let labels = format!("name={name:?}, addr={addr:?}");
        Ok(Self {
            inner,
            addr: addr.to_owned(),
            accepts: metrics::get_or_create_counter(&format!("vm_unixlistener_accepts_total{{{labels}}}")),
            accept_errors: metrics::get_or_create_counter(&format!(
                "vm_unixlistener_errors_total{{{labels}, type=\"accept\"}}"
            )),
            cm: ConnMetrics::new("vm_unixlistener", name, addr),
        })
    }

    #[cfg(unix)]
    pub(crate) fn raw_fd(&self) -> RawFd {
        std::os::fd::AsRawFd::as_raw_fd(&self.inner)
    }

    #[cfg(windows)]
    pub(crate) fn raw_fd(&self) -> RawFd {
        std::os::windows::io::AsRawSocket::as_raw_socket(&self.inner) as RawFd
    }

    pub fn addr(&self) -> &str {
        &self.addr
    }

    /// Accepts a connection. They are closed immediately while there are too many of them in the process.
    pub fn accept(&self) -> io::Result<StatStream<UnixStream>> {
        loop {
            let result = self.inner.accept();
            if is_aborted_conn(&result) {
                continue;
            }
            self.accepts.inc();
            let (conn, _) = result.inspect_err(|_| self.accept_errors.inc())?;
            if let Some(slots) = ConnSlots::acquire(1, &self.addr) {
                return Ok(StatStream::new(conn, &self.cm, slots));
            }
        }
    }
}

impl Drop for UnixListener {
    fn drop(&mut self) {
        // Go unlinks the socket file of a listener on close.
        let _ = std::fs::remove_file(&self.addr);
    }
}

fn remove_previous_socket_file(addr: &str) -> Result<()> {
    // Connecting to a regular file is refused too, so a typo in addr would unlink an unrelated file.
    if let Ok(meta) = std::fs::symlink_metadata(addr)
        && !is_socket(&meta)
    {
        bail!("file {addr:?} already exists and is not a socket");
    }
    match UnixStream::connect(addr) {
        Ok(_) => bail!("another process is already listening on {addr:?}"),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        // There is no listener, e.g. after an unclean shutdown.
        Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => {
            std::fs::remove_file(addr).context("cannot remove exist socket path")
        }
        Err(e) => Err(e).with_context(|| format!("cannot dial socket path {addr:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stale socket file, as left by an unclean shutdown.
    fn create_stale_socket(path: &str) {
        drop(StdUnixListener::bind(path).unwrap());
    }

    fn socket_temp_dir() -> tempfile::TempDir {
        // Socket paths are limited to 108 bytes, so fall back to /tmp for a long TMPDIR.
        let dir = tempfile::tempdir().unwrap();
        if dir.path().join("1.sock").as_os_str().len() < 100 {
            return dir;
        }
        tempfile::Builder::new().prefix("vm-unixlistener-").tempdir_in("/tmp").unwrap()
    }

    #[test]
    fn unix_listener_success() {
        let f = |addr: &str| {
            let _ln = UnixListener::new("unix_listener_success", addr).unwrap();
            std::fs::metadata(addr).unwrap();
        };
        let dir = socket_temp_dir();
        let path = |name: &str| dir.path().join(name).display().to_string();
        // Socket file does not exist.
        f(&path("1.sock"));
        // Socket file exists, no live listeners.
        create_stale_socket(&path("2.sock"));
        f(&path("2.sock"));
    }

    #[test]
    fn unix_listener_failure() {
        let f = |addr: &str| {
            assert!(UnixListener::new("unix_listener_failure", addr).is_err(), "{addr}");
            // Ensure file wasn't deleted.
            std::fs::metadata(addr).unwrap();
        };
        let dir = socket_temp_dir();
        let path = |name: &str| dir.path().join(name).display().to_string();

        #[cfg(unix)]
        // Must fail when existing socket file returns permissions denied error.
        // Root bypasses the permission checks.
        // SAFETY: geteuid has no preconditions.
        if unsafe { libc::geteuid() } != 0 {
            create_stale_socket(&path("1.sock"));
            std::fs::set_permissions(path("1.sock"), std::os::unix::fs::PermissionsExt::from_mode(0o111)).unwrap();
            f(&path("1.sock"));
        }

        // Socket file already has a listener.
        let ln = UnixListener::new("unix_listener_failure", &path("2.sock")).unwrap();
        f(&path("2.sock"));
        drop(ln);

        // Non-socket file exists at the socket path.
        std::fs::File::create(path("3.txt")).unwrap();
        f(&path("3.txt"));
    }
}
