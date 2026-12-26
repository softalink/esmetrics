//! `lib/ingestserver/opentsdbhttp`: a minimal HTTP/1.1 server for `/api/put`.
//!
//! `lib/httpserver` isn't available to this crate, so basic auth isn't checked here.
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use vm_runtime::{fatalf, infof};

use super::{ConnsMap, Counters, accept_loop, must_listen_tcp, shutdown_listener};

/// A decoded request.
#[derive(Debug, Default)]
pub struct HttpRequest {
    /// The request URI.
    pub uri: String,
    /// The `Content-Encoding` header.
    pub content_encoding: String,
    pub body: Vec<u8>,
}

pub type HttpHandler = Arc<dyn Fn(&HttpRequest) -> anyhow::Result<()> + Send + Sync>;

const MAX_HEADER_BYTES: u64 = 1 << 20;
/// Bodies are limited by `-opentsdbhttp.maxInsertRequestSize` once read; this bounds the buffer.
const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;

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

fn read_exact_into(r: &mut impl Read, dst: &mut Vec<u8>, n: usize) -> io::Result<()> {
    if n > MAX_BODY_BYTES || dst.len() + n > MAX_BODY_BYTES {
        return Err(invalid("too big request body"));
    }
    if r.take(n as u64).read_to_end(dst)? != n {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(())
}

/// Reads one request and returns it with whether the connection stays open.
fn read_request(r: &mut impl BufRead) -> io::Result<(HttpRequest, bool)> {
    let request_line = read_line(r)?;
    let mut parts = request_line.split(' ');
    let (Some(_method), Some(uri), Some(version)) = (parts.next(), parts.next(), parts.next()) else {
        return Err(invalid("malformed request line"));
    };
    let mut req = HttpRequest { uri: uri.to_owned(), ..Default::default() };
    let mut keep_alive = version == "HTTP/1.1";
    let (mut length, mut chunked) = (0, false);
    let mut header_bytes = 0;
    loop {
        let line = read_line(r)?;
        if line.is_empty() {
            break;
        }
        header_bytes += line.len() as u64;
        if header_bytes > MAX_HEADER_BYTES {
            return Err(invalid("too big request headers"));
        }
        let (name, value) = line.split_once(':').ok_or_else(|| invalid("malformed header"))?;
        let value = value.trim();
        match name.to_ascii_lowercase().as_str() {
            "content-length" => length = value.parse().map_err(|_| invalid("bad Content-Length"))?,
            "content-encoding" => req.content_encoding = value.to_owned(),
            "transfer-encoding" => chunked = value.eq_ignore_ascii_case("chunked"),
            "connection" => keep_alive = !value.eq_ignore_ascii_case("close"),
            _ => {}
        }
    }
    if !chunked {
        read_exact_into(r, &mut req.body, length)?;
        return Ok((req, keep_alive));
    }
    loop {
        let size = read_line(r)?;
        let size = size.split(';').next().unwrap_or_default().trim();
        let size = usize::from_str_radix(size, 16).map_err(|_| invalid("bad chunk size"))?;
        if size == 0 {
            while !read_line(r)?.is_empty() {}
            return Ok((req, keep_alive));
        }
        read_exact_into(r, &mut req.body, size)?;
        read_line(r)?;
    }
}

/// Serves the requests of one connection; `r` reads from `c`.
pub(super) fn serve_conn(r: impl Read, mut c: &TcpStream, handler: &HttpHandler) {
    let counters = Counters::new("opentsdbhttp", "tcp");
    if c.set_read_timeout(Some(Duration::from_secs(60))).is_err() {
        return;
    }
    let mut r = BufReader::new(r);
    // A read error means the client is gone or isn't speaking HTTP.
    while let Ok((req, keep_alive)) = read_request(&mut r) {
        counters.requests.inc();
        let response = match handler(&req) {
            Ok(()) => "HTTP/1.1 204 No Content\r\n\r\n".to_owned(),
            Err(e) => {
                counters.errors.inc();
                let body = format!("{e:#}\n");
                format!(
                    "HTTP/1.1 400 Bad Request\r\nContent-Type: text/plain; charset=utf-8\r\n\
                     Content-Length: {}\r\n\r\n{body}",
                    body.len()
                )
            }
        };
        if c.write_all(response.as_bytes()).is_err() || !keep_alive {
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
    let serve = Arc::new(move |c: TcpStream| serve_conn(&c, &c, &handler));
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
