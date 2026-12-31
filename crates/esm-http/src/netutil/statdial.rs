//! Dialers: `DialMaybeSRV` and `NewStatDialFunc`.
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, Instant};

use esm_runtime::metrics::{self, Counter};
use esm_runtime::os::{self, RawFd};

use super::{BoxStream, Stream, dns, is_tcp_v4_addr, tcp_network, tcp6_enabled};

/// Why a connection couldn't be established.
#[derive(Debug)]
pub struct DialError {
    pub network: &'static str,
    /// The dialed address, if it was resolved.
    pub addr: Option<String>,
    pub source: io::Error,
}

impl std::fmt::Display for DialError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "dial {}", self.network)?;
        if let Some(addr) = &self.addr {
            write!(f, " {addr}")?;
        }
        write!(f, ": {}", self.source)?;
        // The hint of Go's stat dialer.
        if self.network == "tcp4" && !tcp6_enabled() && self.addr.as_deref().is_some_and(|a| !is_tcp_v4_addr(a)) {
            f.write_str("; try -enableTCP6 command-line flag for dialing ipv6 addresses")?;
        }
        Ok(())
    }
}

impl std::error::Error for DialError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        // The text above holds the direct cause already.
        self.source.source()
    }
}

/// Connects to `addr` within `timeout`.
pub type DialFunc = Arc<dyn Fn(&str, Duration) -> Result<BoxStream, DialError> + Send + Sync>;

/// Whether `err` comes from dialing a unix socket.
pub fn is_unix_socket_dial_error(mut err: Option<&(dyn std::error::Error + 'static)>) -> bool {
    while let Some(e) = err {
        if let Some(d) = e.downcast_ref::<DialError>() {
            return d.network == "unix" && d.addr.is_some();
        }
        err = e.source();
    }
    false
}

/// Dials a `host:port` address over TCP, honoring `-enableTCP6`, with TCP keep-alive.
pub fn dial_tcp(addr: &str, timeout: Duration) -> Result<TcpStream, DialError> {
    let network = tcp_network();
    let error = |source| DialError { network, addr: Some(addr.to_owned()), source };
    let deadline = Instant::now() + timeout;
    let addrs: Vec<SocketAddr> =
        addr.to_socket_addrs().map_err(error)?.filter(|a| tcp6_enabled() || a.is_ipv4()).collect();
    let mut last = io::Error::new(io::ErrorKind::AddrNotAvailable, "no suitable address found");
    for a in addrs {
        let left = deadline.saturating_duration_since(Instant::now()).max(Duration::from_millis(1));
        match TcpStream::connect_timeout(&a, left) {
            Ok(conn) => {
                let _ = conn.set_nodelay(true);
                os::set_keepalive(&conn, Duration::from_secs(30));
                return Ok(conn);
            }
            Err(e) => last = e,
        }
    }
    Err(error(last))
}

/// Dials `addr`; `srv+name` is resolved through DNS SRV records to a random target.
pub fn dial_maybe_srv(addr: &str, timeout: Duration) -> Result<BoxStream, DialError> {
    let Some(name) = addr.strip_prefix("srv+") else {
        return dial_tcp(addr, timeout).map(|c| Box::new(c) as BoxStream);
    };
    // The port is resolved by the lookup.
    let name = name.split(':').next().unwrap_or(name);
    let error = |msg: String| DialError {
        network: tcp_network(),
        addr: None,
        source: io::Error::new(io::ErrorKind::NotFound, msg),
    };
    let records =
        dns::resolver().lookup_srv(name).map_err(|e| error(format!("cannot resolve SRV addr {name}: {e}")))?;
    if records.is_empty() {
        return Err(error(format!("missing SRV records for {name}")));
    }
    let r = &records[rand::random_range(0..records.len())];
    dial_tcp(&format!("{}:{}", r.target, r.port), timeout).map(|c| Box::new(c) as BoxStream)
}

struct StatDial {
    dials: Arc<Counter>,
    dial_errors: Arc<Counter>,
    conns: Arc<AtomicI64>,
    reads: Arc<Counter>,
    writes: Arc<Counter>,
    read_errors: Arc<Counter>,
    write_errors: Arc<Counter>,
    bytes_read: Arc<Counter>,
    bytes_written: Arc<Counter>,
}

/// Wraps `dial` with the `<prefix>_dials_total` and `<prefix>_conn_*` metrics.
pub fn new_stat_dial_func(metric_prefix: &str, dial: DialFunc) -> DialFunc {
    let c = |name: &str| metrics::get_or_create_counter(&format!("{metric_prefix}_{name}"));
    let stats = Arc::new(StatDial {
        dials: c("dials_total"),
        dial_errors: c("dial_errors_total"),
        conns: super::statconn::conns_gauge(format!("{metric_prefix}_conns")),
        reads: c("conn_reads_total"),
        writes: c("conn_writes_total"),
        read_errors: c("conn_read_errors_total"),
        write_errors: c("conn_write_errors_total"),
        bytes_read: c("conn_bytes_read_total"),
        bytes_written: c("conn_bytes_written_total"),
    });
    Arc::new(move |addr, timeout| {
        let result = dial(addr, timeout);
        stats.dials.inc();
        match result {
            Ok(inner) => {
                stats.conns.fetch_add(1, Ordering::Relaxed);
                Ok(Box::new(StatDialStream { inner, stats: Arc::clone(&stats) }) as BoxStream)
            }
            Err(e) => {
                stats.dial_errors.inc();
                Err(e)
            }
        }
    })
}

struct StatDialStream {
    inner: BoxStream,
    stats: Arc<StatDial>,
}

impl Drop for StatDialStream {
    fn drop(&mut self) {
        self.stats.conns.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Read for StatDialStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let result = self.inner.read(buf);
        self.stats.reads.inc();
        match &result {
            Ok(n) => self.stats.bytes_read.add(*n as u64),
            Err(_) => self.stats.read_errors.inc(),
        }
        result
    }
}

impl Write for StatDialStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let result = self.inner.write(buf);
        self.stats.writes.inc();
        match &result {
            Ok(n) => self.stats.bytes_written.add(*n as u64),
            Err(_) => self.stats.write_errors.inc(),
        }
        result
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl Stream for StatDialStream {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.inner.set_read_timeout(timeout)
    }
    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.inner.set_write_timeout(timeout)
    }
    fn raw_fd(&self) -> RawFd {
        self.inner.raw_fd()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_unix_socket_dial_error() {
        let f = |err: Option<&(dyn std::error::Error + 'static)>, want: bool| {
            assert_eq!(super::is_unix_socket_dial_error(err), want, "{err:?}");
        };
        let dial = |network, addr: Option<&str>| DialError {
            network,
            addr: addr.map(str::to_owned),
            source: io::Error::other("dial error"),
        };
        let err_dial = io::Error::other("dial error");
        f(None, false);
        f(Some(&err_dial), false);
        f(Some(&dial("unix", None)), false);
        f(Some(&dial("tcp", Some(":0"))), false);

        let err_unix = dial("unix", Some("exporter.sock"));
        f(Some(&err_unix), true);
        let wrapped = anyhow::Error::new(err_unix).context("wrapped error");
        f(Some(wrapped.as_ref()), true);
    }
}
