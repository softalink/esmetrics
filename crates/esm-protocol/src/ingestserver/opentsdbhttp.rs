//! `lib/ingestserver/opentsdbhttp`: a minimal HTTP/1.1 server for `/api/put`.
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use esm_http::headers::Headers;
use esm_http::httpserver::{
    BareLf, BodyFraming, ChunkSizes, MAX_CHUNK_LINE, Request, ResponseWriter, check_basic_auth, check_chunk_end,
    errorf, status_text, trailers_len,
};
use esm_http::netutil::{Stream, TcpListener, shutdown_fd, shutdown_write};
use esm_runtime::os::RawFd;
use esm_runtime::{clock, fatalf, infof};
use parking_lot::{Condvar, Mutex};

use super::{Counters, TcpServer, quoted};

/// A request whose body hasn't been read yet.
pub struct HttpRequest<'a> {
    /// The request URI.
    pub uri: String,
    /// The `Content-Encoding` header.
    pub content_encoding: String,
    pub headers: Headers,
    /// The body as it arrives from the client. The handler limits its size and concurrency.
    pub body: &'a mut dyn Read,
}

pub type HttpHandler = Arc<dyn Fn(&mut HttpRequest<'_>) -> anyhow::Result<()> + Send + Sync>;

const MAX_HEADER_BYTES: u64 = 1 << 20;
/// How much of a body the handler didn't read is skipped to keep the connection, as `net/http` does.
const MAX_SKIPPED_BODY_BYTES: u64 = 256 << 10;
/// How long `net/http` lets the client read the response before closing a connection with unread data.
const RST_AVOIDANCE_DELAY: Duration = Duration::from_millis(500);
const READ_HEADER_TIMEOUT: Duration = Duration::from_secs(5);
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long the active requests may take when the server stops.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_owned())
}

fn read_line(r: &mut impl BufRead) -> io::Result<String> {
    let mut line = String::new();
    r.take(MAX_HEADER_BYTES).read_line(&mut line)?;
    if !line.ends_with('\n') {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    line.pop();
    if line.ends_with('\r') {
        line.pop();
    }
    if line.contains('\r') {
        return Err(invalid("unexpected CR"));
    }
    Ok(line)
}

/// Reads a line of the chunked encoding with its line break.
fn read_chunk_line(r: &mut impl BufRead) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    r.take(MAX_CHUNK_LINE as u64 + 2).read_until(b'\n', &mut line)?;
    match line.last() {
        Some(b'\n') => Ok(line),
        _ if line.len() > MAX_CHUNK_LINE => Err(invalid("too long line in a chunked body")),
        _ => Err(io::ErrorKind::UnexpectedEof.into()),
    }
}

struct Head {
    method: String,
    uri: String,
    authorization: String,
    forwarded_for: String,
    content_encoding: String,
    keep_alive: bool,
    framing: BodyFraming,
    /// The client waits for `100 Continue` before it sends the body.
    expect_continue: bool,
    headers: Headers,
}

/// Reads the request line and the headers.
fn read_head(r: &mut impl BufRead) -> io::Result<Head> {
    let request_line = read_line(r)?;
    let mut parts = request_line.split(' ');
    let (Some(method), Some(uri), Some(version)) = (parts.next(), parts.next(), parts.next()) else {
        return Err(invalid("malformed request line"));
    };
    let mut head = Head {
        method: method.to_owned(),
        uri: uri.to_owned(),
        authorization: String::new(),
        forwarded_for: String::new(),
        content_encoding: String::new(),
        keep_alive: version == "HTTP/1.1",
        framing: BodyFraming::default(),
        expect_continue: false,
        headers: Headers::new(),
    };
    let mut header_bytes = 0;
    loop {
        let line = read_line(r)?;
        if line.is_empty() {
            // Only HTTP/1.1 has it, and it means nothing without a body.
            head.expect_continue &=
                version == "HTTP/1.1" && (head.framing.chunked || head.framing.length.is_some_and(|n| n > 0));
            return Ok(head);
        }
        header_bytes += line.len() as u64;
        if header_bytes > MAX_HEADER_BYTES {
            return Err(invalid("too big request headers"));
        }
        let (name, value) = line.split_once(':').ok_or_else(|| invalid("malformed header"))?;
        // Another server may take `Content-Length :` for the header without the space.
        if name.is_empty() || name.contains(|c: char| c.is_whitespace()) {
            return Err(invalid("malformed header name"));
        }
        // Other white space is a part of the value, as in Go.
        let value = value.trim_matches([' ', '\t']);
        // HTTP/1.0 has no `Transfer-Encoding`, so Go ignores it there.
        if version != "HTTP/1.0" || !name.eq_ignore_ascii_case("transfer-encoding") {
            head.framing.add_header(name, value).map_err(|_| invalid("bad request framing"))?;
        }
        head.headers.add(name, value);
        match name.to_ascii_lowercase().as_str() {
            "authorization" => head.authorization = value.to_owned(),
            "x-forwarded-for" => head.forwarded_for = value.to_owned(),
            "content-encoding" => head.content_encoding = value.to_owned(),
            "connection" => head.keep_alive = !value.eq_ignore_ascii_case("close"),
            "expect" => {
                head.expect_continue = value.split(',').any(|v| v.trim().eq_ignore_ascii_case("100-continue"));
            }
            _ => {}
        }
    }
}

