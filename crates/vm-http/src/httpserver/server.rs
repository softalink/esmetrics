//! Listeners, the connection loop and graceful shutdown.
use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::os::fd::{AsRawFd, RawFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use crossbeam_channel::{Receiver, Sender};
use parking_lot::{Condvar, Mutex};
use vm_runtime::{clock, counter, errorf, fatalf, infof, logger, panicf, warnf};

use super::request::{Body, ConnBody, Request};
use super::response::{MAX_DRAIN_BYTES, ResponseWriter, status_text};
use super::routes::{builtin_routes_handler, handler_wrapper};
use super::{Handler, ServeOptions, flags};
use crate::headers::Headers;
use crate::netutil::{self, BoxStream, TcpListener, UnixListener, shutdown_fd, shutdown_write};
use crate::url::Url;
use crate::wire::{Framing, SharedWire, Wire};

/// Stack size of a connection thread. Only the pages a handler has used count towards RSS.
const STACK_SIZE: usize = 2 * 1024 * 1024;
/// Go's default limit on the size of the request line and headers.
const MAX_HEADER_BYTES: usize = (1 << 20) + 4096;
const READ_HEADER_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a connection with an unread body stays open after the response, so that the
/// client gets it before the reset which the unread data causes. As in Go.
const LINGER: Duration = Duration::from_millis(500);

counter!(CONN_TIMEOUT_CLOSED_CONNS, "vm_http_conn_timeout_closed_conns_total");

struct ConnEntry {
    fd: RawFd,
    /// Waiting for the next request.
    idle: bool,
}

/// The state of one server, shared with its threads.
pub(crate) struct ServerState {
    handler: Arc<Handler>,
    disable_builtin_routes: bool,
    /// 0 until the shutdown starts.
    pub(super) shutdown_delay_deadline: AtomicI64,
    closing: AtomicBool,
    conns: Mutex<HashMap<u64, ConnEntry>>,
    conn_closed: Condvar,
    next_id: AtomicU64,
    cancel_rx: Receiver<()>,
    cancel_tx: Mutex<Option<Sender<()>>>,
}

impl ServerState {
    pub(super) fn new(handler: Arc<Handler>, disable_builtin_routes: bool) -> Self {
        let (cancel_tx, cancel_rx) = crossbeam_channel::bounded(0);
        Self {
            handler,
            disable_builtin_routes,
            shutdown_delay_deadline: AtomicI64::new(0),
            closing: AtomicBool::new(false),
            conns: Mutex::default(),
            conn_closed: Condvar::new(),
            next_id: AtomicU64::new(0),
            cancel_rx,
            cancel_tx: Mutex::new(Some(cancel_tx)),
        }
    }

    fn set_idle(&self, id: u64, idle: bool) {
        if let Some(c) = self.conns.lock().get_mut(&id) {
            c.idle = idle;
        }
    }
}

enum Listener {
    Tcp(TcpListener),
    Unix(UnixListener),
}

struct Server {
    state: Arc<ServerState>,
    listener_fd: RawFd,
    local_addr: Option<SocketAddr>,
    accept_thread: std::thread::JoinHandle<()>,
}

static SERVERS: Mutex<Option<HashMap<String, Server>>> = Mutex::new(None);

/// The bound address of the server started for `addr`, e.g. to learn the port of `:0`.
pub fn local_addr(addr: &str) -> Option<SocketAddr> {
    SERVERS.lock().as_ref()?.get(addr)?.local_addr
}

/// Starts HTTP servers on `addrs`. Exits the process if one of them can't listen.
///
/// Responses are compressed unless `-http.disableResponseCompression` is set.
pub fn serve(addrs: &[String], handler: Arc<Handler>, opts: ServeOptions) {
    for (idx, addr) in addrs.iter().enumerate() {
        if !addr.is_empty() {
            serve_one(addr, idx, Arc::clone(&handler), &opts);
        }
    }
}

fn serve_one(addr: &str, idx: usize, handler: Arc<Handler>, opts: &ServeOptions) {
    let use_proxy_protocol = opts.use_proxy_protocol.get_optional_arg(idx);
    let is_tls = flags::TLS_ENABLE.get().get_optional_arg(idx);
    let tls = is_tls.then(|| {
        let cert = flags::TLS_CERT_FILE.get().get_optional_arg(idx);
        let key = flags::TLS_KEY_FILE.get().get_optional_arg(idx);
        let min_version = flags::TLS_MIN_VERSION.get().get_optional_arg(idx);
        let suites = flags::TLS_CIPHER_SUITES.get();
        netutil::tls::get_server_tls_config(cert, key, min_version, suites).unwrap_or_else(|err| {
            fatalf!(
                "cannot load TLS cert from -tlsCertFile={cert:?}, -tlsKeyFile={key:?}, -tlsMinVersion={min_version:?}, -tlsCipherSuites={suites:?}: {err:#}"
            )
        })
    });

    let listener = if let Some(unix_addr) = addr.strip_prefix("unix:") {
        if is_tls {
            fatalf!("cannot use TLS with Unix domain sockets for addr {unix_addr:?}");
        }
        if use_proxy_protocol {
            fatalf!("cannot use proxy protocol with Unix domain sockets for addr {unix_addr:?}");
        }
        let listener = UnixListener::new("httpserver", unix_addr)
            .unwrap_or_else(|err| fatalf!("cannot start http server on Unix domain socket {unix_addr:?}: {err:#}"));
        infof!("started server on Unix domain socket {unix_addr:?}");
        if !opts.disable_builtin_routes {
            infof!("pprof handlers are exposed on Unix domain socket {unix_addr:?} under /debug/pprof/");
        }
        Listener::Unix(listener)
    } else {
        let scheme = if is_tls { "https" } else { "http" };
        let listener = TcpListener::new(scheme, addr, use_proxy_protocol, tls)
            .unwrap_or_else(|err| fatalf!("cannot start http server at {addr}: {err}"));
        let local = listener.local_addr();
        infof!("started server at {scheme}://{local}/");
        if !opts.disable_builtin_routes {
            infof!("pprof handlers are exposed at {scheme}://{local}/debug/pprof/");
        }
        Listener::Tcp(listener)
    };

    let state = Arc::new(ServerState::new(handler, opts.disable_builtin_routes));
    let (listener_fd, local_addr) = match &listener {
        Listener::Tcp(l) => (l.inner.as_raw_fd(), Some(l.local_addr())),
        Listener::Unix(l) => (l.inner.as_raw_fd(), None),
    };
    let accept_state = Arc::clone(&state);
    let name = addr.to_owned();
    let accept_thread = std::thread::Builder::new()
        .name("http-accept".to_owned())
        .spawn(move || accept_loop(&listener, &accept_state, &name))
        .unwrap_or_else(|err| panicf!("FATAL: cannot spawn a thread: {err}"));
    let server = Server { state, listener_fd, local_addr, accept_thread };
    SERVERS.lock().get_or_insert_default().insert(addr.to_owned(), server);
}

type Connect = Box<dyn FnOnce() -> io::Result<(BoxStream, String)> + Send>;

fn accept_loop(listener: &Listener, state: &Arc<ServerState>, addr: &str) {
    loop {
        let accepted: io::Result<Connect> = match listener {
            Listener::Tcp(l) => l.accept().map(|a| {
                let connect: Connect = Box::new(move || {
                    let (stream, peer) = a.into_stream()?;
                    Ok((stream, peer.to_string()))
                });
                connect
            }),
            Listener::Unix(l) => l.accept().map(|s| {
                let connect: Connect = Box::new(move || Ok((Box::new(s) as BoxStream, "@".to_owned())));
                connect
            }),
        };
        match accepted {
            Ok(connect) => spawn_conn(state, connect, addr),
            Err(_) if state.closing.load(Ordering::Acquire) => return,
            Err(err) => {
                errorf!("temporary error when listening for addr {addr:?}: {err}");
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    }
}

fn spawn_conn(state: &Arc<ServerState>, connect: Connect, addr: &str) {
    let state = Arc::clone(state);
    let spawned = std::thread::Builder::new()
        .name("http-conn".to_owned())
        .stack_size(STACK_SIZE)
        .spawn(move || serve_conn(&state, connect));
    if let Err(err) = spawned {
        netutil::report_conn_without_thread(format_args!("the http server at {addr:?}"), &err);
    }
}

/// Removes the connection from the registry, while its socket is still open.
struct Registration<'a> {
    state: &'a ServerState,
    id: u64,
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        self.state.conns.lock().remove(&self.id);
        self.state.conn_closed.notify_all();
    }
}

fn serve_conn(state: &Arc<ServerState>, connect: Connect) {
    let (stream, remote_addr) = match connect() {
        Ok(v) => v,
        Err(err) => {
            warnf!("cannot accept connection: {err}");
            return;
        }
    };
    let fd = stream.raw_fd();
    let conn: SharedWire = Arc::new(Mutex::new(Wire::new(stream)));
    let id = state.next_id.fetch_add(1, Ordering::Relaxed);
    state.conns.lock().insert(id, ConnEntry { fd, idle: true });
    // Dropped before `conn`, so shutdown never sees a closed descriptor.
    let _registration = Registration { state, id };

    let conn_deadline = conn_deadline_secs();
    // The handshake has its own limit, like the headers.
    if let Err(err) = conn.lock().stream.handshake(Instant::now() + READ_HEADER_TIMEOUT) {
        log_tls_error(&remote_addr, &err);
        return;
    }
    let mut headers = Headers::new();
    let mut first = true;
    while !state.closing.load(Ordering::Acquire) {
        state.set_idle(id, true);
        if !wait_for_request(&conn, first) {
            return;
        }
        state.set_idle(id, false);
        headers.clear();
        let mut req = match read_request(&conn, headers) {
            Ok(req) => req,
            Err(ReadError::Status(status)) => {
                reject(&conn, status);
                linger(&conn);
                return;
            }
            Err(ReadError::Io(err)) => {
                log_tls_error(&remote_addr, &err);
                return;
            }
        };
        first = false;
        req.remote_addr.clone_from(&remote_addr);
        req.shutdown = Some(state.cancel_rx.clone());
        req.fd = Some(fd);
        match handle(state, &conn, req, conn_deadline) {
            Some(h) => headers = h,
            None => return,
        }
        headers.shrink(16 << 10);
        conn.lock().release_buffer();
    }
}

/// Go reports TLS handshake failures, except the ones caused by TCP health checks.
fn log_tls_error(remote_addr: &str, err: &io::Error) {
    let msg = err.to_string();
    let noise = ["reset by peer", "Connection reset", "close_notify"].iter().any(|s| msg.contains(s));
    let tls = err.get_ref().is_some_and(|e| e.is::<rustls::Error>()) || msg == "TLS handshake timeout";
    if tls && !noise {
        logger::std_error_logger().print(&format!("http: TLS handshake error from {remote_addr}: {msg}"));
    }
}

/// Waits for the first byte of the next request, holding no buffer meanwhile.
fn wait_for_request(conn: &SharedWire, first: bool) -> bool {
    let mut c = conn.lock();
    if !c.buffered().is_empty() {
        return true;
    }
    // Go allows 5 seconds for the headers of the first request.
    let idle = if first { READ_HEADER_TIMEOUT } else { *flags::IDLE_CONN_TIMEOUT.get() };
    let _ = c.stream.set_read_timeout((!idle.is_zero()).then_some(idle));
    let mut small = [0; 512];
    let n = loop {
        match io::Read::read(&mut c.stream, &mut small) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => {
                log_tls_error("client", &e);
                return false;
            }
            Ok(n) => break n,
        }
    };
    c.buf.extend_from_slice(&small[..n]);
    n > 0
}

