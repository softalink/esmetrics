//! `lib/ingestserver`: TCP and UDP servers of the ingestion protocols.
mod conns_map;
pub mod graphite;
pub mod influx;
pub mod opentsdb;
pub mod opentsdbhttp;

use std::fmt::Display;
use std::io::{self, Read};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::os::fd::{BorrowedFd, RawFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use vm_http::netutil::{Accepted, BoxStream, TcpListener, listen_udp, report_conn_without_thread};
use vm_runtime::gofmt::Quoted;
use vm_runtime::metrics::{Counter, get_or_create_counter};
use vm_runtime::{cgroup, clock, errorf, fatalf, infof};

pub use conns_map::{ConnGuard, ConnsMap};

/// Handles the data of a TCP connection or of a UDP packet.
pub type InsertHandler = Arc<dyn Fn(&mut dyn Read) -> anyhow::Result<()> + Send + Sync>;

/// Go's `%q` of an address.
fn quoted(v: impl Display) -> String {
    Quoted(&v.to_string()).to_string()
}

/// `vm_ingestserver_requests_total` and `vm_ingestserver_request_errors_total`.
struct Counters {
    requests: Arc<Counter>,
    errors: Arc<Counter>,
}

impl Counters {
    fn new(protocol: &str, net: &str) -> Self {
        let labels = format!("{{type=\"{protocol}\", name=\"write\", net=\"{net}\"}}");
        Self {
            requests: get_or_create_counter(&format!("vm_ingestserver_requests_total{labels}")),
            errors: get_or_create_counter(&format!("vm_ingestserver_request_errors_total{labels}")),
        }
    }
}

inventory::submit! {
    // Shown at `/metrics` also when the servers are disabled.
    vm_runtime::metrics::Init(|| {
        for protocol in ["graphite", "influx", "opentsdb"] {
            Counters::new(protocol, "tcp");
            Counters::new(protocol, "udp");
        }
        Counters::new("opentsdbhttp", "tcp");
    })
}

/// The local address of the socket, for error messages.
fn local_addr_of(fd: RawFd) -> String {
    // SAFETY: the caller owns the open connection with this descriptor.
    let socket = unsafe { BorrowedFd::borrow_raw(fd) };
    let addr = socket.try_clone_to_owned().and_then(|fd| std::net::TcpStream::from(fd).local_addr());
    addr.map(|a| a.to_string()).unwrap_or_default()
}

/// An accepted connection, registered until it is closed.
struct Conn {
    // Dropped before the connection.
    guard: ConnGuard,
    accepted: Accepted,
}

/// Serves one TCP connection from the given client. The guard must be dropped before the stream.
type ServeConn = Arc<dyn Fn(BoxStream, SocketAddr, ConnGuard) + Send + Sync>;

/// The TCP connections being served by the servers of this module.
static ACTIVE_CONNS: AtomicUsize = AtomicUsize::new(0);

/// Counts a connection until it is dropped.
struct ActiveConn;

impl ActiveConn {
    fn new() -> Self {
        ACTIVE_CONNS.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

impl Drop for ActiveConn {
    fn drop(&mut self) {
        ACTIVE_CONNS.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Waits until the data of the clients which have closed their TCP connections is processed, up to `max_wait`.
///
/// Line protocols have no responses, so a client can't know when this happens. Clients which keep their connections open make this wait for `max_wait`.
pub fn wait_for_closed_conns(max_wait: Duration) {
    const STEP: Duration = Duration::from_millis(5);
    let deadline = Instant::now() + max_wait;
    loop {
        // The first step gives new connections the time to be accepted.
        clock::sleep(STEP);
        if ACTIVE_CONNS.load(Ordering::SeqCst) == 0 || Instant::now() >= deadline {
            return;
        }
    }
}

/// Accepts connections until the listener is shut down, serving each in its own thread.
fn accept_loop(ln: &TcpListener, conns: &Arc<ConnsMap>, stopping: &AtomicBool, name: &str, serve: &ServeConn) {
    let mut threads: Vec<JoinHandle<()>> = Vec::new();
    loop {
        let accepted = ln.accept();
        if stopping.load(Ordering::SeqCst) {
            break;
        }
        let accepted = match accepted {
            Ok(c) => c,
            Err(e) => {
                errorf!("{}: temporary error when listening for TCP addr {}: {}", name, quoted(ln.local_addr()), e);
                clock::sleep(Duration::from_secs(1));
                continue;
            }
        };
        let Some(guard) = conns.add(accepted.raw_fd(), accepted.peer_addr()) else { break };
        let conn = Conn { guard, accepted };
        let active = ActiveConn::new();
        let serve = Arc::clone(serve);
        threads.retain(|t| !t.is_finished());
        let thread = std::thread::Builder::new().spawn(move || {
            let Conn { guard, accepted } = conn;
            // Only TLS can fail here, and these servers don't use it.
            if let Ok((stream, peer)) = accepted.into_stream() {
                serve(stream, peer, guard);
            }
            drop(active);
        });
        match thread {
            Ok(t) => threads.push(t),
            Err(e) => report_conn_without_thread(format_args!("the {name} server"), &e),
        }
    }
    for t in threads {
        // A panic in a connection thread has already been reported by the panic hook.
        let _ = t.join();
    }
}

/// A TCP listener with the thread accepting its connections.
struct TcpServer {
    listener: Arc<TcpListener>,
    stopping: Arc<AtomicBool>,
    conns: Arc<ConnsMap>,
    thread: JoinHandle<()>,
}

impl TcpServer {
    fn start(listener: TcpListener, protocol: &'static str, serve: ServeConn) -> Self {
        let listener = Arc::new(listener);
        let stopping = Arc::new(AtomicBool::new(false));
        let conns = ConnsMap::new(protocol);
        let thread = {
            let (ln, stopping, conns) = (Arc::clone(&listener), Arc::clone(&stopping), Arc::clone(&conns));
            std::thread::spawn(move || accept_loop(&ln, &conns, &stopping, protocol, &serve))
        };
        Self { listener, stopping, conns, thread }
    }

    /// Stops accepting connections. The accepted ones go on.
    fn close_listener(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        self.listener.shutdown();
    }

    /// Closes the connections and waits for their threads.
    fn close_conns(self) {
        self.conns.close_all(Duration::ZERO);
        let _ = self.thread.join();
    }
}

/// A UDP socket with the threads reading it.
struct UdpServer {
    socket: Arc<UdpSocket>,
    stopping: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl UdpServer {
    fn start(socket: UdpSocket, name: &'static str, protocol: &'static str, handler: &InsertHandler) -> Self {
        let socket = Arc::new(socket);
        let stopping = Arc::new(AtomicBool::new(false));
        let threads = (0..cgroup::available_cpus().max(1))
            .map(|_| {
                let (socket, stopping, handler) = (Arc::clone(&socket), Arc::clone(&stopping), Arc::clone(handler));
                std::thread::spawn(move || udp_loop(&socket, &stopping, name, protocol, &handler))
            })
            .collect();
        Self { socket, stopping, threads }
    }

    fn stop(self) {
        self.stopping.store(true, Ordering::SeqCst);
        let mut addr = match self.socket.local_addr() {
            Ok(addr) => addr,
            Err(e) => fatalf!("cannot obtain the local address of the UDP socket: {}", e),
        };
        if addr.ip().is_unspecified() {
            addr.set_ip(if addr.is_ipv4() { Ipv4Addr::LOCALHOST.into() } else { Ipv6Addr::LOCALHOST.into() });
        }
        for t in self.threads {
            // An empty packet wakes one of the threads. It may get lost if the socket buffer is full.
            while !t.is_finished() {
                let _ = self.socket.send_to(&[], addr);
                clock::sleep(Duration::from_millis(1));
            }
            let _ = t.join();
        }
    }
}

fn udp_loop(socket: &UdpSocket, stopping: &AtomicBool, name: &str, protocol: &str, handler: &InsertHandler) {
    let counters = Counters::new(protocol, "udp");
    let mut buf = vec![0; 64 * 1024];
    loop {
        let (n, addr) = match socket.recv_from(&mut buf) {
            _ if stopping.load(Ordering::SeqCst) => break,
            Ok(v) => v,
            Err(e) => {
                counters.errors.inc();
                errorf!("cannot read {} UDP data: {}", name, e);
                continue;
            }
        };
        counters.requests.inc();
        if let Err(e) = handler(&mut &buf[..n]) {
            counters.errors.inc();
            let local = socket.local_addr().map(quoted).unwrap_or_default();
            errorf!("error in UDP {} conn {}<->{}: {:#}", name, local, quoted(addr), e);
        }
    }
}

/// Listens on TCP and then on UDP. `kind` is "server" or "collector".
fn must_listen(
    name: &str,
    kind: &str,
    protocol: &str,
    addr: &str,
    use_proxy_protocol: bool,
) -> (TcpListener, UdpSocket) {
    infof!("starting TCP {} {} at {}", name, kind, quoted(addr));
    let tcp = match TcpListener::new(protocol, addr, use_proxy_protocol, None) {
        Ok(ln) => ln,
        Err(e) => fatalf!("cannot start TCP {} {} at {}: {}", name, kind, quoted(addr), e),
    };
    // Go has no such message for InfluxDB.
    let logs_start = protocol != "influx";
    if logs_start {
        infof!("started TCP {} {} at {}", name, kind, quoted(tcp.local_addr()));
    }

    infof!("starting UDP {} {} at {}", name, kind, quoted(addr));
    let udp = listen_udp(addr).and_then(|s| {
        let local_addr = s.local_addr()?;
        Ok((s, local_addr))
    });
    match udp {
        Ok((udp, local_addr)) => {
            if logs_start {
                infof!("started UDP {} {} at {}", name, kind, quoted(local_addr));
            }
            (tcp, udp)
        }
        Err(e) => fatalf!("cannot start UDP {} {} at {}: {}", name, kind, quoted(addr), e),
    }
}

/// Serves a connection with `handler`, counting requests and errors.
fn counted_conn(
    name: &'static str,
    protocol: &str,
    handler: InsertHandler,
) -> impl Fn(&mut BoxStream, SocketAddr) + Send + Sync + use<> {
    let counters = Counters::new(protocol, "tcp");
    move |c, peer| {
        counters.requests.inc();
        if let Err(e) = handler(c) {
            counters.errors.inc();
            let local = local_addr_of(vm_http::netutil::Stream::raw_fd(c));
            errorf!("error in TCP {} conn {}<->{}: {:#}", name, quoted(local), quoted(peer), e);
        }
    }
}

/// The TCP and UDP servers of a line protocol on one address.
pub struct Server {
    name: &'static str,
    addr: String,
    tcp: TcpServer,
    udp: UdpServer,
}

impl Server {
    fn must_start(
        name: &'static str,
        protocol: &'static str,
        addr: &str,
        use_proxy_protocol: bool,
        handler: &InsertHandler,
    ) -> Server {
        let (tcp, udp) = must_listen(name, "server", protocol, addr, use_proxy_protocol);
        let serve = counted_conn(name, protocol, Arc::clone(handler));
        let serve_conn: ServeConn = Arc::new(move |mut c, peer, _guard| serve(&mut c, peer));
        Server {
            name,
            addr: quoted(addr),
            tcp: TcpServer::start(tcp, protocol, serve_conn),
            udp: UdpServer::start(udp, name, protocol, handler),
        }
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.tcp.listener.local_addr()
    }

    pub fn udp_local_addr(&self) -> io::Result<SocketAddr> {
        self.udp.socket.local_addr()
    }

    pub fn must_stop(self) {
        let Self { name, addr, tcp, udp } = self;
        infof!("stopping TCP {} server at {}...", name, addr);
        tcp.close_listener();
        infof!("stopping UDP {} server at {}...", name, addr);
        tcp.close_conns();
        infof!("stopped TCP {} server at {}", name, addr);
        udp.stop();
        infof!("stopped UDP {} server at {}", name, addr);
        infof!("TCP and UDP {} servers at {} have been stopped", name, addr);
    }
}

#[cfg(test)]
mod tests;
