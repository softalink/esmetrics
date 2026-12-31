//! A small blocking HTTP/1.1 client, standing in for Go's `net/http` client: TLS, proxies,
//! redirects, timeouts, connection reuse and streaming response bodies.
mod transport;
mod upload;

use std::io::{self, Read};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};

pub use transport::{Proxy, Transport};

use parking_lot::Mutex;

use crate::cancel::Canceler;
use crate::headers::Headers;
use crate::url::Url;
use esm_runtime::redact;
use esm_util::contextutil::Context as Cancellation;

/// Like Go, at most this many requests are made while following redirects.
const MAX_REQUESTS: usize = 10;

/// An outgoing request.
#[derive(Clone, Debug)]
pub struct Request {
    pub method: String,
    pub url: Url,
    pub headers: Headers,
    /// Overrides the `Host` header; empty means the host of `url`.
    pub host: String,
    pub body: Option<Arc<[u8]>>,
    /// A body to send while it is read, instead of `body`.
    pub body_stream: Option<BodyStream>,
    /// Bounds the whole exchange, including reading the response body.
    pub deadline: Option<Instant>,
    /// Aborts the exchange once the request is sent, when the client of a proxy leaves.
    pub cancel: Option<Canceler>,
    /// Interrupts the whole exchange at once when canceled, including dialing.
    pub context: Option<Cancellation>,
}

/// A request body which can be sent only once. Clones share the reader.
#[derive(Clone)]
pub struct BodyStream {
    pub(crate) reader: Arc<Mutex<Box<dyn Read + Send>>>,
    /// `None` if unknown.
    pub(crate) content_length: Option<u64>,
}

impl BodyStream {
    pub fn new(reader: impl Read + Send + 'static, content_length: Option<u64>) -> Self {
        BodyStream { reader: Arc::new(Mutex::new(Box::new(reader))), content_length }
    }
}

impl std::fmt::Debug for BodyStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BodyStream").field("content_length", &self.content_length).finish_non_exhaustive()
    }
}

impl Request {
    pub fn new(method: &str, url: &str) -> Result<Request> {
        Ok(Self::from_url(method, Url::parse(url)?))
    }

    pub fn from_url(method: &str, url: Url) -> Request {
        Request {
            method: method.to_owned(),
            url,
            headers: Headers::new(),
            host: String::new(),
            body: None,
            body_stream: None,
            deadline: None,
            cancel: None,
            context: None,
        }
    }

    pub fn get(url: &str) -> Result<Request> {
        Self::new("GET", url)
    }

    pub fn with_body(mut self, body: impl Into<Arc<[u8]>>) -> Self {
        self.body = Some(body.into());
        self
    }

    pub fn set_basic_auth(&mut self, username: &str, password: &str) {
        use base64::Engine;
        let token = base64::engine::general_purpose::STANDARD.encode(format!("{username}:{password}"));
        self.headers.set("Authorization", &format!("Basic {token}"));
    }

    /// The `Host` header value.
    pub fn effective_host(&self) -> &str {
        if self.host.is_empty() { &self.url.host } else { &self.host }
    }
}

/// A response with a streaming body.
pub struct Response {
    pub status: u16,
    pub headers: Headers,
    /// `None` if unknown, e.g. for chunked or transparently decompressed bodies.
    pub content_length: Option<u64>,
    pub body: Box<dyn Read + Send>,
}

impl Response {
    /// A response which isn't backed by a connection, for [`RoundTripper`] fakes.
    pub fn new(status: u16, body: impl Into<Vec<u8>>) -> Response {
        let body = body.into();
        Response {
            status,
            headers: Headers::new(),
            content_length: Some(body.len() as u64),
            body: Box::new(io::Cursor::new(body)),
        }
    }

    /// Reads the whole body.
    pub fn bytes(mut self) -> io::Result<Vec<u8>> {
        let mut data = Vec::new();
        self.body.read_to_end(&mut data)?;
        Ok(data)
    }
}

impl std::fmt::Debug for Response {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Response").field("status", &self.status).field("headers", &self.headers).finish_non_exhaustive()
    }
}

/// Performs one exchange without following redirects, like Go's `http.RoundTripper`.
pub trait RoundTripper: Send + Sync {
    fn round_trip(&self, request: &Request) -> Result<Response>;
}

/// A transport with a redirect policy and a timeout, like Go's `http.Client`.
#[derive(Clone)]
pub struct Client {
    pub transport: Arc<dyn RoundTripper>,
    /// Bounds each call of [`send`](Self::send), including reading the response body.
    pub timeout: Option<Duration>,
    /// Otherwise 3xx responses are returned to the caller.
    pub follow_redirects: bool,
    /// Called with the next and the first URL before each redirect, which an error prevents.
    pub check_redirect: Option<fn(&Url, &Url) -> Result<()>>,
}

impl Default for Client {
    fn default() -> Self {
        Self::new(default_transport())
    }
}

/// The transport shared by the clients which don't need their own, like `http.DefaultTransport`.
pub fn default_transport() -> Arc<Transport> {
    static TRANSPORT: std::sync::LazyLock<Arc<Transport>> = std::sync::LazyLock::new(Default::default);
    Arc::clone(&TRANSPORT)
}

fn is_same_or_subdomain(host: &str, base: &str) -> bool {
    host == base || host.strip_suffix(base).is_some_and(|h| h.ends_with('.'))
}