enum ReadError {
    /// The request is invalid and gets this status.
    Status(u16),
    Io(io::Error),
}

fn read_request(conn: &SharedWire, headers: Headers) -> Result<Request, ReadError> {
    let mut c = conn.lock();
    let deadline = Instant::now() + READ_HEADER_TIMEOUT;
    let mut headers = headers;
    loop {
        // Skip the blank lines some clients send after a body.
        while c.buffered().starts_with(b"\r\n") {
            c.pos += 2;
        }
        if let Some((req, len, framing, expect)) = parse_request(c.buffered(), &mut headers)? {
            c.pos += len;
            c.framing = framing;
            c.expect_continue = expect && framing != Framing::Done;
            c.response_sent = false;
            // The body has no time limit of its own.
            let _ = c.stream.set_read_timeout(None);
            return Ok(req);
        }
        if c.buffered().len() > MAX_HEADER_BYTES {
            return Err(ReadError::Status(431));
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ReadError::Io(io::ErrorKind::TimedOut.into()));
        }
        let _ = c.stream.set_read_timeout(Some(left));
        match c.fill() {
            Ok(0) => return Err(ReadError::Io(io::ErrorKind::UnexpectedEof.into())),
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(ReadError::Io(e)),
        }
    }
}

type Parsed = (Request, usize, Framing, bool);