/// The body of one request.
struct Body<'r, S> {
    r: &'r mut BufReader<S>,
    /// The unread bytes of the current chunk, or of the whole body if it isn't chunked.
    remaining: u64,
    chunked: bool,
    chunk_sizes: ChunkSizes,
    /// Whether the CRLF after a chunk is still to be read.
    in_chunk: bool,
    done: bool,
    failed: bool,
    /// The client waits for `100 Continue`, which goes before the first read.
    send_continue: bool,
}

impl<'r, S: Stream> Body<'r, S> {
    fn new(r: &'r mut BufReader<S>, head: &Head) -> Self {
        let BodyFraming { length, chunked } = head.framing;
        let remaining = if chunked { 0 } else { length.unwrap_or(0) };
        let done = !chunked && remaining == 0;
        let send_continue = head.expect_continue;
        let chunk_sizes = ChunkSizes::default();
        Self { r, remaining, chunked, chunk_sizes, in_chunk: false, done, failed: false, send_continue }
    }

    fn next_chunk(&mut self) -> io::Result<()> {
        if self.in_chunk {
            let mut end = [0; 2];
            self.r.read_exact(&mut end)?;
            check_chunk_end(&end)?;
        }
        self.remaining = self.chunk_sizes.parse(&read_chunk_line(self.r)?)?;
        self.in_chunk = true;
        if self.remaining == 0 {
            let mut trailers = Vec::new();
            while trailers_len(&trailers, BareLf::Rejected)?.is_none() {
                trailers.extend(read_chunk_line(self.r)?);
            }
            self.done = true;
        }
        Ok(())
    }

    fn read_data(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if std::mem::take(&mut self.send_continue) {
            self.r.get_mut().write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
        }
        if self.chunked && self.remaining == 0 && !self.done {
            self.next_chunk()?;
        }
        if self.done || buf.is_empty() {
            return Ok(0);
        }
        let max = usize::try_from(self.remaining).unwrap_or(usize::MAX).min(buf.len());
        let n = self.r.read(&mut buf[..max])?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.remaining -= n as u64;
        self.done = !self.chunked && self.remaining == 0;
        Ok(n)
    }

    /// Reads what is left of the body; false if the connection can't serve another request.
    fn skip(&mut self) -> bool {
        // A body the client wasn't asked for doesn't come.
        if self.failed || self.send_continue {
            return false;
        }
        // One byte more tells whether the body goes on.
        let mut rest = self.take(MAX_SKIPPED_BODY_BYTES + 1);
        io::copy(&mut rest, &mut io::sink()).is_ok() && self.done
    }
}

impl<S: Stream> Read for Body<'_, S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.failed {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let res = self.read_data(buf);
        self.failed = res.as_ref().is_err_and(|e| e.kind() != io::ErrorKind::Interrupted);
        res
    }
}

/// The connections of a server, for a graceful shutdown like the one of `net/http`.
#[derive(Default)]
pub(super) struct HttpConns {
    state: Mutex<HttpConnsState>,
    changed: Condvar,
}

#[derive(Default)]
struct HttpConnsState {
    /// Whether the connection waits for a request.
    is_idle: HashMap<RawFd, bool>,
    is_closing: bool,
}

/// Unregisters the connection when dropped, which must be before the connection is closed.
struct HttpConn<'a> {
    conns: &'a HttpConns,
    fd: RawFd,
}

impl Drop for HttpConn<'_> {
    fn drop(&mut self) {
        self.conns.state.lock().is_idle.remove(&self.fd);
        self.conns.changed.notify_all();
    }
}

impl HttpConn<'_> {
    /// Returns false if the server is stopping.
    fn set_idle(&self, is_idle: bool) -> bool {
        let mut state = self.conns.state.lock();
        state.is_idle.insert(self.fd, is_idle);
        !state.is_closing
    }
}

impl HttpConns {
    /// Closes the idle connections and waits for the active requests. Returns false on timeout.
    fn shutdown(&self) -> bool {
        let deadline = Instant::now() + SHUTDOWN_TIMEOUT;
        let mut state = self.state.lock();
        state.is_closing = true;
        for (fd, _) in state.is_idle.iter().filter(|(_, is_idle)| **is_idle) {
            // The connections are unregistered under this lock before they are closed.
            shutdown_fd(*fd);
        }
        while !state.is_idle.is_empty() {
            if self.changed.wait_until(&mut state, deadline).timed_out() {
                return false;
            }
        }
        true
    }

    /// `httpServer.MustStop`, after the listener is closed.
    pub(super) fn must_shutdown(&self, addr: SocketAddr) {
        if !self.shutdown() {
            fatalf!("cannot close HTTP OpenTSDB server at {}: context deadline exceeded", quoted(addr));
        }
    }
}

