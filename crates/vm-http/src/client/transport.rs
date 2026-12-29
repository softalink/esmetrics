//! The HTTP/1.1 exchange with its connection pool.
use std::borrow::Cow;
use std::collections::HashMap;
use std::io::{self, Read};
use std::net::Shutdown;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use parking_lot::Mutex;
use vm_runtime::os::{self, PollFd};
use vm_util::contextutil::{CancelHook, Context as Cancellation};

use super::upload::{self, SendError, Sent};
use super::{Request, Response, RoundTripper};
use crate::cancel::Canceler;
use crate::headers::Headers;
use crate::netutil::{self, BoxStream, DialFunc, Stream};
use crate::promauth::Config;
use crate::proxy::{http_connect, proxy_from_environment, socks5_handshake};
use crate::tls::TlsConfig;
use crate::url::Url;
use crate::wire::{BareLf, Framing, Wire};

const MAX_RESPONSE_HEADER_BYTES: usize = 10 << 20;
const DIAL_TIMEOUT: Duration = Duration::from_secs(30);
/// Go's `TLSHandshakeTimeout` of the default transport.
const TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// Long enough to stand for no timeout.
const NO_TIMEOUT: Duration = Duration::from_secs(365 * 24 * 3600);
/// How long to look for the response of a server which stopped reading the request.
const EARLY_RESPONSE_TIMEOUT: Duration = Duration::from_millis(50);

fn is_timeout(err: &anyhow::Error) -> bool {
    let kind = err.downcast_ref::<io::Error>().map(io::Error::kind);
    matches!(kind, Some(io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut))
}

/// Which proxy a [`Transport`] uses.
#[derive(Clone, Debug, Default)]
#[allow(clippy::large_enum_variant)] // One per transport.
pub enum Proxy {
    /// `HTTP_PROXY`, `HTTPS_PROXY` and `NO_PROXY`.
    #[default]
    Environment,
    None,
    /// An `http`, `https`, `socks5` or `tls+socks5` proxy.
    Url(Url),
}

#[derive(Clone)]
struct Idle {
    since: Instant,
    wire: Arc<Mutex<Option<Wire>>>,
}

type Pool = Arc<Mutex<HashMap<String, Vec<Idle>>>>;

/// Connections to HTTP servers, like Go's `http.Transport`. Cloning copies the settings and
/// shares nothing but them.
pub struct Transport {
    pub dial: DialFunc,
    pub tls: Arc<TlsConfig>,
    pub proxy: Proxy,
    /// The settings for the proxy: the TLS settings of the connection to it, and the authorization and the
    /// headers, which only the proxy gets: in the `CONNECT` request, or in a plain HTTP request, which it
    /// forwards. Without them `tls` is used for the proxy, too.
    pub proxy_auth: Option<Arc<Config>>,
    /// Use `tls` for the proxy instead of the TLS settings of `proxy_auth`.
    pub share_tls_with_proxy: bool,
    pub disable_keep_alives: bool,
    /// The limit for all the hosts together.
    pub max_idle_conns: usize,
    pub max_idle_conns_per_host: usize,
    pub idle_conn_timeout: Duration,
    /// Zero means no limit besides the deadline of the request.
    pub tls_handshake_timeout: Duration,
    pub response_header_timeout: Option<Duration>,
    /// Don't ask for gzip on the caller's behalf.
    pub disable_compression: bool,
    pool: Pool,
}

impl Default for Transport {
    fn default() -> Self {
        Self {
            dial: Arc::new(netutil::dial_maybe_srv),
            tls: Arc::default(),
            proxy: Proxy::default(),
            proxy_auth: None,
            share_tls_with_proxy: false,
            disable_keep_alives: false,
            max_idle_conns: 100,
            max_idle_conns_per_host: 2,
            idle_conn_timeout: Duration::from_secs(90),
            tls_handshake_timeout: TLS_HANDSHAKE_TIMEOUT,
            response_header_timeout: None,
            disable_compression: false,
            pool: Pool::default(),
        }
    }
}

