//! The HTTP client of one target.
use std::io::{self, Read};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use vm_http::client::{Client as HttpClient, Proxy, Request, Response, RoundTripper};
use vm_http::httputil::new_transport;
use vm_http::netutil::{BoxStream, DialError, DialFunc, new_stat_dial_func};
use vm_runtime::gofmt::Quoted;
use vm_runtime::metrics::{Counter, get_or_create_counter};
use vm_util::chunkedbuffer;

use crate::flags::{DISABLE_COMPRESSION, DISABLE_KEEP_ALIVE, MAX_RESPONSE_HEADERS_SIZE};
use crate::redact::{redact_text, redact_url};
use crate::scrapework::{ReadDataFn, ScrapeWork};

struct Metrics {
    max_scrape_size_exceeded: Arc<Counter>,
    timed_out: Arc<Counter>,
    ok: Arc<Counter>,
    requests: Arc<Counter>,
}

static METRICS: LazyLock<Metrics> = LazyLock::new(|| Metrics {
    max_scrape_size_exceeded: get_or_create_counter("vm_promscrape_max_scrape_size_exceeded_errors_total"),
    timed_out: get_or_create_counter("vm_promscrape_scrapes_timed_out_total"),
    ok: get_or_create_counter("vm_promscrape_scrapes_total{status_code=\"200\"}"),
    requests: get_or_create_counter("vm_promscrape_scrape_requests_total"),
});

vm_runtime::inventory::submit! {
    vm_runtime::metrics::Init(|| {
        LazyLock::force(&METRICS);
    })
}

pub(crate) fn max_scrape_size_exceeded() -> &'static Counter {
    &METRICS.max_scrape_size_exceeded
}

pub(crate) struct Client {
    client: HttpClient,
    config: Arc<ScrapeWork>,
    /// Set for plain HTTP targets behind a proxy, which get the proxy headers on the request.
    proxy_headers: bool,
}

fn unix_dial_func(path: String) -> DialFunc {
    Arc::new(move |_: &str, timeout: Duration| {
        let error = |source: io::Error| DialError { network: "unix", addr: Some(path.clone()), source };
        let conn = UnixStream::connect(&path).map_err(error)?;
        conn.set_write_timeout(Some(timeout)).map_err(error)?;
        Ok(Box::new(conn) as BoxStream)
    })
}

impl Client {
    pub(crate) fn new(sw: Arc<ScrapeWork>) -> Result<Client> {
        let mut auth = sw.auth_config.clone();
        let mut proxy_headers = false;
        let mut transport = new_transport("vm_promscrape");
        let proxy = sw.proxy_url.as_ref().and_then(|p| Some((p, p.url.as_ref()?)));
        if !sw.unix_socket.is_empty() {
            if let Some((_, url)) = proxy {
                bail!(
                    "proxyURL: {} cannot be used for scraping unix_socket target: {}",
                    Quoted(&redact_url(&url.to_string())),
                    Quoted(&sw.unix_socket)
                );
            }
            transport.dial = new_stat_dial_func("vm_promscrape", unix_dial_func(sw.unix_socket.clone()));
            // A proxy could come from the HTTP_PROXY environment variable.
            transport.proxy = Proxy::None;
        } else if let Some((proxy_url, url)) = proxy {
            if sw.scrape_url.starts_with("http://") {
                // Plain HTTP goes to the proxy itself, so the connection is made with the
                // TLS settings of the proxy.
                if url.scheme == "https" {
                    auth.clone_from(&sw.proxy_auth_config);
                }
                transport.proxy = Proxy::Url(url.clone());
                proxy_headers = true;
            } else {
                // A CONNECT or SOCKS5 tunnel keeps the TLS settings of proxy and target apart.
                let dial = proxy_url.new_dial_func(sw.proxy_auth_config.clone()).with_context(|| {
                    format!("cannot create dialer for proxy_url={} connection", Quoted(&redact_url(&url.to_string())))
                })?;
                transport.dial = new_stat_dial_func("vm_promscrape", dial);
                transport.proxy = Proxy::None;
            }
        }
        transport.idle_conn_timeout = 2 * sw.scrape_interval;
        transport.disable_keep_alives = *DISABLE_KEEP_ALIVE.get() || sw.disable_keep_alive;
        transport.max_idle_conns_per_host = 100;
        // The response is decompressed during processing, not while reading.
        transport.disable_compression = true;

        let round_tripper: Arc<dyn RoundTripper> = match &auth {
            Some(ac) => ac.new_round_tripper(transport),
            None => Arc::new(transport),
        };
        let mut client = HttpClient::new(round_tripper);
        // Like Go, a zero timeout expires at once; it doesn't mean "no timeout".
        client.timeout = Some(sw.scrape_timeout);
        client.follow_redirects = !sw.deny_redirects;
        Ok(Client { client, config: sw, proxy_headers })
    }

