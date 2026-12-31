//! `lib/ingestserver/opentsdb`: telnet `put` and HTTP on one TCP port, and `put` over UDP.
use std::io::{self, Read, Write};
use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;
use std::time::Duration;

use esm_http::netutil::{BoxStream, Stream};
use esm_runtime::os::RawFd;
use esm_runtime::{errorf, infof};

use super::opentsdbhttp::{self, HttpConns};
use super::{ConnGuard, InsertHandler, TcpServer, UdpServer, counted_conn, must_listen, quoted};

/// The time for the first byte, which tells the protocol of the connection.
const FIRST_BYTE_TIMEOUT: Duration = Duration::from_secs(5);

/// A connection whose first byte has been read already.
struct PeekedConn {
    inner: BoxStream,
    first: Option<u8>,
}

impl PeekedConn {
    fn new(mut inner: BoxStream) -> io::Result<Self> {
        let mut first = [0];
        inner.set_read_timeout(Some(FIRST_BYTE_TIMEOUT))?;
        inner.read_exact(&mut first)?;
        inner.set_read_timeout(None)?;
        Ok(Self { inner, first: Some(first[0]) })
    }
}

impl Read for PeekedConn {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match (buf.first_mut(), self.first) {
            (Some(b), Some(first)) => {
                *b = first;
                self.first = None;
                Ok(1)
            }
            _ => self.inner.read(buf),
        }
    }
}

impl Write for PeekedConn {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl Stream for PeekedConn {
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

/// An OpenTSDB collector.
pub struct Server {
    addr: String,
    tcp: TcpServer,
    udp: UdpServer,
    http_conns: Arc<HttpConns>,
}

/// Starts an OpenTSDB collector on `addr`.
pub fn must_start(
    addr: &str,
    use_proxy_protocol: bool,
    telnet: &InsertHandler,
    http: opentsdbhttp::HttpHandler,
) -> Server {
    let (tcp, udp): (_, UdpSocket) = must_listen("OpenTSDB", "collector", "opentsdb", addr, use_proxy_protocol);
    let listen_addr = quoted(tcp.local_addr());
    let http_conns = Arc::new(HttpConns::default());
    let conns = Arc::clone(&http_conns);
    let serve_telnet = counted_conn("OpenTSDB", "opentsdb", Arc::clone(telnet));
    let serve = Arc::new(move |c: BoxStream, peer: SocketAddr, guard: ConnGuard| {
        let c = match PeekedConn::new(c) {
            Ok(c) => c,
            Err(e) => {
                errorf!(
                    "listenerSwitch: cannot read one byte from the underlying connection for {}: {}",
                    listen_addr,
                    e
                );
                return;
            }
        };
        // Assume that telnet requests start with `put`, and HTTP ones with `POST`.
        if c.first == Some(b'p') {
            let mut c: BoxStream = Box::new(c);
            // Unregisters the connection before `c` is closed.
            let _guard = guard;
            serve_telnet(&mut c, peer);
        } else {
            // From now on the connection is in `conns`.
            drop(guard);
            opentsdbhttp::serve_conn(c, peer, &conns, &http);
        }
    });
    Server {
        addr: quoted(addr),
        tcp: TcpServer::start(tcp, "opentsdb", serve),
        udp: UdpServer::start(udp, "OpenTSDB", "opentsdb", telnet),
        http_conns,
    }
}

impl Server {
    pub fn local_addr(&self) -> SocketAddr {
        self.tcp.listener.local_addr()
    }

    pub fn udp_local_addr(&self) -> io::Result<SocketAddr> {
        self.udp.socket.local_addr()
    }

    pub fn must_stop(self) {
        let local_addr = self.local_addr();
        let Self { addr, tcp, udp, http_conns } = self;
        infof!("stopping HTTP OpenTSDB server at {}...", quoted(local_addr));
        tcp.close_listener();
        http_conns.must_shutdown(local_addr);
        infof!("OpenTSDB HTTP server at {} has been stopped", quoted(local_addr));
        infof!("stopping TCP telnet OpenTSDB server at {}...", addr);
        infof!("stopping UDP OpenTSDB server at {}...", addr);
        tcp.close_conns();
        infof!("stopped TCP telnet OpenTSDB server at {}", addr);
        udp.stop();
        infof!("stopped UDP OpenTSDB server at {}", addr);
        infof!("TCP and UDP OpenTSDB servers at {} have been stopped", addr);
    }
}
