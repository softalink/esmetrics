//! An HTTP server standing in for the object storages in tests.
use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use parking_lot::Mutex;
use vm_http::headers::Headers;
use vm_http::httpserver::{self, ServeOptions};
use vm_http::url::Values;

/// A received request.
#[derive(Clone, Default)]
pub(crate) struct Received {
    pub method: String,
    /// The path and the query string as sent.
    pub uri: String,
    /// The decoded path.
    pub path: String,
    pub query: Values,
    pub headers: Headers,
    pub body: Vec<u8>,
}

impl Received {
    pub fn body_str(&self) -> &str {
        std::str::from_utf8(&self.body).unwrap()
    }
}

pub(crate) struct Answer {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
}

impl Answer {
    pub fn new(status: u16, body: impl Into<Vec<u8>>) -> Answer {
        Answer { status, headers: Vec::new(), body: body.into() }
    }

    pub fn with_header(mut self, name: &'static str, value: impl Into<String>) -> Answer {
        self.headers.push((name, value.into()));
        self
    }
}

pub(crate) struct Server {
    addrs: Vec<String>,
    pub url: String,
    requests: Arc<Mutex<Vec<Received>>>,
}

impl Server {
    pub fn start(answer: impl Fn(&Received) -> Answer + Send + Sync + 'static) -> Server {
        static NEXT_IP: AtomicU32 = AtomicU32::new(1);
        // Servers are known by their address.
        let n = NEXT_IP.fetch_add(1, Ordering::Relaxed);
        let addrs = vec![format!("127.0.{}.{}:0", 8 + n / 250, 1 + n % 250)];
        let requests: Arc<Mutex<Vec<Received>>> = Arc::default();
        let log = Arc::clone(&requests);
        let handler = httpserver::handler(move |w, r| {
            let mut received = Received {
                method: r.method.clone(),
                uri: r.request_uri.clone(),
                path: r.url.path.clone(),
                query: r.url.query(),
                headers: r.headers.clone(),
                body: Vec::new(),
            };
            r.body.read_to_end(&mut received.body).unwrap();
            log.lock().push(received.clone());
            let answer = answer(&received);
            for (name, value) in &answer.headers {
                w.headers_mut().set(name, value);
            }
            w.write_header(answer.status);
            // The client may have gone.
            let _ = w.write_all(&answer.body);
            true
        });
        httpserver::serve(&addrs, handler, ServeOptions { disable_builtin_routes: true, ..Default::default() });
        let url = format!("http://{}", httpserver::local_addr(&addrs[0]).unwrap());
        Server { addrs, url, requests }
    }

    /// Returns the requests received since the last call.
    pub fn take_requests(&self) -> Vec<Received> {
        std::mem::take(&mut self.requests.lock())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = httpserver::stop(&self.addrs);
    }
}
