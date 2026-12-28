//! `tcpdialer.go`: the dialer for the connections between the nodes of a cluster.
use std::os::fd::AsRawFd;
use std::sync::Arc;
use std::time::Duration;

use vm_runtime::metrics::{Counter, Set};

use super::statconn::{ConnMetrics, ConnStats};
use super::{DialError, dial_tcp};
use crate::handshake::SocketConn;

/// Keep-alive probes are sent this often over the established connections.
const KEEP_ALIVE_PERIOD: Duration = Duration::from_secs(1);

/// Stands in for no timeout.
const MAX_DIAL_TIMEOUT: Duration = Duration::from_secs(24 * 3600);

/// Dials a fixed address and gathers stats of the connections.
pub struct TcpDialer {
    addr: String,
    dial_timeout: Duration,
    user_timeout: Duration,
    dials: Arc<Counter>,
    dial_errors: Arc<Counter>,
    cm: ConnMetrics,
}

impl TcpDialer {
    /// `name` is used in the metrics registered at `ms`. The pair of `name` and `addr` must be unique there.
    ///
    /// `user_timeout` limits the time which sent data may stay unacknowledged. Zero means the default of the system.
    pub fn new(ms: &Set, name: &str, addr: &str, dial_timeout: Duration, user_timeout: Duration) -> Self {
        let labels = format!("name={name:?}, addr={addr:?}");
        Self {
            addr: addr.to_owned(),
            dial_timeout: if dial_timeout.is_zero() { MAX_DIAL_TIMEOUT } else { dial_timeout },
            user_timeout,
            dials: ms.new_counter(&format!("vm_tcpdialer_dials_total{{{labels}}}")),
            dial_errors: ms.new_counter(&format!("vm_tcpdialer_errors_total{{{labels}, type=\"dial\"}}")),
            cm: ConnMetrics::new_in(ms, "vm_tcpdialer", name, addr),
        }
    }

    /// Establishes a new connection.
    pub fn dial(&self) -> Result<SocketConn, DialError> {
        self.dials.inc();
        let conn = dial_tcp(&self.addr, self.dial_timeout).inspect_err(|_| self.dial_errors.inc())?;
        super::stream::set_keepalive(&conn, KEEP_ALIVE_PERIOD);
        if !self.user_timeout.is_zero() {
            set_user_timeout(&conn, self.user_timeout).map_err(|source| {
                self.dial_errors.inc();
                DialError { network: super::tcp_network(), addr: Some(self.addr.clone()), source }
            })?;
        }
        Ok(SocketConn::with_stats(conn, Some(ConnStats::new(&self.cm, None))))
    }

    /// The dialed address.
    pub fn addr(&self) -> &str {
        &self.addr
    }
}

/// Sets `TCP_USER_TIMEOUT`. Unlike Go, this is done after connecting, which has its own timeout.
fn set_user_timeout(conn: &std::net::TcpStream, timeout: Duration) -> std::io::Result<()> {
    let millis = libc::c_int::try_from(timeout.as_millis()).unwrap_or(libc::c_int::MAX);
    // SAFETY: the value pointer and length describe a live c_int, and the descriptor is open.
    let result = unsafe {
        libc::setsockopt(
            conn.as_raw_fd(),
            libc::IPPROTO_TCP,
            libc::TCP_USER_TIMEOUT,
            (&raw const millis).cast(),
            size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    if result == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    use super::*;
    use crate::handshake::Conn;

    #[test]
    fn counts_dials_and_traffic() {
        let ln = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = ln.local_addr().unwrap().to_string();
        let ms = Set::new();
        let d = TcpDialer::new(&ms, "test", &addr, Duration::from_secs(5), Duration::from_secs(3));
        let has = |metric: &str, extra: &str, value: u32| {
            let mut page = String::new();
            ms.write_prometheus(&mut page);
            let line = format!("vm_tcpdialer_{metric}{{name=\"test\", addr=\"{addr}\"{extra}}} {value}\n");
            assert!(page.contains(&line), "missing {line} in\n{page}");
        };

        let c = d.dial().unwrap();
        let (mut peer, _) = ln.accept().unwrap();
        assert_eq!(c.write(b"abc").unwrap(), 3);
        peer.read_exact(&mut [0; 3]).unwrap();
        peer.write_all(b"defg").unwrap();
        assert_eq!(c.read(&mut [0; 10]).unwrap(), 4);
        has("dials_total", "", 1);
        has("conns", "", 1);
        has("written_bytes_total", "", 3);
        has("read_bytes_total", "", 4);
        drop(c);
        has("conns", "", 0);

        // Nobody listens there anymore.
        drop(ln);
        assert!(d.dial().is_err());
        has("dials_total", "", 2);
        has("errors_total", ", type=\"dial\"", 1);
    }
}