impl Clone for Transport {
    fn clone(&self) -> Self {
        Self {
            dial: Arc::clone(&self.dial),
            tls: Arc::clone(&self.tls),
            proxy: self.proxy.clone(),
            proxy_auth: self.proxy_auth.clone(),
            share_tls_with_proxy: self.share_tls_with_proxy,
            disable_keep_alives: self.disable_keep_alives,
            max_idle_conns: self.max_idle_conns,
            max_idle_conns_per_host: self.max_idle_conns_per_host,
            idle_conn_timeout: self.idle_conn_timeout,
            tls_handshake_timeout: self.tls_handshake_timeout,
            response_header_timeout: self.response_header_timeout,
            disable_compression: self.disable_compression,
            pool: Pool::default(),
        }
    }
}

/// The address to dial for `url`, with the default port added.
fn dial_address(url: &Url) -> String {
    let host = url.host.as_str();
    let default_port = match url.scheme.as_str() {
        "https" | "tls+socks5" => "443",
        "socks5" => "1080",
        _ => "80",
    };
    if url.port().is_empty() && !host.starts_with("srv+") {
        format!("{}:{default_port}", host.strip_suffix(':').unwrap_or(host))
    } else {
        host.to_owned()
    }
}

impl Transport {
    /// Closes the connections waiting for reuse.
    pub fn close_idle_connections(&self) {
        self.pool.lock().clear();
    }

    fn proxy_for(&self, url: &Url) -> Result<Option<Url>> {
        match &self.proxy {
            Proxy::None => Ok(None),
            // Fail before anything is dialed.
            Proxy::Url(u) if u.host.is_empty() => bail!("invalid proxy URL {:?}: missing host", u.redacted()),
            Proxy::Url(u) => Ok(Some(u.clone())),
            Proxy::Environment => proxy_from_environment(url),
        }
    }

    fn take_idle(&self, key: &str) -> Option<Wire> {
        let mut pool = self.pool.lock();
        let conns = pool.get_mut(key)?;
        while let Some(idle) = conns.pop() {
            let Some(wire) = idle.wire.lock().take() else { continue };
            // Anything readable on an idle connection means that the server closed it, or that it sent more than
            // its response, which must not be taken for the next one. This may be decrypted already.
            let is_clean = !is_readable(&wire) && !wire.stream.has_buffered_data();
            if idle.since.elapsed() < self.idle_conn_timeout && is_clean {
                return Some(wire);
            }
        }
        None
    }

    fn connect(&self, url: &Url, proxy: Option<&Url>, request: &Request) -> Result<Wire> {
        let (deadline, context) = (request.deadline, request.context.as_ref());
        let timeout = deadline.map_or(DIAL_TIMEOUT, |d| {
            d.saturating_duration_since(Instant::now()).clamp(Duration::from_millis(1), DIAL_TIMEOUT)
        });
        let target = dial_address(url);
        let address = proxy.map_or_else(|| target.clone(), dial_address);
        let mut stream = self.dial(&address, timeout, context)?;
        let _guard = interrupt_on_cancel(context, &stream)?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        if let Some(proxy) = proxy {
            stream = self.through_proxy(stream, proxy, url, &target, deadline)?;
        }
        if url.scheme == "https" {
            stream = self.start_tls(&self.tls, stream, url.hostname(), deadline)?;
        }
        let mut wire = Wire::new(stream, BareLf::Accepted);
        wire.deadline = deadline;
        Ok(wire)
    }

    /// Dials on another thread if there is a context, so that its cancellation is noticed at once.
    fn dial(&self, address: &str, timeout: Duration, context: Option<&Cancellation>) -> Result<BoxStream> {
        let Some(context) = context else { return Ok((self.dial)(address, timeout)?) };
        let (tx, rx) = crossbeam_channel::bounded(1);
        let (dial, address) = (Arc::clone(&self.dial), address.to_owned());
        std::thread::Builder::new().name("dial".to_owned()).spawn(move || {
            let _ = tx.send(dial(&address, timeout));
        })?;
        crossbeam_channel::select! {
            recv(rx) -> stream => Ok(stream??),
            recv(context.done()) -> _ => bail!("context canceled"),
        }
    }

