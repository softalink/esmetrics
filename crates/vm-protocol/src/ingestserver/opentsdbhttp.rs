//! `lib/ingestserver/opentsdbhttp`: a minimal HTTP/1.1 server for `/api/put`.
//!
//! `lib/httpserver` isn't available to this crate, so basic auth isn't checked here.
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use vm_runtime::{clock, fatalf, infof};
use vm_util::httperror::ErrorWithStatusCode;

use super::{ConnsMap, Counters, accept_loop, must_listen_tcp, shutdown_listener};

/// A request whose body hasn't been read yet.
pub struct HttpRequest<'a> {
    /// The request URI.
    pub uri: String,
    /// The `Content-Encoding` header.
    pub content_encoding: String,
    /// The body as it arrives from the client. The handler limits its size and concurrency.
    pub body: &'a mut dyn Read,
}

pub type HttpHandler = Arc<dyn Fn(&mut HttpRequest<'_>) -> anyhow::Result<()> + Send + Sync>;

const MAX_HEADER_BYTES: u64 = 1 << 20;
/// How much of a body the handler didn't read is skipped to keep the connection, as `net/http` does.
const MAX_SKIPPED_BODY_BYTES: u64 = 256 << 10;
/// How long `net/http` lets the client read the response before closing a connection with unread data.
const RST_AVOIDANCE_DELAY: Duration = Duration::from_millis(500);

fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_owned())
}

fn read_line(r: &mut impl BufRead) -> io::Result<String> {
    let mut line = String::new();
    r.take(MAX_HEADER_BYTES).read_line(&mut line)?;
    if !line.ends_with('\n') {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    line.truncate(line.trim_end_matches(['\r', '\n']).len());
    Ok(line)
}

struct Head {
    uri: String,
    content_encoding: String,
    keep_alive: bool,
    chunked: bool,
    length: u64,
    /// The client waits for `100 Continue` before it sends the body.
    expect_continue: bool,
}

/// Reads the request line and the headers.
fn read_head(r: &mut impl BufRead) -> io::Result<Head> {
    let request_line = read_line(r)?;
    let mut parts = request_line.split(' ');
    let (Some(_method), Some(uri), Some(version)) = (parts.next(), parts.next(), parts.next()) else {
        return Err(invalid("malformed request line"));
    };
    let mut head = Head {
        uri: uri.to_owned(),
        content_encoding: String::new(),
        keep_alive: version == "HTTP/1.1",
        chunked: false,
        length: 0,
        expect_continue: false,
    };
    let mut header_bytes = 0;
    loop {
        let line = read_line(r)?;
        if line.is_empty() {
            // Only HTTP/1.1 has it, and it means nothing without a body.
            head.expect_continue &= version == "HTTP/1.1" && (head.chunked || head.length > 0);
            return Ok(head);
        }
        header_bytes += line.len() as u64;
        if header_bytes > MAX_HEADER_BYTES {
            return Err(invalid("too big request headers"));
        }
        let (name, value) = line.split_once(':').ok_or_else(|| invalid("malformed header"))?;
        let value = value.trim();
        match name.to_ascii_lowercase().as_str() {
            "content-length" => head.length = value.parse().map_err(|_| invalid("bad Content-Length"))?,
            "content-encoding" => head.content_encoding = value.to_owned(),
            "transfer-encoding" => head.chunked = value.eq_ignore_ascii_case("chunked"),
            "connection" => head.keep_alive = !value.eq_ignore_ascii_case("close"),
            "expect" => {
                head.expect_continue = value.split(',').any(|v| v.trim().eq_ignore_ascii_case("100-continue"));
            }
            _ => {}
        }
    }
}

/// The body of one request.
struct Body<'r, R> {
    r: &'r mut R,
    /// The unread bytes of the current chunk, or of the whole body if it isn't chunked.
    remaining: u64,
    chunked: bool,
    /// Whether the CRLF after a chunk is still to be read.
    in_chunk: bool,
    done: bool,
    failed: bool,
    /// Where `100 Continue` goes before the first read, if the client waits for it.
    send_continue: Option<&'r TcpStream>,
}

impl<'r, R: BufRead> Body<'r, R> {
    fn new(r: &'r mut R, head: &Head, c: &'r TcpStream) -> Self {
        let remaining = if head.chunked { 0 } else { head.length };
        let done = !head.chunked && remaining == 0;
        let send_continue = head.expect_continue.then_some(c);
        Self { r, remaining, chunked: head.chunked, in_chunk: false, done, failed: false, send_continue }
    }