/// Parses the request head at the start of `buf`, if it is complete. Takes `headers` on success.
fn parse_request(buf: &[u8], headers: &mut Headers) -> Result<Option<Parsed>, ReadError> {
    let mut slots = [const { std::mem::MaybeUninit::uninit() }; 128];
    let mut req = httparse::Request::new(&mut []);
    let config = httparse::ParserConfig::default();
    let mut many;
    let result = match config.parse_request_with_uninit_headers(&mut req, buf, &mut slots) {
        Err(httparse::Error::TooManyHeaders) => {
            many = vec![httparse::EMPTY_HEADER; 4096];
            req = httparse::Request::new(&mut many);
            req.parse(buf)
        }
        other => other,
    };
    // httparse wants a UTF-8 target, while Go takes any bytes.
    if matches!(result, Err(httparse::Error::Token))
        && let Some((escaped, added)) = escape_target(buf)
    {
        if added == 0 {
            return Ok(None);
        }
        let parsed = parse_request(&escaped, headers)?;
        return Ok(parsed.map(|(req, len, framing, expect)| (req, len - added, framing, expect)));
    }
    let len = match result {
        Ok(httparse::Status::Complete(len)) => len,
        Ok(httparse::Status::Partial) => return Ok(None),
        Err(httparse::Error::TooManyHeaders) => return Err(ReadError::Status(431)),
        Err(_) => return Err(ReadError::Status(400)),
    };
    let bad = ReadError::Status(400);
    let (Some(method), Some(target), Some(version)) = (req.method, req.path, req.version) else { return Err(bad) };
    let url = Url::parse_request_uri(target).map_err(|_| ReadError::Status(400))?;
    let mut out = std::mem::take(headers);
    let mut host = None;
    let mut length: Option<u64> = None;
    let mut chunked = false;
    let mut expect = false;
    for h in req.headers.iter() {
        let bytes = h.value.trim_ascii();
        let value = String::from_utf8_lossy(bytes);
        let value = value.as_ref();
        if h.name.eq_ignore_ascii_case("Host") {
            if !bytes.iter().all(|&b| is_host_byte(b)) {
                return Err(bad);
            }
            if host.replace(value.to_owned()).is_some() {
                return Err(bad);
            }
            continue;
        }
        if h.name.eq_ignore_ascii_case("Content-Length") {
            let n = value.bytes().all(|b| b.is_ascii_digit()).then(|| value.parse().ok()).flatten();
            match n {
                Some(n) if length.is_none_or(|l| l == n) => length = Some(n),
                _ => return Err(bad),
            }
        } else if h.name.eq_ignore_ascii_case("Transfer-Encoding") {
            if !value.eq_ignore_ascii_case("chunked") || chunked {
                return Err(ReadError::Status(501));
            }
            chunked = true;
        } else if h.name.eq_ignore_ascii_case("Expect") {
            expect = value.eq_ignore_ascii_case("100-continue");
        }
        out.add_bytes(h.name, bytes);
    }
    let http11 = version == 1;
    let host = match host {
        _ if !url.host.is_empty() => url.host.clone(),
        Some(host) => host,
        None if http11 && method != "CONNECT" => return Err(bad),
        None => String::new(),
    };
    let mut request = Request::from_parts(method.to_owned(), url, target.to_owned(), out);
    request.host = host;
    request.http11 = http11;
    let framing = if chunked && http11 {
        request.headers.remove("Content-Length");
        request.content_length = -1;
        Framing::ChunkSize
    } else {
        let n = length.unwrap_or(0);
        request.content_length = i64::try_from(n).unwrap_or(i64::MAX);
        if n == 0 { Framing::Done } else { Framing::Length(n) }
    };
    Ok(Some((request, len, framing, expect && http11)))
}

