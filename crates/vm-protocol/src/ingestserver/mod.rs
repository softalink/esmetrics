//! `lib/ingestserver`: TCP and UDP servers of the ingestion protocols.
//!
//! The listeners are plain sockets: `lib/netutil` (proxy protocol, TCP6 and its metrics) isn't
//! available to this crate.
pub mod graphite;
pub mod influx;
pub mod opentsdb;
pub mod opentsdbhttp;

use std::collections::{BTreeMap, HashMap};
use std::io::{self, Read};
use std::net::{IpAddr, Shutdown, TcpListener, TcpStream, UdpSocket};
use std::os::fd::AsRawFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use parking_lot::Mutex;
use vm_runtime::metrics::{Counter, get_or_create_counter};
use vm_runtime::{cgroup, clock, errorf, fatalf, infof};

/// Handles the data of a TCP connection or of a UDP packet.
pub type InsertHandler = Arc<dyn Fn(&mut dyn Read) -> anyhow::Result<()> + Send + Sync>;

/// The open connections of a server.
#[derive(Default)]
pub struct ConnsMap {
    client_name: &'static str,
    inner: Mutex<(HashMap<u64, Arc<TcpStream>>, bool)>,
    next_id: AtomicU64,
}

impl ConnsMap {
    pub fn new(client_name: &'static str) -> Self {
        Self { client_name, ..Self::default() }
    }