impl Client {
    pub fn new(transport: Arc<dyn RoundTripper>) -> Self {
        Self { transport, timeout: None, follow_redirects: true, check_redirect: None }
    }

    pub fn get(&self, url: &str) -> Result<Response> {
        self.send(Request::get(url)?)
    }

    /// Sends `request`, following redirects. Non-2xx statuses aren't errors.
    pub fn send(&self, mut request: Request) -> Result<Response> {
        if let Some(timeout) = self.timeout {
            let deadline = Instant::now() + timeout;
            request.deadline = Some(request.deadline.map_or(deadline, |d| d.min(deadline)));
        }
        // Errors name the request like Go's `*url.Error`.
        let what = {
            let method = request.method.to_ascii_lowercase();
            let (first, rest) = method.split_at(method.len().min(1));
            format!("{}{rest} {:?}", first.to_ascii_uppercase(), request.url.redacted())
        };
        self.follow(request).context(what)
    }

    fn follow(&self, mut request: Request) -> Result<Response> {
        let first_url = request.url.clone();
        let origin = first_url.hostname();
        for _ in 0..MAX_REQUESTS {
            let response = self.transport.round_trip(&request)?;
            // A streamed body can't be sent again.
            let may_follow = self.follow_redirects && request.body_stream.is_none();
            if !may_follow || !matches!(response.status, 301 | 302 | 303 | 307 | 308) {
                return Ok(response);
            }
            let Some(location) = response.headers.get("Location") else { return Ok(response) };
            let url = resolve_reference(&request.url, location)?;
            if let Some(check) = self.check_redirect {
                check(&url, &first_url)?;
            }
            // Credentials don't travel to other domains.
            if !is_same_or_subdomain(url.hostname(), origin) {
                for name in ["Authorization", "Cookie", "WWW-Authenticate", "Proxy-Authorization"] {
                    request.headers.remove(name);
                }
                request.host.clear();
            }
            if matches!(response.status, 301..=303) {
                if request.method != "HEAD" {
                    request.method = "GET".to_owned();
                }
                request.body = None;
                request.headers.remove("Content-Type");
            }
            request.url = url;
            // Reading the small body lets the connection be reused.
            let _ = io::copy(&mut response.body.take(2 << 10), &mut io::sink());
        }
        bail!("stopped after {MAX_REQUESTS} redirects")
    }
}

/// Resolves a `Location` header against the request URL (RFC 3986).
fn resolve_reference(base: &Url, location: &str) -> Result<Url> {
    let reference = Url::parse(location)
        .map_err(|e| anyhow!("failed to parse Location header {:?}: {e}", redact::url(location)))?;
    if !reference.scheme.is_empty() {
        return Ok(reference);
    }
    let mut url = reference.clone();
    url.scheme.clone_from(&base.scheme);
    if !reference.host.is_empty() {
        return Ok(url);
    }
    url.host.clone_from(&base.host);
    url.user.clone_from(&base.user);
    let path = reference.escaped_path();
    if path.is_empty() {
        url.path.clone_from(&base.path);
        url.raw_path.clone_from(&base.raw_path);
        if reference.raw_query.is_empty() && !reference.force_query {
            url.raw_query.clone_from(&base.raw_query);
        }
        return Ok(url);
    }
    let joined = if path.starts_with('/') {
        path
    } else {
        let base_path = base.escaped_path();
        format!("{}/{path}", base_path.rsplit_once('/').map_or("", |(dir, _)| dir))
    };
    url.set_path(&remove_dot_segments(&joined))?;
    Ok(url)
}

fn remove_dot_segments(path: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut segments = path.split('/').skip(1).peekable();
    while let Some(segment) = segments.next() {
        if segment != "." && segment != ".." {
            out.push(segment);
            continue;
        }
        if segment == ".." {
            out.pop();
        }
        // A trailing dot segment names a directory.
        if segments.peek().is_none() {
            out.push("");
        }
    }
    format!("/{}", out.join("/"))
}

esm_runtime::inventory::submit! { esm_runtime::fscore::HttpsFetcher(fetch_url) }

/// Fetches `url` over http or https, returning the status and the body. It is the
/// [`HttpsFetcher`](esm_runtime::fscore::HttpsFetcher) of `https://` password files.
pub fn fetch_url(url: &str) -> Result<(u16, Vec<u8>)> {
    let client = Client { timeout: Some(Duration::from_secs(30)), ..Client::default() };
    let response = client.get(url)?;
    let status = response.status;
    Ok((status, response.bytes()?))
}

/// `fscore.ReadFileOrHTTP`, with https support.
pub fn read_file_or_http(path: &str) -> Result<Vec<u8>> {
    if !esm_runtime::fscore::is_http_url(path) {
        return std::fs::read(path).with_context(|| format!("cannot read {path:?}"));
    }
    let shown = redact::url(path);
    let (status, body) = fetch_url(path).with_context(|| format!("cannot fetch {shown:?}"))?;
    if status != 200 {
        let len = body.len();
        bail!("unexpected status code when fetching {shown:?}: {status}, expecting 200; response: {len} bytes");
    }
    Ok(body)
}

/// `fscore.ReadPasswordFromFileOrHTTP`, with https support.
pub fn read_password_from_file_or_http(path: &str) -> Result<String> {
    let data = read_file_or_http(path)?;
    Ok(String::from_utf8_lossy(&data).trim_end().to_owned())
}

#[cfg(test)]
mod tests;
