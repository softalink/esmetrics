use std::io;
use std::net::{self, SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use esm_runtime::metrics::{self, Counter};
use esm_runtime::os::{self, RawFd};
use esm_runtime::{flag, warnf};
use rustls::{ServerConfig, ServerConnection};

use super::connslots::ConnSlots;
use super::{BoxStream, ConnMetrics, ProxyProtocolConn, StatStream, Stream, is_lone_port, is_tcp_v4_addr};
use crate::handshake::SocketConn;
use crate::tls::TlsStream;

flag!(
    ENABLE_TCP6: bool,
    "enableTCP6",
    false,
    "Whether to enable IPv6 for listening and dialing. By default, only IPv4 TCP and UDP are used"
);

static FORCE_TCP6: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Enables IPv6 for dialing and listening.
pub fn enable_ipv6() {
    FORCE_TCP6.store(true, std::sync::atomic::Ordering::Relaxed);
}

pub fn tcp6_enabled() -> bool {
    FORCE_TCP6.load(std::sync::atomic::Ordering::Relaxed) || *ENABLE_TCP6.get()
}

pub fn udp_network() -> &'static str {
    if tcp6_enabled() { "udp" } else { "udp4" }
}

pub fn tcp_network() -> &'static str {
    if tcp6_enabled() { "tcp" } else { "tcp4" }
}

/// A TCP listener gathering connection stats, optionally with proxy protocol and TLS.
pub struct TcpListener {
    pub(crate) inner: net::TcpListener,
    local_addr: SocketAddr,
    use_proxy_protocol: bool,
    tls: Option<Arc<ServerConfig>>,
    fds_per_conn: usize,
    accepts: Arc<Counter>,
    accept_errors: Arc<Counter>,
    cm: ConnMetrics,
}

/// Whether accepting failed because the client has already broken its connection. Windows reports this, while Linux returns
/// such a connection. As in Go, it isn't an error of the listener.
pub(super) fn is_aborted_conn<T>(result: &io::Result<T>) -> bool {
    const ERROR_NETNAME_DELETED: i32 = 64;
    cfg!(windows)
        && result.as_ref().is_err_and(|e| {
            e.kind() == io::ErrorKind::ConnectionReset || e.raw_os_error() == Some(ERROR_NETNAME_DELETED)
        })
}

/// Binds a socket to the first possible address with `bind_std`. `[::]` includes the IPv4 addresses, which isn't the default
/// on Windows.
#[cfg(windows)]
fn bind<T: From<socket2::Socket>>(
    addrs: &[SocketAddr],
    bind_std: impl Fn(&[SocketAddr]) -> io::Result<T>,
    kind: socket2::Type,
) -> io::Result<T> {
    let [addr @ SocketAddr::V6(v6)] = addrs else { return bind_std(addrs) };
    if !v6.ip().is_unspecified() {
        return bind_std(addrs);
    }
    let socket = socket2::Socket::new(socket2::Domain::IPV6, kind, None)?;
    socket.set_only_v6(false)?;
    socket.bind(&(*addr).into())?;
    if kind == socket2::Type::STREAM {
        socket.listen(128)?;
    }
    Ok(socket.into())
}

/// The addresses Go's `net.Listen` binds to: an empty host means all the addresses.
fn listen_addrs(addr: &str) -> io::Result<Vec<SocketAddr>> {
    let v6 = tcp6_enabled();
    let addr = match is_lone_port(addr) {
        true if v6 => format!("[::]{addr}"),
        true => format!("0.0.0.0{addr}"),
        false => addr.to_owned(),
    };
    let addrs: Vec<SocketAddr> = net::ToSocketAddrs::to_socket_addrs(&addr)?.filter(|a| v6 || a.is_ipv4()).collect();
    if addrs.is_empty() {
        return Err(io::Error::new(io::ErrorKind::AddrNotAvailable, "no suitable address found"));
    }
    Ok(addrs)
}

/// `net.ListenPacket(netutil.GetUDPNetwork(), addr)`.
pub fn listen_udp(addr: &str) -> io::Result<net::UdpSocket> {
    let addrs = listen_addrs(addr)?;
    #[cfg(windows)]
    return bind(&addrs, |addrs| net::UdpSocket::bind(addrs), socket2::Type::DGRAM);
    #[cfg(unix)]
    net::UdpSocket::bind(&addrs[..])
}

