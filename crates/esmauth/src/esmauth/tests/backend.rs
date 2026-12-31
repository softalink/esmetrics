//! A minimal HTTP server for tests, like `httptest.Server`.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use esm_http::url::{Url, Values};

pub(in super::super) struct BackendRequest {
    pub target: String,
    pub host: String,
    /// Sorted by name.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl BackendRequest {
    pub fn header(&self, name: &str) -> &str {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map_or("", |(_, v)| v)
    }

    pub fn path(&self) -> String {
        Url::parse_request_uri(&self.target).unwrap().path
    }

    pub fn query(&self) -> Values {
        Url::parse_request_uri(&self.target).unwrap().query()
    }

    /// `requested_url=...` like many handlers of the Go tests.
    pub fn requested_url(&self) -> String {
        format!("requested_url=http://{}{}", self.host, self.target)
    }
}

#[derive(Default)]
pub(in super::super) struct BackendResponse {
    /// 0 means 200.
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: String,
}

impl BackendResponse {
    pub fn text(body: impl Into<String>) -> Self {
        BackendResponse { body: body.into(), ..Self::default() }
    }

    pub fn status(status: u16) -> Self {
        BackendResponse { status, ..Self::default() }
    }
}

type Handler = dyn Fn(&BackendRequest) -> BackendResponse + Send + Sync;

pub(in super::super) struct Backend {
    addr: SocketAddr,
    is_closed: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

fn read_request(conn: &mut BufReader<TcpStream>) -> Option<BackendRequest> {
    let mut line = String::new();
    conn.read_line(&mut line).ok().filter(|&n| n > 0)?;
    let target = line.split(' ').nth(1)?.to_owned();
    let mut request = BackendRequest { target, host: String::new(), headers: Vec::new(), body: Vec::new() };
    loop {
        let mut line = String::new();
        conn.read_line(&mut line).ok()?;
        let Some((name, value)) = line.trim_end().split_once(": ") else {
            if line.trim().is_empty() {
                break;
            }
            // A header without a value.
            request.headers.push((line.trim_end().trim_end_matches(':').to_owned(), String::new()));
            continue;
        };
        if name == "Host" {
            value.clone_into(&mut request.host);
        } else {
            request.headers.push((name.to_owned(), value.to_owned()));
        }
    }
    request.headers.sort();
    request.body = vec![0; request.header("Content-Length").parse().unwrap_or(0)];
    conn.read_exact(&mut request.body).ok()?;
    if request.header("Transfer-Encoding") == "chunked" {
        loop {
            let mut size = String::new();
            conn.read_line(&mut size).ok()?;
            let size = usize::from_str_radix(size.trim(), 16).unwrap();
            let mut chunk = vec![0; size + 2];
            conn.read_exact(&mut chunk).ok()?;
            if size == 0 {
                break;
            }
            request.body.extend_from_slice(&chunk[..size]);
        }
    }
    Some(request)
}

fn serve_conn(conn: TcpStream, handler: &Handler) {
    let mut conn = BufReader::new(conn);
    let Some(request) = read_request(&mut conn) else { return };
    let response = handler(&request);
    let status = if response.status == 0 { 200 } else { response.status };
    let mut out = format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\n", response.body.len());
    for (name, value) in &response.headers {
        out += &format!("{name}: {value}\r\n");
    }
    out += "Connection: close\r\n\r\n";
    let _ = conn.get_mut().write_all((out + &response.body).as_bytes());
}

impl Backend {
    pub fn start(handler: impl Fn(&BackendRequest) -> BackendResponse + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        Self::on(listener, handler)
    }

    pub fn on(
        listener: TcpListener,
        handler: impl Fn(&BackendRequest) -> BackendResponse + Send + Sync + 'static,
    ) -> Self {
        let addr = listener.local_addr().unwrap();
        let is_closed = Arc::new(AtomicBool::new(false));
        let handler: Arc<Handler> = Arc::new(handler);
        let thread = std::thread::spawn({
            let is_closed = Arc::clone(&is_closed);
            move || {
                for conn in listener.incoming().map_while(Result::ok) {
                    if is_closed.load(Ordering::SeqCst) {
                        break;
                    }
                    let handler = Arc::clone(&handler);
                    std::thread::spawn(move || serve_conn(conn, &*handler));
                }
            }
        });
        Backend { addr, is_closed, thread: Some(thread) }
    }

    /// The URL without a trailing slash.
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        self.is_closed.store(true, Ordering::SeqCst);
        // Wakes the listener.
        let _ = TcpStream::connect(self.addr);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
