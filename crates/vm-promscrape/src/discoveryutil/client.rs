//! The HTTP client of the discovery APIs.
use std::io::{self, Read};
use std::net::{Shutdown, TcpStream};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use crossbeam_channel::{Receiver, Sender, bounded, select};
use parking_lot::Mutex;
use vm_http::client::{Client as Http, Proxy, Request, Response, RoundTripper};
use vm_http::httputil::new_transport;
use vm_http::netutil::{BoxStream, DialError, DialFunc, dial_maybe_srv, dial_tcp, new_stat_dial_func};
use vm_http::promauth::{Config as AuthConfig, HttpClientConfig};
use vm_http::proxy::ProxyUrl;
use vm_http::url::Url;
use vm_runtime::flag;
use vm_runtime::gofmt::{Quoted, format_duration};
use vm_runtime::metrics::{Counter, get_or_create_counter};

use crate::redact::redact_url;

flag!(MAX_CONCURRENCY: i64, "promscrape.discovery.concurrency", 100,
    "The maximum number of concurrent requests to Prometheus autodiscovery API (Consul, Kubernetes, etc.)");
flag!(MAX_WAIT_TIME: Duration, "promscrape.discovery.concurrentWaitTime", Duration::from_secs(60),
    "The maximum duration for waiting to perform API requests if more than -promscrape.discovery.concurrency requests are simultaneously performed");

/// The longest wait for the response of a long-polling request.
pub const BLOCKING_CLIENT_READ_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// The longest wait for the response of any other request.
pub const DEFAULT_CLIENT_READ_TIMEOUT: Duration = Duration::from_secs(60);

/// Changes a request before it is sent.
pub type RequestCallback<'a> = &'a dyn Fn(&mut Request);
/// Sees a response before its status is checked.
pub type ResponseCallback<'a> = &'a dyn Fn(&mut Response);

struct Metrics {
    requests: Arc<Counter>,
    retries: Arc<Counter>,
}

static METRICS: LazyLock<Metrics> = LazyLock::new(|| Metrics {
    requests: get_or_create_counter("vm_promscrape_discovery_requests_total"),
    retries: get_or_create_counter("vm_promscrape_discovery_retries_total"),
});

vm_runtime::inventory::submit! {
    vm_runtime::metrics::Init(|| {
        LazyLock::force(&METRICS);
    })
}

/// The default client for API requests.
pub fn get_http_client() -> Http {
    Http { timeout: Some(Duration::from_secs(30)), ..Http::default() }
}

/// Cancellation, like Go's `context.Context`.
#[derive(Clone)]
pub struct Context {
    cancel: Arc<Mutex<Option<Sender<()>>>>,
    done: Receiver<()>,
}

impl Default for Context {
    fn default() -> Self {
        let (tx, rx) = bounded(0);
        Self { cancel: Arc::new(Mutex::new(Some(tx))), done: rx }
    }
}

impl Context {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancel.lock().take();
    }

    pub fn is_canceled(&self) -> bool {
        self.cancel.lock().is_none()
    }

    /// Disconnects when canceled, for `select!`.
    pub fn done(&self) -> &Receiver<()> {
        &self.done
    }

    /// Sleeps for `d`; returns false at once if canceled.
    pub fn sleep(&self, d: Duration) -> bool {
        matches!(self.done.recv_timeout(d), Err(crossbeam_channel::RecvTimeoutError::Timeout))
    }
}

/// The sockets of a client, so that `stop` can interrupt the requests in progress.
#[derive(Default)]
pub(crate) struct Sockets {
    stopped: bool,
    handles: Vec<Socket>,
}

enum Socket {
    Tcp(TcpStream),
    Unix(UnixStream),
}

impl Socket {
    fn shutdown(&self) {
        let _ = match self {
            Socket::Tcp(s) => s.shutdown(Shutdown::Both),
            Socket::Unix(s) => s.shutdown(Shutdown::Both),
        };
    }

    fn is_closed(&self) -> bool {
        let fd = match self {
            Socket::Tcp(s) => std::os::fd::AsRawFd::as_raw_fd(s),
            Socket::Unix(s) => std::os::fd::AsRawFd::as_raw_fd(s),
        };
        let mut poll = libc::pollfd { fd, events: libc::POLLRDHUP, revents: 0 };
        // SAFETY: one valid pollfd and a zero timeout.
        let n = unsafe { libc::poll(&mut poll, 1, 0) };
        n > 0 && poll.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLRDHUP) != 0
    }
}

impl Sockets {
    /// Interrupts the reads of all the connections and fails the later dials.
    pub(crate) fn stop(sockets: &Mutex<Sockets>) {
        let mut sockets = sockets.lock();
        sockets.stopped = true;
        sockets.handles.drain(..).for_each(|s| s.shutdown());
    }

    fn add(sockets: &Mutex<Sockets>, socket: io::Result<Socket>) -> io::Result<()> {
        let socket = socket?;
        let mut sockets = sockets.lock();
        if sockets.stopped {
            return Err(io::Error::other("context canceled"));
        }
        // The duplicates would keep the closed connections open.
        sockets.handles.retain(|s| {
            let closed = s.is_closed();
            if closed {
                s.shutdown();
            }
            !closed
        });
        sockets.handles.push(socket);
        Ok(())
    }
}