    /// Starts TLS with the handshake done, so that a silent peer can't block the request.
    fn start_tls(
        &self,
        tls: &TlsConfig,
        stream: BoxStream,
        host: &str,
        deadline: Option<Instant>,
    ) -> Result<BoxStream> {
        let mut stream = tls.connect(stream, host)?;
        let timeout = if self.tls_handshake_timeout.is_zero() { NO_TIMEOUT } else { self.tls_handshake_timeout };
        let limit = Instant::now() + timeout;
        let (until, error) = match deadline {
            Some(d) if d < limit => (d, "context deadline exceeded"),
            _ => (limit, "net/http: TLS handshake timeout"),
        };
        stream.handshake(until).map_err(|e| match e.kind() {
            io::ErrorKind::TimedOut => io::Error::new(e.kind(), error),
            _ => e,
        })?;
        // For what may follow before the request, such as a `CONNECT` through this stream.
        let left = deadline.map_or(DIAL_TIMEOUT, |d| d.saturating_duration_since(Instant::now()));
        let left = left.clamp(Duration::from_millis(1), DIAL_TIMEOUT);
        stream.set_read_timeout(Some(left))?;
        stream.set_write_timeout(Some(left))?;
        Ok(Box::new(stream))
    }

    fn through_proxy(
        &self,
        mut stream: BoxStream,
        proxy: &Url,
        url: &Url,
        target: &str,
        deadline: Option<Instant>,
    ) -> Result<BoxStream> {
        if matches!(proxy.scheme.as_str(), "https" | "tls+socks5") {
            let tls = match &self.proxy_auth {
                Some(ac) if !self.share_tls_with_proxy => {
                    ac.get_tls_config().context("cannot initialize the TLS config of the proxy")?
                }
                _ => Arc::clone(&self.tls),
            };
            stream = self.start_tls(&tls, stream, proxy.hostname(), deadline)?;
        }
        match proxy.scheme.as_str() {
            "socks5" | "tls+socks5" => {
                socks5_handshake(&mut stream, proxy.user.as_ref(), target)
                    .with_context(|| format!("cannot connect through proxy {:?}", proxy.redacted()))?;
            }
            "http" | "https" | "" => {
                // Plain http requests are sent to the proxy as they are.
                if url.scheme == "https" {
                    let mut connect = Request::from_url("CONNECT", url.clone());
                    self.set_proxy_headers(proxy, &mut connect)?;
                    http_connect(&mut stream, target, &connect.headers)
                        .with_context(|| format!("cannot connect through proxy {:?}", proxy.redacted()))?;
                }
            }
            scheme => bail!("unsupported proxy scheme {scheme:?}"),
        }
        Ok(stream)
    }

    /// Adds what is meant for `proxy` to a request which it reads. This replaces headers of the request
    /// with the same names. Credentials in the URL of the proxy take priority. Unlike in Go, the request keeps
    /// its host, which tells the proxy the destination.
    fn set_proxy_headers(&self, proxy: &Url, request: &mut Request) -> Result<()> {
        if let Some(ac) = &self.proxy_auth {
            let auth = ac.get_auth_header().context("cannot obtain Proxy-Authorization headers")?;
            if !auth.is_empty() {
                request.headers.set("Proxy-Authorization", &auth);
            }
            for (name, value) in ac.http_headers_no_auth().iter().filter(|(name, _)| !name.eq_ignore_ascii_case("Host"))
            {
                request.headers.set(name, value);
            }
        }
        if let Some(auth) = proxy_authorization(proxy) {
            request.headers.set("Proxy-Authorization", &auth);
        }
        Ok(())
    }