    /// Registers the connection; `None` after [`ConnsMap::close_all`].
    ///
    /// The descriptor is shared rather than duplicated, so this can't fail when descriptors run out.
    pub fn add(&self, c: &Arc<TcpStream>) -> Option<u64> {
        let mut inner = self.inner.lock();
        if inner.1 {
            return None;
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        inner.0.insert(id, Arc::clone(c));
        Some(id)
    }

    pub fn delete(&self, id: u64) {
        self.inner.lock().0.remove(&id);
    }

    /// Closes all connections, spreading the client IPs over `shutdown_duration`.
    pub fn close_all(&self, shutdown_duration: Duration) {
        let conns: Vec<Arc<TcpStream>> = {
            let mut inner = self.inner.lock();
            inner.1 = true;
            inner.0.drain().map(|(_, c)| c).collect()
        };
        let mut by_ip: BTreeMap<Option<IpAddr>, Vec<Arc<TcpStream>>> = BTreeMap::new();
        for c in conns {
            by_ip.entry(c.peer_addr().ok().map(|a| a.ip())).or_default().push(c);
        }
        let name = self.client_name;
        let close = |conns: &[Arc<TcpStream>]| {
            for c in conns {
                let addr = c.peer_addr().map(|a| a.to_string()).unwrap_or_default();
                // The connection may already be closed by the peer.
                let _ = c.shutdown(Shutdown::Both);
                infof!("closed {} connection {}", name, addr);
            }
        };
        if shutdown_duration.is_zero() || by_ip.len() < 2 {
            by_ip.values().for_each(|c| close(c));
            return;
        }
        let interval = shutdown_duration / (by_ip.len() as u32 - 1);
        let start = clock::monotonic_nanos();
        infof!("closing {} {} connections with {}ms interval between them", by_ip.len(), name, interval.as_millis());
        for (i, c) in by_ip.values().enumerate() {
            if i > 0 {
                clock::sleep(interval);
            }
            close(c);
        }
        let elapsed = (clock::monotonic_nanos() - start) as f64 / 1e9;
        infof!("closed {} {} connections in {}s", by_ip.len(), name, elapsed);
    }
}

/// Go's listen addresses may omit the host.
fn socket_addr(addr: &str) -> String {
    match addr.strip_prefix(':') {
        Some(port) => format!("0.0.0.0:{port}"),
        None => addr.to_owned(),
    }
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

/// Serves one TCP connection.
type ServeConn = Arc<dyn Fn(&TcpStream) + Send + Sync>;

/// Accepts connections until the listener is shut down, serving each in its own thread.
fn accept_loop(ln: TcpListener, conns: &Arc<ConnsMap>, stopping: &AtomicBool, name: &'static str, serve: ServeConn) {
    let mut threads: Vec<JoinHandle<()>> = Vec::new();
    for c in ln.incoming() {
        if stopping.load(Ordering::SeqCst) {
            break;
        }
        let c = match c {
            Ok(c) => c,
            Err(e) => {
                errorf!("{}: error when accepting TCP connections: {}", name, e);
                clock::sleep(Duration::from_secs(1));
                continue;
            }
        };
        let c = Arc::new(c);
        let Some(id) = conns.add(&c) else { break };
        let (map, serve) = (Arc::clone(conns), Arc::clone(&serve));
        threads.retain(|t| !t.is_finished());
        let thread = std::thread::Builder::new().spawn(move || {
            serve(&c);
            map.delete(id);
        });
        match thread {
            Ok(t) => threads.push(t),
            Err(e) => {
                // The closure holding the connection is gone; dropping the map entry closes it.
                conns.delete(id);
                errorf!("{}: cannot start a thread for the TCP connection: {}", name, e);
            }
        }
    }
    for t in threads {
        // A panic in a connection thread has already been reported by the panic hook.
        let _ = t.join();
    }
}

fn udp_loop(socket: &UdpSocket, stopping: &AtomicBool, name: &str, counters: &Counters, handler: &InsertHandler) {
    let mut buf = vec![0; 64 * 1024];
    while !stopping.load(Ordering::SeqCst) {
        let (n, addr) = match socket.recv_from(&mut buf) {
            Ok(v) => v,
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => continue,
            Err(e) => {
                counters.errors.inc();
                errorf!("cannot read {} UDP data: {}", name, e);
                continue;
            }
        };
        counters.requests.inc();
        if let Err(e) = handler(&mut &buf[..n]) {
            counters.errors.inc();
            errorf!("error in UDP {} conn {}: {:#}", name, addr, e);
        }
    }
}

fn must_listen_tcp(name: &str, addr: &str) -> TcpListener {
    match TcpListener::bind(socket_addr(addr)) {
        Ok(ln) => ln,
        Err(e) => fatalf!("cannot start TCP {} server at {}: {}", name, addr, e),
    }
}

/// A TCP listener and a UDP socket on one address, with the threads serving them.
pub struct Server {
    name: &'static str,
    addr: String,
    listener: TcpListener,
    stopping: Arc<AtomicBool>,
    conns: Arc<ConnsMap>,
    threads: Vec<JoinHandle<()>>,
}

impl Server {
    /// Starts serving: TCP connections go to `serve_conn` and UDP packets to `udp_handler`.
    fn must_start(
        name: &'static str,
        protocol: &'static str,
        addr: &str,
        serve_conn: ServeConn,
        udp_handler: InsertHandler,
    ) -> Server {
        infof!("starting TCP {} server at {}", name, addr);
        let listener = must_listen_tcp(name, addr);
        infof!("starting UDP {} server at {}", name, addr);
        // Bind UDP to the port the TCP listener got, which matters when `addr` asks for any port.
        let udp = listener.local_addr().and_then(UdpSocket::bind).and_then(|s| {
            s.set_read_timeout(Some(Duration::from_millis(100)))?;
            Ok(s)
        });
        let udp = match udp {
            Ok(udp) => Arc::new(udp),
            Err(e) => fatalf!("cannot start UDP {} server at {}: {}", name, addr, e),
        };
        let stopping = Arc::new(AtomicBool::new(false));
        let conns = Arc::new(ConnsMap::new(protocol));
        let accept = match listener.try_clone() {
            Ok(ln) => {
                let (conns, stopping) = (Arc::clone(&conns), Arc::clone(&stopping));
                std::thread::spawn(move || accept_loop(ln, &conns, &stopping, name, serve_conn))
            }
            Err(e) => fatalf!("cannot start TCP {} server at {}: {}", name, addr, e),
        };
        let mut threads = vec![accept];
        for _ in 0..cgroup::available_cpus().max(1) {
            let (udp, stopping) = (Arc::clone(&udp), Arc::clone(&stopping));
            let handler = Arc::clone(&udp_handler);
            let counters = Counters::new(protocol, "udp");
            threads.push(std::thread::spawn(move || udp_loop(&udp, &stopping, name, &counters, &handler)));
        }
        Server { name, addr: addr.to_owned(), listener, stopping, conns, threads }
    }

    pub fn local_addr(&self) -> io::Result<std::net::SocketAddr> {
        self.listener.local_addr()
    }

    pub fn must_stop(self) {
        infof!("stopping TCP and UDP {} servers at {}...", self.name, self.addr);
        self.stopping.store(true, Ordering::SeqCst);
        shutdown_listener(&self.listener);
        self.conns.close_all(Duration::ZERO);
        for t in self.threads {
            let _ = t.join();
        }
        infof!("TCP and UDP {} servers at {} have been stopped", self.name, self.addr);
    }
}

fn shutdown_listener(ln: &TcpListener) {
    // SAFETY: the descriptor belongs to the live listener. Linux fails the pending `accept`
    // of a listening socket that is shut down.
    let res = unsafe { libc::shutdown(ln.as_raw_fd(), libc::SHUT_RDWR) };
    if res != 0 {
        errorf!("cannot close TCP listener: {}", io::Error::last_os_error());
    }
}

/// Serves a connection with `handler`, counting requests and errors.
fn counted_conn(
    name: &'static str,
    protocol: &str,
    handler: InsertHandler,
) -> impl Fn(&mut dyn Read, &TcpStream) + Send + Sync + use<> {
    let counters = Counters::new(protocol, "tcp");
    move |r, c| {
        counters.requests.inc();
        if let Err(e) = handler(r) {
            counters.errors.inc();
            let addr = c.peer_addr().map(|a| a.to_string()).unwrap_or_default();
            errorf!("error in TCP {} conn {}: {:#}", name, addr, e);
        }
    }
}

/// A server of a line protocol.
fn must_start_lines(name: &'static str, protocol: &'static str, addr: &str, handler: InsertHandler) -> Server {
    let serve = counted_conn(name, protocol, Arc::clone(&handler));
    let serve_conn = Arc::new(move |c: &TcpStream| serve(&mut { c }, c));
    Server::must_start(name, protocol, addr, serve_conn, handler)
}

#[cfg(test)]
mod tests;