/// A dial function whose connections can be interrupted through `sockets`.
pub(crate) fn dial_func(unix_path: Option<String>, sockets: Arc<Mutex<Sockets>>) -> DialFunc {
    Arc::new(move |addr: &str, timeout: Duration| {
        let error = |network, source| DialError { network, addr: Some(redact_url(addr).into_owned()), source };
        if let Some(path) = &unix_path {
            let conn = UnixStream::connect(path).map_err(|e| error("unix", e))?;
            Sockets::add(&sockets, conn.try_clone().map(Socket::Unix)).map_err(|e| error("unix", e))?;
            return Ok(Box::new(conn) as BoxStream);
        }
        // SRV names are resolved inside `dial_maybe_srv`, which hides the socket.
        if addr.starts_with("srv+") {
            return dial_maybe_srv(addr, timeout);
        }
        let conn = dial_tcp(addr, timeout)?;
        Sockets::add(&sockets, conn.try_clone().map(Socket::Tcp)).map_err(|e| error("tcp", e))?;
        Ok(Box::new(conn) as BoxStream)
    })
}

/// A client with its read timeout.
pub struct HttpClient {
    pub client: Http,
    pub read_timeout: Duration,
}

/// Talks to the API server passed to [`Client::new`].
pub struct Client {
    /// For short requests.
    pub client: HttpClient,
    /// For long-polling requests.
    blocking_client: HttpClient,
    api_server: String,
    auth: Option<Arc<AuthConfig>>,
    proxy: Option<ProxyUrl>,
    proxy_auth: Option<Arc<AuthConfig>>,
    context: Context,
    sockets: Arc<Mutex<Sockets>>,
}

/// The process-wide limit of concurrent requests.
fn limit() -> &'static (Sender<()>, Receiver<()>) {
    static LIMIT: LazyLock<(Sender<()>, Receiver<()>)> =
        LazyLock::new(|| bounded((*MAX_CONCURRENCY.get()).max(1) as usize));
    &LIMIT
}

impl Client {
    pub fn new(
        api_server: &str,
        auth: Option<Arc<AuthConfig>>,
        proxy: Option<ProxyUrl>,
        proxy_auth: Option<Arc<AuthConfig>>,
        http_config: &HttpClientConfig,
    ) -> Result<Client> {
        let url = Url::parse(api_server)
            .map_err(|_| anyhow!("cannot parse apiServer={}", Quoted(&redact_url(api_server))))?;
        let mut api_server = api_server.to_owned();
        let mut unix_path = None;
        if url.scheme == "unix" {
            unix_path = Some(url.path.clone());
            api_server = "http://unix".to_owned();
        }
        let sockets = Arc::new(Mutex::new(Sockets::default()));
        let dial = new_stat_dial_func("vm_promscrape_discovery", dial_func(unix_path, Arc::clone(&sockets)));
        let http = |read_timeout: Duration, max_idle: usize| {
            let mut transport = new_transport("vm_promscrape_discovery");
            if let Some(url) = proxy.as_ref().and_then(|p| p.url.clone()) {
                transport.proxy = Proxy::Url(url);
            }
            transport.max_idle_conns_per_host = max_idle;
            transport.response_header_timeout = Some(read_timeout);
            transport.dial = Arc::clone(&dial);
            let transport: Arc<dyn RoundTripper> = match &auth {
                Some(ac) => ac.new_round_tripper(transport),
                None => Arc::new(transport),
            };
            let mut client = Http::new(transport);
            client.timeout = Some(read_timeout);
            client.follow_redirects = http_config.follow_redirects != Some(false);
            HttpClient { client, read_timeout }
        };
        Ok(Client {
            client: http(DEFAULT_CLIENT_READ_TIMEOUT, (*MAX_CONCURRENCY.get()).max(1) as usize),
            blocking_client: http(BLOCKING_CLIENT_READ_TIMEOUT, 1000),
            api_server,
            auth,
            proxy,
            proxy_auth,
            context: Context::new(),
            sockets,
        })
    }

    /// Canceled by [`stop`](Self::stop).
    pub fn context(&self) -> &Context {
        &self.context
    }

    /// The API server address. It may hold credentials.
    pub fn api_server(&self) -> &str {
        &self.api_server
    }

    /// The body of the response for `path`, under the concurrency limit.
    pub fn get_api_response(&self, path: &str) -> Result<Vec<u8>> {
        self.limited(&self.context, path, None, None)
    }

    pub fn get_api_response_with_req_params(&self, path: &str, modify: RequestCallback) -> Result<Vec<u8>> {
        self.limited(&self.context, path, Some(modify), None)
    }

    pub fn get_api_response_with_params_ctx(
        &self,
        ctx: &Context,
        path: &str,
        modify: Option<RequestCallback>,
        inspect: Option<ResponseCallback>,
    ) -> Result<Vec<u8>> {
        self.limited(ctx, path, modify, inspect)
    }