    /// Writes the request head and body. `absolute` requests the full URL, for plain HTTP proxies.
    fn write_request(&self, wire: &mut Wire, request: &Request, absolute: bool, gzip: bool) -> Result<Sent, SendError> {
        let url = &request.url;
        let target = if absolute {
            format!("{}://{}{}", url.scheme, request.effective_host(), url.request_uri())
        } else {
            url.request_uri()
        };
        let mut head = format!("{} {target} HTTP/1.1\r\n", request.method).into_bytes();
        let mut push = |name: &str, value: &[u8]| {
            head.extend_from_slice(name.as_bytes());
            head.extend_from_slice(b": ");
            // Line breaks would split the header.
            head.extend(value.iter().map(|&b| if b == b'\r' || b == b'\n' { b' ' } else { b }));
            head.extend_from_slice(b"\r\n");
        };
        push("Host", request.effective_host().as_bytes());
        let h = &request.headers;
        if !h.contains("User-Agent") {
            push("User-Agent", b"Go-http-client/1.1");
        }
        for (name, value) in h.iter_bytes() {
            if !["Host", "Content-Length", "Transfer-Encoding"].iter().any(|n| n.eq_ignore_ascii_case(name))
                && !(name.eq_ignore_ascii_case("User-Agent") && value.is_empty())
            {
                push(name, value);
            }
        }
        if !h.contains("Authorization")
            && let Some(user) = &url.user
        {
            use base64::Engine;
            let creds = format!("{}:{}", user.username, user.password.as_deref().unwrap_or(""));
            let creds = base64::engine::general_purpose::STANDARD.encode(creds);
            push("Authorization", format!("Basic {creds}").as_bytes());
        }
        let length = match (&request.body_stream, &request.body) {
            (Some(stream), _) => stream.content_length,
            (None, Some(body)) => Some(body.len() as u64),
            (None, None) => matches!(request.method.as_str(), "POST" | "PUT" | "PATCH").then_some(0),
        };
        match length {
            Some(n) => push("Content-Length", n.to_string().as_bytes()),
            None if request.body_stream.is_some() => push("Transfer-Encoding", b"chunked"),
            None => {}
        }
        if gzip {
            push("Accept-Encoding", b"gzip");
        }
        if self.disable_keep_alives {
            push("Connection", b"close");
        }
        head.extend_from_slice(b"\r\n");
        if let Some(body) = &request.body_stream {
            // A client which still sends its body can't be told from one which has hung up.
            let shutdown = request.cancel.as_ref().and_then(|c| c.shutdown.clone());
            return upload::send(wire, head, body, &Canceler { client: None, shutdown });
        }
        match &request.body {
            Some(body) if body.len() <= 16 << 10 => {
                head.extend_from_slice(body);
                wire.write_all(&head)?;
            }
            Some(body) => {
                wire.write_all(&head)?;
                wire.write_all(body)?;
            }
            None => wire.write_all(&head)?,
        }
        Ok(Sent::All)
    }
}

fn is_canceled(request: &Request) -> bool {
    request.context.as_ref().is_some_and(Cancellation::is_canceled)
}

/// Shuts the connection down if the context gets canceled while the result exists.
fn interrupt_on_cancel(context: Option<&Cancellation>, stream: &BoxStream) -> io::Result<Option<CancelHook>> {
    let Some(context) = context else { return Ok(None) };
    // Its own descriptor stays valid if the stream is closed first. The socket may be a unix one, too: only what all
    // the sockets have is used.
    // SAFETY: `stream` keeps its descriptor open during the call.
    let socket = unsafe { os::dup_tcp(stream.raw_fd()) }?;
    Ok(Some(context.after_cancel(move || _ = socket.shutdown(Shutdown::Both))))
}

fn proxy_authorization(proxy: &Url) -> Option<String> {
    use base64::Engine;
    let user = proxy.user.as_ref()?;
    let creds = format!("{}:{}", user.username, user.password.as_deref().unwrap_or(""));
    Some(format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(creds)))
}

fn is_readable(wire: &Wire) -> bool {
    let mut fds = [PollFd { fd: wire.stream.raw_fd(), events: os::POLLIN, revents: 0 }];
    os::poll(&mut fds, Some(Duration::ZERO)).is_ok_and(|n| n > 0)
}