    fn next_chunk(&mut self) -> io::Result<()> {
        if self.in_chunk {
            read_line(self.r)?;
        }
        let size = read_line(self.r)?;
        let size = size.split(';').next().unwrap_or_default().trim();
        self.remaining = u64::from_str_radix(size, 16).map_err(|_| invalid("bad chunk size"))?;
        self.in_chunk = true;
        if self.remaining == 0 {
            while !read_line(self.r)?.is_empty() {}
            self.done = true;
        }
        Ok(())
    }

    fn read_data(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(mut c) = self.send_continue.take() {
            c.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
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
        if self.failed || self.send_continue.is_some() {
            return false;
        }
        // One byte more tells whether the body goes on.
        let mut rest = self.take(MAX_SKIPPED_BODY_BYTES + 1);
        io::copy(&mut rest, &mut io::sink()).is_ok() && self.done
    }
}

impl<R: BufRead> Read for Body<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.failed {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let res = self.read_data(buf);
        self.failed = res.as_ref().is_err_and(|e| e.kind() != io::ErrorKind::Interrupted);
        res
    }
}

/// The status of an `ErrorWithStatusCode` in `e`, also inside an I/O error.
fn status_of(e: &anyhow::Error) -> Option<u16> {
    let in_io =
        || e.chain().find_map(|e| e.downcast_ref::<io::Error>()?.get_ref()?.downcast_ref::<ErrorWithStatusCode>());
    e.downcast_ref::<ErrorWithStatusCode>().or_else(in_io).map(|e| e.status_code)
}

/// Serves the requests of one connection; `r` reads from `c`.
pub(super) fn serve_conn(r: impl Read, mut c: &TcpStream, handler: &HttpHandler) {
    let counters = Counters::new("opentsdbhttp", "tcp");
    if c.set_read_timeout(Some(Duration::from_secs(60))).is_err() {
        return;
    }
    let mut r = BufReader::new(r);
    // A read error means the client is gone or isn't speaking HTTP.
    while let Ok(head) = read_head(&mut r) {
        counters.requests.inc();
        let mut body = Body::new(&mut r, &head, c);
        let mut req = HttpRequest { uri: head.uri, content_encoding: head.content_encoding, body: &mut body };
        let res = handler(&mut req);
        let keep_alive = body.skip() && head.keep_alive;
        let close = if keep_alive { "" } else { "Connection: close\r\n" };
        let response = match res {
            Ok(()) => format!("HTTP/1.1 204 No Content\r\n{close}\r\n"),
            Err(e) => {
                counters.errors.inc();
                let message = format!("{e:#}\n");
                // Go's `httpserver.Errorf` sends the status of the error, if it has one.
                let status = if status_of(&e) == Some(503) { "503 Service Unavailable" } else { "400 Bad Request" };
                format!(
                    "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\n\
                     Content-Length: {}\r\n{close}\r\n{message}",
                    message.len()
                )
            }
        };
        if c.write_all(response.as_bytes()).is_err() {
            return;
        }
        if !keep_alive {
            if !body.done {
                // Closing with unread data resets the connection, which may lose the response.
                let _ = c.shutdown(Shutdown::Write);
                clock::sleep(RST_AVOIDANCE_DELAY);
            }
            return;
        }
    }
}

/// An HTTP server for OpenTSDB.
pub struct Server {
    listener: TcpListener,
    stopping: Arc<AtomicBool>,
    conns: Arc<ConnsMap>,
    thread: JoinHandle<()>,
}

pub fn must_start(addr: &str, handler: HttpHandler) -> Server {
    infof!("starting HTTP OpenTSDB server at {}", addr);
    let listener = must_listen_tcp("HTTP OpenTSDB", addr);
    let stopping = Arc::new(AtomicBool::new(false));
    let conns = Arc::new(ConnsMap::new("opentsdbhttp"));
    let serve = Arc::new(move |c: &TcpStream| serve_conn(c, c, &handler));
    let thread = match listener.try_clone() {
        Ok(ln) => {
            let (conns, stopping) = (Arc::clone(&conns), Arc::clone(&stopping));
            std::thread::spawn(move || accept_loop(ln, &conns, &stopping, "opentsdbhttp", serve))
        }
        Err(e) => fatalf!("cannot start HTTP OpenTSDB collector at {}: {}", addr, e),
    };
    Server { listener, stopping, conns, thread }
}

impl Server {
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    pub fn must_stop(self) {
        infof!("stopping HTTP OpenTSDB server...");
        self.stopping.store(true, Ordering::SeqCst);
        shutdown_listener(&self.listener);
        self.conns.close_all(Duration::ZERO);
        let _ = self.thread.join();
        infof!("OpenTSDB HTTP server has been stopped");
    }
}