impl TcpListener {
    /// `name` is used in metrics and must be distinct for every listener.
    pub fn new(name: &str, addr: &str, use_proxy_protocol: bool, tls: Option<Arc<ServerConfig>>) -> io::Result<Self> {
        if !tcp6_enabled() && !is_lone_port(addr) && !is_tcp_v4_addr(addr) {
            warnf!(
                "listening address {addr:?} looks like IPv6, but IPv6 is disabled; the server will listen on IPv4 only. Pass -enableTCP6 command-line flag to enable IPv6 support"
            );
        }
        let addrs = listen_addrs(addr)?;
        #[cfg(windows)]
        let inner = bind(&addrs, |addrs| net::TcpListener::bind(addrs), socket2::Type::STREAM)?;
        #[cfg(unix)]
        let inner = net::TcpListener::bind(&addrs[..])?;
        let labels = format!("name={name:?}, addr={addr:?}");
        Ok(Self {
            local_addr: inner.local_addr()?,
            inner,
            use_proxy_protocol,
            tls,
            fds_per_conn: 1,
            accepts: metrics::get_or_create_counter(&format!("vm_tcplistener_accepts_total{{{labels}}}")),
            accept_errors: metrics::get_or_create_counter(&format!(
                "vm_tcplistener_errors_total{{{labels}, type=\"accept\"}}"
            )),
            cm: ConnMetrics::new("vm_tcplistener", name, addr),
        })
    }

    /// Sets how many file descriptors the server opens per connection, including the connection itself.
    pub fn with_fds_per_conn(self, fds_per_conn: usize) -> Self {
        Self { fds_per_conn, ..self }
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    #[cfg(unix)]
    pub(crate) fn raw_fd(&self) -> RawFd {
        std::os::fd::AsRawFd::as_raw_fd(&self.inner)
    }

    #[cfg(windows)]
    pub(crate) fn raw_fd(&self) -> RawFd {
        std::os::windows::io::AsRawSocket::as_raw_socket(&self.inner) as RawFd
    }

    /// Wakes the thread blocked in [`accept`](Self::accept), which must check then whether to stop: it may get a last
    /// connection.
    pub fn shutdown(&self) {
        os::shutdown_listener(self.raw_fd());
    }

    /// Accepts a connection. Nothing is read from it, so that a slow client can't stall the listener.
    ///
    /// Connections are closed immediately while there are too many of them in the process.
    pub fn accept(&self) -> io::Result<Accepted> {
        let (conn, peer, slots) = loop {
            let result = self.inner.accept();
            if is_aborted_conn(&result) {
                continue;
            }
            self.accepts.inc();
            let (conn, peer) = result.inspect_err(|_| self.accept_errors.inc())?;
            if let Some(slots) = ConnSlots::acquire(self.fds_per_conn, &self.local_addr) {
                break (conn, peer, slots);
            }
        };
        let _ = conn.set_nodelay(true);
        os::set_keepalive(&conn, Duration::from_secs(15));
        Ok(Accepted {
            stream: StatStream::new(conn, &self.cm, slots),
            peer,
            use_proxy_protocol: self.use_proxy_protocol,
            tls: self.tls.clone(),
        })
    }
}

/// An accepted TCP connection which still needs its protocol layers.
pub struct Accepted {
    stream: StatStream<TcpStream>,
    peer: SocketAddr,
    use_proxy_protocol: bool,
    tls: Option<Arc<ServerConfig>>,
}

impl Accepted {
    pub fn raw_fd(&self) -> RawFd {
        self.stream.raw_fd()
    }

    /// The address of the connection itself, which is the proxy with the proxy protocol.
    pub fn peer_addr(&self) -> SocketAddr {
        self.peer
    }

    /// Returns the connection for an RPC. Listeners for RPCs have no proxy protocol and no TLS.
    pub fn into_socket_conn(self) -> SocketConn {
        let (stream, stats) = self.stream.into_parts();
        SocketConn::with_stats(stream, Some(stats))
    }

    /// Adds proxy protocol and TLS, returning the connection and the client address.
    /// Reads the proxy protocol header, so this belongs to the connection thread.
    pub fn into_stream(self) -> io::Result<(BoxStream, SocketAddr)> {
        let (stream, peer): (BoxStream, SocketAddr) = if self.use_proxy_protocol {
            let mut conn = ProxyProtocolConn::new(self.stream, self.peer);
            let remote = conn.remote_addr();
            (Box::new(conn), remote)
        } else {
            (Box::new(self.stream), self.peer)
        };
        let Some(config) = self.tls else { return Ok((stream, peer)) };
        let conn = ServerConnection::new(config).map_err(io::Error::other)?;
        Ok((Box::new(TlsStream(rustls::StreamOwned::new(conn, stream))), peer))
    }
}