pub(super) struct Head {
    status: u16,
    headers: Headers,
    http11: bool,
}

impl Head {
    /// Whether the actual response follows this one.
    pub(super) fn is_interim(&self) -> bool {
        self.status < 200 && self.status != 101
    }
}

pub(super) fn parse_head(buf: &[u8]) -> Result<Option<(Head, usize)>> {
    let mut slots = [httparse::EMPTY_HEADER; 128];
    let mut many;
    let mut response = httparse::Response::new(&mut slots);
    let mut config = httparse::ParserConfig::default();
    config.allow_spaces_after_header_name_in_responses(true);
    let result = match config.parse_response(&mut response, buf) {
        Err(httparse::Error::TooManyHeaders) => {
            many = vec![httparse::EMPTY_HEADER; 8192];
            response = httparse::Response::new(&mut many);
            config.parse_response(&mut response, buf)
        }
        other => other,
    };
    let httparse::Status::Complete(len) = result.map_err(|e| anyhow!("malformed HTTP response: {e}"))? else {
        return Ok(None);
    };
    let mut headers = Headers::new();
    for h in response.headers.iter() {
        headers.add_bytes(h.name, h.value.trim_ascii());
    }
    let status = response.code.context("malformed HTTP status line")?;
    Ok(Some((Head { status, headers, http11: response.version == Some(1) }, len)))
}

/// Whether `data` holds the empty line which ends a head.
fn has_head_end(data: &[u8]) -> bool {
    data.windows(2).any(|w| w == b"\n\n") || data.windows(3).any(|w| w == b"\n\r\n")
}

fn read_head(wire: &mut Wire) -> Result<Head> {
    let too_large = || anyhow!("net/http: server response headers exceeded {MAX_RESPONSE_HEADER_BYTES} bytes; aborted");
    // The limit covers the interim responses too.
    let mut interim = 0;
    let mut scanned: usize = 0;
    loop {
        let buffered = wire.buffered();
        // Parsing a large head again after every read would take quadratic time.
        let worth_parsing = buffered.len() <= 4096 || has_head_end(&buffered[scanned.saturating_sub(2)..]);
        if worth_parsing && let Some((head, len)) = parse_head(buffered)? {
            wire.pos += len;
            if interim + len > MAX_RESPONSE_HEADER_BYTES {
                return Err(too_large());
            }
            // Skip interim responses such as `100 Continue`.
            if head.is_interim() {
                interim += len;
                scanned = 0;
                continue;
            }
            return Ok(head);
        }
        scanned = buffered.len();
        if interim + scanned > MAX_RESPONSE_HEADER_BYTES {
            return Err(too_large());
        }
        if wire.fill()? == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "unexpected EOF").into());
        }
    }
}

/// How the body of a response is delimited, with the checks of Go's `readTransfer`.
fn framing_of(method: &str, head: &Head) -> Result<Framing> {
    let mut chunked = false;
    let mut encodings = head.headers.values("Transfer-Encoding");
    // Go ignores the header of HTTP/1.0 responses.
    if head.http11
        && let Some(encoding) = encodings.next()
    {
        if encodings.next().is_some() {
            bail!("too many transfer encodings");
        }
        if !encoding.eq_ignore_ascii_case("chunked") {
            bail!("unsupported transfer encoding: {encoding:?}");
        }
        chunked = true;
    }
    let mut lengths = head.headers.values("Content-Length");
    let length = lengths.next();
    if let Some(first) = length
        && lengths.any(|other| other != first)
    {
        bail!("http: message cannot contain multiple Content-Length headers");
    }
    let length = match length {
        Some("") => bail!("invalid empty Content-Length \"\""),
        Some(v) => {
            let n = v.bytes().all(|b| b.is_ascii_digit()).then(|| v.parse::<i64>().ok()).flatten();
            let n = n.and_then(|n| u64::try_from(n).ok());
            Some(n.ok_or_else(|| anyhow!("bad Content-Length {v:?}"))?)
        }
        None => None,
    };
    Ok(if method == "HEAD" || head.status < 200 || head.status == 204 || head.status == 304 {
        Framing::Done
    } else if chunked {
        Framing::ChunkSize
    } else {
        match length {
            None => Framing::UntilClose,
            Some(0) => Framing::Done,
            Some(n) => Framing::Length(n),
        }
    })
}