/// Go's `httpguts.ValidHostHeader`.
fn is_host_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!$%&'()*+,-.:;=[]_~".contains(&b)
}

/// Percent-encodes the non-ASCII bytes of a target which isn't UTF-8. Returns the new request
/// and how much longer it is; nothing is added while the request line is incomplete.
fn escape_target(buf: &[u8]) -> Option<(Vec<u8>, usize)> {
    let end = buf.iter().position(|&b| b == b'\n');
    let line = &buf[..end.unwrap_or(buf.len())];
    let start = line.iter().position(|&b| b == b' ')? + 1;
    let stop = if end.is_some() { line.iter().rposition(|&b| b == b' ')? } else { line.len() };
    let target = line.get(start..stop)?;
    if std::str::from_utf8(target).is_ok() {
        return None;
    }
    if end.is_none() {
        return Some((Vec::new(), 0));
    }
    let mut out = buf[..start].to_vec();
    for &b in target {
        if b.is_ascii() {
            out.push(b);
        } else {
            out.extend_from_slice(format!("%{b:02X}").as_bytes());
        }
    }
    let added = out.len() - stop;
    out.extend_from_slice(&buf[stop..]);
    Some((out, added))
}

/// Answers a request which can't be processed, and closes the connection.
fn reject(conn: &SharedWire, status: u16) {
    let text = status_text(status);
    let response = format!(
        "HTTP/1.1 {status} {text}\r\nContent-Type: text/plain; charset=utf-8\r\nConnection: close\r\n\r\n{status} {text}"
    );
    let _ = conn.lock().write_all(response.as_bytes());
}