    /// Like [`get_api_response`](Self::get_api_response) for long polling: without the
    /// concurrency limit and with a longer timeout.
    pub fn get_blocking_api_response(&self, path: &str, inspect: Option<ResponseCallback>) -> Result<Vec<u8>> {
        self.fetch(&self.context, &self.blocking_client, path, None, inspect)
    }

    /// Canceling `ctx` stops the retries; only [`stop`](Self::stop) interrupts a request.
    pub fn get_blocking_api_response_ctx(
        &self,
        ctx: &Context,
        path: &str,
        inspect: Option<ResponseCallback>,
    ) -> Result<Vec<u8>> {
        self.fetch(ctx, &self.blocking_client, path, None, inspect)
    }

    /// Cancels the requests in progress.
    pub fn stop(&self) {
        self.context.cancel();
        Sockets::stop(&self.sockets);
    }

    fn limited(
        &self,
        ctx: &Context,
        path: &str,
        modify: Option<RequestCallback>,
        inspect: Option<ResponseCallback>,
    ) -> Result<Vec<u8>> {
        let (acquire, release) = limit();
        let wait = *MAX_WAIT_TIME.get();
        select! {
            send(acquire, ()) -> _ => {}
            recv(ctx.done()) -> _ => bail!("context canceled"),
            default(wait) => bail!(
                "too many outstanding requests to {}; try increasing -promscrape.discovery.concurrentWaitTime={} or -promscrape.discovery.concurrency={}",
                Quoted(&redact_url(&self.api_server)),
                format_duration(wait),
                MAX_CONCURRENCY.get()
            ),
        }
        let res = self.fetch(ctx, &self.client, path, modify, inspect);
        let _ = release.recv();
        res
    }

    fn fetch(
        &self,
        ctx: &Context,
        client: &HttpClient,
        path: &str,
        modify: Option<RequestCallback>,
        inspect: Option<ResponseCallback>,
    ) -> Result<Vec<u8>> {
        let request_url = format!("{}{path}", self.api_server);
        let shown = redact_url(&request_url);
        let shown = Quoted(&shown);
        if ctx.is_canceled() || self.context.is_canceled() {
            bail!("cannot fetch {shown}: context canceled");
        }
        let mut req = Request::get(&request_url).map_err(|_| anyhow!("cannot parse {shown}"))?;
        req.deadline = Some(Instant::now() + client.read_timeout);
        if let Some(ac) = &self.auth {
            ac.set_headers(&mut req, true).map_err(|e| anyhow!("cannot set request headers for {shown}: {e:#}"))?;
        }
        if let (Some(proxy), Some(ac)) = (&self.proxy, &self.proxy_auth) {
            proxy
                .set_headers(Some(ac), &mut req)
                .map_err(|e| anyhow!("cannot set request proxy headers for {shown}: {e:#}"))?;
        }
        if let Some(modify) = modify {
            modify(&mut req);
        }
        let named = req.url.redacted();
        let visible = redact_url(&request_url);
        let sanitize = |e: String| e.replace(&named, &visible).replace(&request_url, &visible);
        let mut resp = send_with_retry(ctx, client, &req)
            .map_err(|e| anyhow!("cannot fetch {shown}: {}", sanitize(format!("{e:#}"))))?;
        let mut data = Vec::new();
        resp.body
            .read_to_end(&mut data)
            .map_err(|e| anyhow!("cannot read response from {shown}: {}", sanitize(e.to_string())))?;
        if let Some(inspect) = inspect {
            inspect(&mut resp);
        }
        if resp.status != 200 {
            bail!(
                "unexpected status code returned from {shown}: {}; expecting 200; response body: {}",
                resp.status,
                Quoted(&String::from_utf8_lossy(&data))
            );
        }
        Ok(data)
    }
}

/// Whether the server closed a kept-alive connection under the request.
fn is_closed_connection(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        c.downcast_ref::<io::Error>().is_some_and(|e| {
            matches!(
                e.kind(),
                io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionAborted | io::ErrorKind::NotConnected
            )
        })
    })
}

fn send_with_retry(ctx: &Context, client: &HttpClient, req: &Request) -> Result<Response> {
    METRICS.requests.inc();
    // `Ok` once no further attempt is needed.
    let attempt = || match client.client.send(req.clone()) {
        Ok(resp) if resp.status != 429 => Ok(Ok(resp)),
        Err(e) if !is_closed_connection(&e) => Ok(Err(e)),
        res => Err(res),
    };
    if let Ok(res) = attempt() {
        return res;
    }
    // The second attempt is immediate, in case the server closed the idle connection,
    // then the pauses double until the deadline.
    let mut pause = Duration::from_secs(1);
    loop {
        METRICS.retries.inc();
        let last = match attempt() {
            Ok(res) => return res,
            Err(res) => res,
        };
        pause *= 2;
        let left = req.deadline.map_or(pause, |d| d.saturating_duration_since(Instant::now()));
        if !ctx.sleep(pause.min(left)) || left <= pause {
            return last;
        }
    }
}