/// Where a connection goes after its response.
struct Reuse {
    pool: Pool,
    key: String,
    max: usize,
    max_total: usize,
    idle_timeout: Duration,
}

/// The response body, which gives the connection back once read to the end.
struct Body {
    guard: Option<CancelHook>,
    wire: Option<Wire>,
    reuse: Option<Reuse>,
}

impl Body {
    fn release(&mut self) {
        self.guard = None;
        if let Some(mut wire) = self.wire.take()
            && let Some(Reuse { pool, key, max, max_total, idle_timeout }) = self.reuse.take()
            && wire.framing == Framing::Done
            && wire.buffered().is_empty()
        {
            wire.deadline = None;
            wire.cancel = None;
            wire.release_buffer();
            let mut pool = pool.lock();
            // Connections to hosts which aren't requested any more must not stay forever.
            pool.retain(|_, conns| {
                conns.retain(|c| c.since.elapsed() < idle_timeout);
                !conns.is_empty()
            });
            let total: usize = pool.values().map(Vec::len).sum();
            let conns = pool.entry(key).or_default();
            if conns.len() < max && total < max_total {
                conns.push(Idle { since: Instant::now(), wire: Arc::new(Mutex::new(Some(wire))) });
            }
        }
    }
}

impl Read for Body {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let Some(wire) = &mut self.wire else { return Ok(0) };
        let result = wire.read_body(buf);
        // An interrupted connection may look like the end of the body.
        if self.guard.as_ref().is_some_and(CancelHook::is_canceled) {
            return Err(io::Error::other("context canceled"));
        }
        let n = result?;
        if wire.framing == Framing::Done {
            self.release();
        }
        Ok(n)
    }
}

impl Drop for Body {
    fn drop(&mut self) {
        // A body with nothing left, e.g. of a 204 response, is complete without any read.
        self.release();
    }
}

/// Decompresses a gzip body, consuming the framing behind it so the connection is reused.
struct GzipBody(flate2::read::MultiGzDecoder<Body>);

impl Read for GzipBody {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read(buf)?;
        if n == 0 && !buf.is_empty() {
            io::copy(self.0.get_mut(), &mut io::sink())?;
        }
        Ok(n)
    }
}

impl RoundTripper for Transport {
    fn round_trip(&self, request: &Request) -> Result<Response> {
        if is_canceled(request) {
            bail!("context canceled");
        }
        self.exchange(request).map_err(|e| if is_canceled(request) { anyhow!("context canceled") } else { e })
    }
}