fn conn_deadline_secs() -> Option<u64> {
    let timeout = flags::CONN_TIMEOUT.get().as_secs();
    if timeout == 0 {
        return None;
    }
    // A jitter prevents all the connections established at once from closing at once.
    let jitter = if timeout >= 10 { rand::random_range(0..timeout / 10) } else { 0 };
    Some(clock::now_secs() + timeout + jitter)
}

/// Whether the client accepts gzip, ignoring codings with zero quality.
fn accepts_gzip(headers: &Headers) -> bool {
    headers.values("Accept-Encoding").flat_map(|v| v.split(',')).any(|coding| {
        let mut parts = coding.split(';');
        let name = parts.next().unwrap_or("").trim();
        let q = parts.find_map(|p| p.trim().strip_prefix("q=")).and_then(|q| q.trim().parse::<f32>().ok());
        name.eq_ignore_ascii_case("gzip") && q.is_none_or(|q| q > 0.0)
    })
}

/// Serves one request; returns the header storage if the connection can be reused.
fn handle(
    state: &Arc<ServerState>,
    conn: &SharedWire,
    mut req: Request,
    conn_deadline: Option<u64>,
) -> Option<Headers> {
    req.body = Body::Conn(ConnBody(Arc::clone(conn)));
    let compress = !*flags::DISABLE_RESPONSE_COMPRESSION.get();
    let accept_gzip = compress && req.method != "HEAD" && accepts_gzip(&req.headers);
    let head_only = req.method == "HEAD";
    let mut w = ResponseWriter::to_conn(Arc::clone(conn), req.http11, head_only, accept_gzip);
    if compress {
        w.headers_mut().add("Vary", "Accept-Encoding");
    }
    let keep_alive_requested = if req.http11 {
        !req.headers.has_token("Connection", "close")
    } else {
        req.headers.has_token("Connection", "keep-alive")
    };
    w.keep_alive = keep_alive_requested && !*flags::DISABLE_KEEP_ALIVE.get() && !state.closing.load(Ordering::Acquire);
    if conn_deadline.is_some_and(|d| clock::now_secs() > d) {
        CONN_TIMEOUT_CLOSED_CONNS.inc();
        w.set_header("Connection", "close");
        w.keep_alive = false;
    }

    handler_wrapper(&mut w, &mut req, &|w, r| {
        if state.disable_builtin_routes {
            (state.handler)(w, r)
        } else {
            builtin_routes_handler(state, r, w, &*state.handler)
        }
    });

    // A client which was never asked to send its body won't send it, so the connection ends.
    if conn.lock().expect_continue {
        w.keep_alive = false;
    }
    // As in Go, the rest of the body is skipped before the head is sent, to announce a close.
    if w.keep_alive && !w.committed() && !drain_body(conn) {
        w.keep_alive = false;
    }
    let sent = w.finish().is_ok();
    if sent && w.keep_alive && drain_body(conn) {
        return Some(req.headers);
    }
    if sent && conn.lock().framing != Framing::Done {
        linger(conn);
    }
    None
}

