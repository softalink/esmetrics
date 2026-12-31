//! A local fake API server for the tests of the mechanisms.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use parking_lot::Mutex;

use esm_protocol::promutil::Labels;

/// A request seen by the server.
#[derive(Clone, Debug, Default)]
pub(crate) struct Req {
    pub method: String,
    /// The path with the query.
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Req {
    pub fn header(&self, name: &str) -> &str {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map_or("", |(_, v)| v)
    }
}

/// What the server answers.
pub(crate) enum Reply {
    /// Status, extra headers and body.
    Full(u16, Vec<(String, String)>, String),
    /// Never answers, like a long poll, until the client hangs up.
    Hang,
    /// Sends the body as the start of a chunked response which never ends.
    Stream(String),
}

pub(crate) fn ok(body: impl Into<String>) -> Reply {
    Reply::Full(200, Vec::new(), body.into())
}

pub(crate) fn status(code: u16, body: impl Into<String>) -> Reply {
    Reply::Full(code, Vec::new(), body.into())
}

pub(crate) struct Server {
    pub url: String,
    addr: std::net::SocketAddr,
    stop: Arc<AtomicBool>,
    requests: Arc<Mutex<Vec<Req>>>,
    /// Connections whose response is still open.
    open: Arc<AtomicUsize>,
}

type Handler = Arc<dyn Fn(&Req) -> Reply + Send + Sync>;

impl Server {
    pub fn new(handler: impl Fn(&Req) -> Reply + Send + Sync + 'static) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let open = Arc::new(AtomicUsize::new(0));
        let handler: Handler = Arc::new(handler);
        let (s, r, o) = (Arc::clone(&stop), Arc::clone(&requests), Arc::clone(&open));
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                if s.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(conn) = conn else { break };
                let (h, r, o) = (Arc::clone(&handler), Arc::clone(&r), Arc::clone(&o));
                std::thread::spawn(move || serve(conn, &h, &r, &o));
            }
        });
        Server { url: format!("http://{addr}"), addr, stop, requests, open }
    }

    /// `host:port`.
    pub fn host(&self) -> String {
        self.addr.to_string()
    }

    pub fn requests(&self) -> Vec<Req> {
        self.requests.lock().clone()
    }

    pub fn open_responses(&self) -> usize {
        self.open.load(Ordering::SeqCst)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr);
    }
}

fn read_request(r: &mut BufReader<TcpStream>) -> Option<Req> {
    let mut line = String::new();
    if r.read_line(&mut line).ok()? == 0 {
        return None;
    }
    let mut parts = line.split_whitespace();
    let mut req = Req { method: parts.next()?.to_owned(), path: parts.next()?.to_owned(), ..Req::default() };
    loop {
        line.clear();
        r.read_line(&mut line).ok()?;
        let Some((k, v)) = line.trim_end().split_once(':') else { break };
        req.headers.push((k.to_owned(), v.trim().to_owned()));
    }
    let mut body = vec![0; req.header("content-length").parse().unwrap_or(0)];
    r.read_exact(&mut body).ok()?;
    req.body = String::from_utf8_lossy(&body).into_owned();
    Some(req)
}

fn serve(conn: TcpStream, handler: &Handler, requests: &Mutex<Vec<Req>>, open: &AtomicUsize) {
    let Ok(mut w) = conn.try_clone() else { return };
    let mut r = BufReader::new(conn);
    while let Some(req) = read_request(&mut r) {
        requests.lock().push(req.clone());
        match handler(&req) {
            Reply::Full(code, headers, body) => {
                let extra: String = headers.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
                let head = format!("HTTP/1.1 {code} X\r\nContent-Length: {}\r\n{extra}\r\n", body.len());
                if w.write_all(head.as_bytes()).and_then(|()| w.write_all(body.as_bytes())).is_err() {
                    return;
                }
            }
            reply @ (Reply::Hang | Reply::Stream(_)) => {
                if let Reply::Stream(body) = reply {
                    let mut out = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_owned();
                    if !body.is_empty() {
                        out.push_str(&format!("{:x}\r\n{body}\r\n", body.len()));
                    }
                    if w.write_all(out.as_bytes()).is_err() {
                        return;
                    }
                }
                open.fetch_add(1, Ordering::SeqCst);
                // Returns once the client closes the connection.
                let _ = r.read(&mut [0; 1]);
                open.fetch_sub(1, Ordering::SeqCst);
                return;
            }
        }
    }
}

/// Labels from name/value pairs, like `promutil.NewLabelsFromMap`.
pub(crate) fn labels(pairs: &[(&str, &str)]) -> Labels<'static> {
    Labels::from_map(pairs.iter().copied())
}

/// Waits up to 5 seconds for `cond`.
#[track_caller]
pub(crate) fn wait_for(what: &str, cond: impl Fn() -> bool) {
    for _ in 0..1000 {
        if cond() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("timed out waiting for {what}");
}