impl Transport {
    fn exchange(&self, request: &Request) -> Result<Response> {
        let url = &request.url;
        if url.scheme != "http" && url.scheme != "https" {
            bail!("unsupported protocol scheme {:?}", url.scheme);
        }
        if url.host.is_empty() {
            bail!("http: no Host in request URL");
        }
        for (name, value) in request.headers.iter_bytes() {
            if value.iter().any(|&b| b != b'\t' && b.is_ascii_control()) {
                // Don't include the value, since it may be sensitive.
                bail!("net/http: invalid header field value for {name:?}");
            }
        }
        let proxy = self.proxy_for(url)?;
        let via = proxy.as_ref().map(ToString::to_string).unwrap_or_default();
        let key = format!("{}://{}|{via}", url.scheme, url.host);
        let mut request = Cow::Borrowed(request);
        let http_proxy = proxy.as_ref().filter(|p| url.scheme == "http" && !p.scheme.ends_with("socks5"));
        if let Some(proxy) = http_proxy {
            self.set_proxy_headers(proxy, request.to_mut())?;
        }
        let (request, absolute) = (request.as_ref(), http_proxy.is_some());
        let gzip = !self.disable_compression
            && request.method != "HEAD"
            && !request.headers.contains("Accept-Encoding")
            && !request.headers.contains("Range");
        loop {
            let (mut wire, reused) = match self.take_idle(&key) {
                Some(mut wire) => {
                    wire.deadline = request.deadline;
                    (wire, true)
                }
                None => (self.connect(url, proxy.as_ref(), request)?, false),
            };
            let guard = interrupt_on_cancel(request.context.as_ref(), &wire.stream)?;
            // Without a deadline the socket must not keep the previous one.
            wire.stream.set_read_timeout(None)?;
            wire.stream.set_write_timeout(None)?;
            let sent = self.write_request(&mut wire, request, absolute, gzip);
            wire.cancel.clone_from(&request.cancel);
            let head_deadline = self.response_header_timeout.map(|t| Instant::now() + t);
            wire.deadline = match (request.deadline, head_deadline) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            let (head, all_sent) = match sent {
                Ok(sent) => (read_head(&mut wire), sent == Sent::All),
                Err(SendError::Body(e)) => return Err(e.into()),
                Err(SendError::Connection(e)) => {
                    // The server may have responded before it closed the connection.
                    wire.deadline = Some(Instant::now() + EARLY_RESPONSE_TIMEOUT);
                    (read_head(&mut wire).map_err(|_| e.into()), false)
                }
            };
            let head = match head {
                Ok(head) => head,
                // A reused connection may have been closed by the server just now.
                Err(ref e)
                    if reused
                        && !is_timeout(e)
                        && request.body_stream.is_none()
                        && !is_canceled(request)
                        && (!all_sent || matches!(request.method.as_str(), "GET" | "HEAD" | "OPTIONS"))
                        && !request.cancel.as_ref().is_some_and(Canceler::is_canceled) =>
                {
                    continue;
                }
                Err(e) if is_timeout(&e) && head_deadline.is_some_and(|d| d <= Instant::now()) => {
                    bail!("net/http: timeout awaiting response headers");
                }
                Err(e) => return Err(e),
            };
            wire.deadline = request.deadline;
            if request.deadline.is_none() {
                wire.stream.set_read_timeout(None)?;
            }
            wire.framing = framing_of(&request.method, &head)?;
            // It takes precedence over the length, as in Go.
            let is_chunked = head.http11 && head.headers.contains("Transfer-Encoding");
            let close = self.disable_keep_alives
                || !all_sent
                // Only 101 gets here, after which the server may speak another protocol.
                || head.status < 200
                || head.headers.has_token("Connection", "close")
                || !head.http11 && !head.headers.has_token("Connection", "keep-alive")
                || wire.framing == Framing::UntilClose;
            let content_length = match wire.framing {
                Framing::Done => Some(0),
                Framing::Length(n) => Some(n),
                _ => None,
            };
            let reuse = (!close).then(|| Reuse {
                pool: Arc::clone(&self.pool),
                key: key.clone(),
                max: self.max_idle_conns_per_host,
                max_total: self.max_idle_conns,
                idle_timeout: self.idle_conn_timeout,
            });
            let mut body = Body { guard, wire: Some(wire), reuse };
            if content_length == Some(0) {
                body.release();
            }
            let mut headers = head.headers;
            if is_chunked {
                headers.remove("Content-Length");
            }
            let compressed = gzip && headers.value("Content-Encoding").eq_ignore_ascii_case("gzip");
            let response = if compressed && content_length != Some(0) {
                headers.remove("Content-Encoding");
                headers.remove("Content-Length");
                Response {
                    status: head.status,
                    headers,
                    content_length: None,
                    body: Box::new(GzipBody(flate2::read::MultiGzDecoder::new(body))),
                }
            } else {
                Response { status: head.status, headers, content_length, body: Box::new(body) }
            };
            return Ok(response);
        }
    }
}