/// Ends the sending side and gives the client time to read the response.
fn linger(conn: &SharedWire) {
    let mut c = conn.lock();
    c.stream.close_notify();
    shutdown_write(c.stream.raw_fd());
    drop(c);
    std::thread::sleep(LINGER);
}

/// Skips what the handler left of the body; false if the connection can't be reused.
fn drain_body(conn: &SharedWire) -> bool {
    let mut c = conn.lock();
    match c.framing {
        Framing::Done => return true,
        Framing::Length(n) if n >= MAX_DRAIN_BYTES => return false,
        _ => {}
    }
    let _ = c.stream.set_read_timeout(Some(READ_HEADER_TIMEOUT));
    let mut buf = [0; 4096];
    let mut left = MAX_DRAIN_BYTES;
    loop {
        match c.read_body(&mut buf) {
            Ok(0) => return true,
            Ok(n) if n as u64 <= left => left -= n as u64,
            _ => return false,
        }
    }
}

/// Stops the servers started for `addrs`, waiting for the in-flight requests.
pub fn stop(addrs: &[String]) -> Result<()> {
    std::thread::scope(|s| {
        let threads: Vec<_> =
            addrs.iter().filter(|a| !a.is_empty()).map(|addr| s.spawn(move || stop_one(addr))).collect();
        let mut result = Ok(());
        for t in threads {
            result = result.and(t.join().unwrap_or_else(|_| Err(anyhow!("BUG: server shutdown panicked"))));
        }
        result
    })
}

fn stop_one(addr: &str) -> Result<()> {
    let server = SERVERS.lock().as_mut().and_then(|s| s.remove(addr));
    let Some(server) = server else { panicf!("BUG: there is no server at {addr:?}") };
    let delay = *flags::SHUTDOWN_DELAY.get();
    let state = server.state;
    let deadline = clock::now_nanos().saturating_add(i64::try_from(delay.as_nanos()).unwrap_or(i64::MAX));
    state.shutdown_delay_deadline.store(deadline, Ordering::Release);
    if !delay.is_zero() {
        // Lets load balancers notice the failing /health and route elsewhere.
        infof!(
            "Waiting for {:.3}s before shutdown of http server {addr:?}, so load balancers could re-route requests to other servers",
            delay.as_secs_f64()
        );
        clock::sleep(delay);
        infof!("Starting shutdown for http server {addr:?}");
    }

    let max = *flags::MAX_GRACEFUL_SHUTDOWN_DURATION.get();
    // In-flight requests are canceled early enough to unwind before the deadline.
    let cancel_after = max - (max / 5).min(Duration::from_secs(2));
    let start = Instant::now();
    state.closing.store(true, Ordering::Release);
    shutdown_fd(server.listener_fd);
    if server.accept_thread.join().is_err() {
        bail!("BUG: the accept thread of {addr:?} panicked");
    }

    let mut conns = state.conns.lock();
    loop {
        // Idle connections are closed at once, the others once their request is served.
        for c in conns.values().filter(|c| c.idle) {
            shutdown_fd(c.fd);
        }
        if conns.is_empty() {
            return Ok(());
        }
        let elapsed = start.elapsed();
        if elapsed >= max {
            bail!(
                "cannot gracefully shutdown http server at {addr:?} in {:.3}s; probably, `-http.maxGracefulShutdownDuration` command-line flag value must be increased; error: context deadline exceeded",
                max.as_secs_f64()
            );
        }
        if elapsed >= cancel_after {
            state.cancel_tx.lock().take();
        }
        state.conn_closed.wait_for(&mut conns, Duration::from_millis(20));
    }
}

#[cfg(test)]
mod log_tests;