    fn request(&self) -> Result<Request> {
        let sw = &self.config;
        let shown = sw.shown_url();
        let mut req =
            Request::get(&sw.scrape_url).map_err(|_| anyhow!("cannot create request for {}", Quoted(&shown)))?;
        // Copied from Prometheus, for servers such as Spring Boot.
        req.headers.set("Accept", "text/plain;version=0.0.4;q=1,*/*;q=0.1");
        req.headers.set("X-Prometheus-Scrape-Timeout-Seconds", &format!("{:.3}", sw.scrape_timeout.as_secs_f64()));
        req.headers.set("User-Agent", "vm_promscrape");
        if let Some(ac) = &sw.auth_config {
            ac.set_headers(&mut req, true).map_err(|e| {
                let e = redact_text(&format!("{e:#}"));
                anyhow!("failed to set request headers for {}: {e}", Quoted(&shown))
            })?;
        }
        if let Some(proxy) = sw.proxy_url.as_ref().filter(|_| self.proxy_headers) {
            proxy.set_headers(sw.proxy_auth_config.as_deref(), &mut req).map_err(|e| {
                let e = redact_text(&format!("{e:#}"));
                anyhow!("failed to set proxy request headers for {}: {e}", Quoted(&shown))
            })?;
        }
        if !(*DISABLE_COMPRESSION.get() || sw.disable_compression) {
            req.headers.set("Accept-Encoding", "gzip");
        }
        Ok(req)
    }

    /// Reads the response into `dst`; returns whether it is gzipped.
    pub(crate) fn read_data(&self, dst: &mut chunkedbuffer::Buffer) -> Result<bool> {
        let req = self.request()?;
        let sw = &self.config;
        let shown = sw.shown_url();
        METRICS.requests.inc();
        // The error names the request with more of the URL than may be shown.
        let named = req.url.redacted();
        let resp = self.client.send(req).map_err(|e| {
            count_timeout(&e);
            let e = format!("{e:#}").replace(&named, &shown).replace(&sw.scrape_url, &shown);
            anyhow!("cannot perform request to {}: {}", Quoted(&shown), redact_text(&e))
        })?;
        check_headers_size(&resp).map_err(|e| anyhow!("cannot perform request to {}: {e}", Quoted(&shown)))?;
        let max = sw.max_scrape_size.max(0) as u64;
        if resp.status != 200 {
            get_or_create_counter(&format!("vm_promscrape_scrapes_total{{status_code=\"{}\"}}", resp.status)).inc();
            // The body may echo the request, credentials included, so only its size is told.
            let len = std::io::copy(&mut resp.body.take(max + 1), &mut std::io::sink())
                .map_or_else(|_| "unreadable".to_owned(), |n| format!("{n} bytes"));
            bail!(
                "unexpected status code returned when scraping {}: {}; expecting 200; response body: {len}",
                Quoted(&shown),
                resp.status
            );
        }
        METRICS.ok.inc();
        let gzipped = resp.headers.get("Content-Encoding") == Some("gzip");
        dst.read_from(&mut resp.body.take(max + 1)).map_err(|e| {
            let e = anyhow::Error::new(e);
            count_timeout(&e);
            e.context(format!("cannot read data from {shown}"))
        })?;
        if dst.len() as u64 > max {
            METRICS.max_scrape_size_exceeded.inc();
            bail!(
                "the response from {} exceeds -promscrape.maxScrapeSize or max_scrape_size in the scrape config ({} bytes). \
                 Possible solutions are: reduce the response size for the target, increase -promscrape.maxScrapeSize command-line flag, \
                 increase max_scrape_size value in scrape config for the given target",
                Quoted(&shown),
                sw.max_scrape_size
            );
        }
        Ok(gzipped)
    }

    pub(crate) fn into_read_data(self) -> ReadDataFn {
        Box::new(move |dst| self.read_data(dst))
    }
}

/// `-promscrape.maxResponseHeadersSize`. The HTTP client has its own limit of 10 MiB only, so
/// the head is checked once it has been read.
fn check_headers_size(resp: &Response) -> Result<()> {
    let limit = MAX_RESPONSE_HEADERS_SIZE.get().n;
    // The status line, the header lines and the final empty line.
    let size: usize = 19 + resp.headers.iter().map(|(name, value)| name.len() + value.len() + 4).sum::<usize>();
    if limit > 0 && size as i64 > limit {
        bail!("net/http: server response headers exceeded {limit} bytes; aborted");
    }
    Ok(())
}

fn count_timeout(e: &anyhow::Error) {
    let timed_out = e.chain().any(|c| {
        c.downcast_ref::<io::Error>()
            .is_some_and(|e| matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock))
    });
    if timed_out {
        METRICS.timed_out.inc();
    }
}