/// The request as the shared helpers of `lib/httpserver` want it.
fn to_request(head: &Head, peer: SocketAddr) -> Request {
    let mut r = match Request::new(&head.method, "/") {
        Ok(r) => r,
        Err(e) => unreachable!("BUG: the target is valid: {e:#}"),
    };
    r.request_uri.clone_from(&head.uri);
    r.remote_addr = peer.to_string();
    for (name, value) in [("Authorization", &head.authorization), ("X-Forwarded-For", &head.forwarded_for)] {
        if !value.is_empty() {
            r.headers.set(name, value);
        }
    }
    r
}

/// Runs the handler. Returns the response to send.
fn handle<S: Stream>(
    head: Head,
    peer: SocketAddr,
    body: &mut Body<'_, S>,
    handler: &HttpHandler,
    counters: &Counters,
) -> ResponseWriter {
    let mut w = ResponseWriter::recorder();
    let mut r = to_request(&head, peer);
    if !check_basic_auth(&mut w, &r) {
        return w;
    }
    counters.requests.inc();
    let mut req = HttpRequest { uri: head.uri, content_encoding: head.content_encoding, headers: head.headers, body };
    match handler(&mut req) {
        Ok(()) => w.write_header(204),
        Err(e) => {
            counters.errors.inc();
            errorf(&mut w, &mut r, &e);
        }
    }
    w
}

fn response_bytes(w: &ResponseWriter, keep_alive: bool) -> Vec<u8> {
    let mut out = format!("HTTP/1.1 {} {}\r\n", w.status(), status_text(w.status()));
    for (name, value) in w.headers().iter() {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    if w.status() != 204 {
        out.push_str(&format!("Content-Length: {}\r\n", w.body().len()));
    }
    if !keep_alive {
        out.push_str("Connection: close\r\n");
    }
    out.push_str("\r\n");
    let mut out = out.into_bytes();
    out.extend_from_slice(w.body());
    out
}

/// Serves the requests of one connection.
pub(super) fn serve_conn(c: impl Stream, peer: SocketAddr, conns: &HttpConns, handler: &HttpHandler) {
    let counters = Counters::new("opentsdbhttp", "tcp");
    let fd = c.raw_fd();
    let mut r = BufReader::new(c);
    let conn = HttpConn { conns, fd };
    let mut idle_timeout = READ_HEADER_TIMEOUT;
    loop {
        if !conn.set_idle(true) || r.get_ref().set_read_timeout(Some(idle_timeout)).is_err() {
            return;
        }
        // An error means that the client is gone, is too slow or isn't speaking HTTP.
        if !r.fill_buf().is_ok_and(|b| !b.is_empty()) {
            return;
        }
        idle_timeout = IDLE_TIMEOUT;
        if !conn.set_idle(false) || r.get_ref().set_read_timeout(Some(READ_HEADER_TIMEOUT)).is_err() {
            return;
        }
        let Ok(head) = read_head(&mut r) else { return };
        // The time for the body is up to the handler.
        if r.get_ref().set_read_timeout(None).is_err() {
            return;
        }
        let wants_keep_alive = head.keep_alive;
        let mut body = Body::new(&mut r, &head);
        let response = handle(head, peer, &mut body, handler, &counters);
        let keep_alive = body.skip() && wants_keep_alive;
        let has_unread_data = !body.done;
        if r.get_mut().write_all(&response_bytes(&response, keep_alive)).is_err() {
            return;
        }
        if !keep_alive {
            if has_unread_data {
                // Closing with unread data resets the connection, which may lose the response.
                shutdown_write(fd);
                clock::sleep(RST_AVOIDANCE_DELAY);
            }
            return;
        }
    }
}

/// An HTTP server for OpenTSDB.
pub struct Server {
    tcp: TcpServer,
    http_conns: Arc<HttpConns>,
}

/// Starts an OpenTSDB HTTP server on `addr`.
pub fn must_start(addr: &str, use_proxy_protocol: bool, handler: HttpHandler) -> Server {
    infof!("starting HTTP OpenTSDB server at {}", quoted(addr));
    let listener = match TcpListener::new("opentsdbhttp", addr, use_proxy_protocol, None) {
        Ok(ln) => ln,
        Err(e) => fatalf!("cannot start HTTP OpenTSDB collector at {}: {}", quoted(addr), e),
    };
    let http_conns = Arc::new(HttpConns::default());
    let conns = Arc::clone(&http_conns);
    let serve = Arc::new(move |c, peer, guard| {
        // From now on the connection is in `conns`.
        drop(guard);
        serve_conn(c, peer, &conns, &handler);
    });
    Server { tcp: TcpServer::start(listener, "opentsdbhttp", serve), http_conns }
}

impl Server {
    pub fn local_addr(&self) -> SocketAddr {
        self.tcp.listener.local_addr()
    }

    pub fn must_stop(self) {
        let addr = self.local_addr();
        infof!("stopping HTTP OpenTSDB server at {}...", quoted(addr));
        self.tcp.close_listener();
        self.http_conns.must_shutdown(addr);
        self.tcp.close_conns();
        infof!("OpenTSDB HTTP server at {} has been stopped", quoted(addr));
    }
}
