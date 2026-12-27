//! `client.go`: sending of blocks to a remote storage.
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result};
use crossbeam_channel::Receiver;
use vm_encoding::encoding::{decompress_zstd, is_zstd};
use vm_encoding::snappy;
use vm_http::client::{self, Proxy, Request, Response};
use vm_http::url::Url;
use vm_http::{awsapi, httputil, promauth};
use vm_protocol::protoparser::gotime;
use vm_runtime::flagutil::{ArrayBool, ArrayDuration, ArrayInt, ArrayString};
use vm_runtime::gofmt::{Quoted, format_duration};
use vm_runtime::metrics::{self, Counter, FloatCounter, Histogram};
use vm_runtime::ratelimiter::RateLimiter;
use vm_runtime::{clock, errorf, fatalf, flag, infof, logger, redact, throttled_errorf, throttled_warnf, warnf};
use vm_util::timeutil::BackoffTimer;

use super::auth::{get_auth_config, get_aws_api_config};
use super::error_with_sanitized_url;

flag!(FORCE_PROM_PROTO: ArrayBool, "remoteWrite.forcePromProto", ArrayBool::default(),
    "Whether to force Prometheus remote write protocol for sending data to the corresponding -remoteWrite.url . See https://docs.victoriametrics.com/victoriametrics/vmagent/#victoriametrics-remote-write-protocol");
flag!(FORCE_VM_PROTO: ArrayBool, "remoteWrite.forceVMProto", ArrayBool::default(),
    "Whether to force VictoriaMetrics remote write protocol for sending data to the corresponding -remoteWrite.url . See https://docs.victoriametrics.com/victoriametrics/vmagent/#victoriametrics-remote-write-protocol");
flag!(RATE_LIMIT: ArrayInt, "remoteWrite.rateLimit", ArrayInt::new(0),
    "Optional rate limit in bytes per second for data sent to the corresponding -remoteWrite.url. By default, the rate limit is disabled. It can be useful for limiting load on remote storage when big amounts of buffered data is sent after temporary unavailability of the remote storage. See also -maxIngestionRate");
flag!(SEND_TIMEOUT: ArrayDuration, "remoteWrite.sendTimeout", ArrayDuration::new(Duration::from_secs(60)),
    "Timeout for sending a single block of data to the corresponding -remoteWrite.url");
flag!(RETRY_MIN_INTERVAL: ArrayDuration, "remoteWrite.retryMinInterval", ArrayDuration::new(Duration::from_secs(1)),
    "The minimum delay between retry attempts to send a block of data to the corresponding -remoteWrite.url. Every next retry attempt will double the delay to prevent hammering of remote database. See also -remoteWrite.retryMaxInterval");
flag!(pub(super) RETRY_MAX_TIME: ArrayDuration, "remoteWrite.retryMaxTime", ArrayDuration::new(Duration::from_secs(60)),
    "The max time spent on retry attempts to send a block of data to the corresponding -remoteWrite.url. This flag is deprecated, use -remoteWrite.retryMaxInterval instead");
flag!(RETRY_MAX_INTERVAL: ArrayDuration, "remoteWrite.retryMaxInterval", ArrayDuration::new(Duration::from_secs(60)),
    "The maximum delay between retry attempts to send a block of data to the corresponding -remoteWrite.url.  The delay doubles with each retry until this maximum is reached, after which it remains constant. See also -remoteWrite.retryMinInterval");
flag!(PROXY_URL: ArrayString, "remoteWrite.proxyURL", ArrayString::default(),
    "Optional proxy URL for writing data to the corresponding -remoteWrite.url. Supported proxies: http, https, socks5. Example: -remoteWrite.proxyURL=socks5://proxy:1234");
flag!(TLS_HANDSHAKE_TIMEOUT: ArrayDuration, "remoteWrite.tlsHandshakeTimeout", ArrayDuration::new(Duration::from_secs(20)),
    "The timeout for establishing tls connections to the corresponding -remoteWrite.url");

const LOG_THROTTLE: Duration = Duration::from_secs(5);

/// Longer responses aren't read just to reuse the connection.
const MAX_IGNORED_BODY_SIZE: u64 = 64 * 1024;

struct Metrics {
    bytes_sent: Arc<Counter>,
    blocks_sent: Arc<Counter>,
    request_duration: Arc<Histogram>,
    requests_ok_count: Arc<Counter>,
    errors_count: Arc<Counter>,
    packets_dropped: Arc<Counter>,
    retries_count: Arc<Counter>,
    send_duration: Arc<FloatCounter>,
}

/// Sends blocks to one `-remoteWrite.url`.
pub(super) struct Client {
    /// The URL for logs and metrics.
    sanitized_url: String,
    remote_write_url: Url,
    /// Whether to use the VictoriaMetrics remote write protocol for new blocks.
    use_vm_proto: Arc<AtomicBool>,
    can_downgrade_vm_proto: AtomicBool,
    http: client::Client,
    auth: promauth::Config,
    aws: Option<awsapi::Config>,
    retry_min_interval: Duration,
    retry_max_interval: Duration,
    rate_limiter: Option<RateLimiter>,
    metrics: Metrics,
    /// Disconnected when the client must stop.
    stop: Receiver<()>,
}

/// Whether the deprecated `-remoteWrite.retryMaxTime` is set.
pub(super) fn is_retry_max_time_set() -> bool {
    !RETRY_MAX_TIME.get().values().is_empty()
}

/// Returns whether to use the VictoriaMetrics remote write protocol, and whether this can change.
fn choose_protocol(idx: usize, sanitized_url: &str) -> (bool, bool) {
    let use_vm_proto = FORCE_VM_PROTO.get().get_optional_arg(idx);
    let use_prom_proto = FORCE_PROM_PROTO.get().get_optional_arg(idx);
    if use_vm_proto && use_prom_proto {
        fatalf!(
            "-remoteWrite.useVMProto and -remoteWrite.usePromProto cannot be set simultaneously for -remoteWrite.url={}",
            sanitized_url
        );
    }
    // If nothing is forced, the protocol is downgraded once the remote storage rejects the media type.
    let can_downgrade = !use_vm_proto && !use_prom_proto;
    (use_vm_proto || can_downgrade, can_downgrade)
}

/// The proxy for the `-remoteWrite.url` at `idx`.
fn get_proxy(idx: usize) -> Proxy {
    let proxy_url = PROXY_URL.get();
    let proxy_url = proxy_url.get_optional_arg(idx);
    if proxy_url.is_empty() {
        return Proxy::Environment;
    }
    let shown = redact::url(proxy_url);
    if !proxy_url.contains("://") {
        fatalf!(
            "cannot parse -remoteWrite.proxyURL={}: it must start with `http://`, `https://` or `socks5://`",
            Quoted(&shown)
        );
    }
    match Url::parse(proxy_url) {
        Ok(url) => Proxy::Url(url),
        Err(e) => fatalf!("cannot parse -remoteWrite.proxyURL={}: {:#}", Quoted(&shown), e),
    }
}

impl Client {
    /// Creates the client for the `-remoteWrite.url` at `idx`, which sends up to `concurrency`
    /// requests at the same time.
    pub fn new(idx: usize, url: &Url, sanitized_url: &str, concurrency: usize, stop: Receiver<()>) -> Self {
        let auth = get_auth_config(idx).unwrap_or_else(|e| {
            fatalf!("cannot initialize auth config for -remoteWrite.url={}: {:#}", Quoted(sanitized_url), e)
        });
        let aws = get_aws_api_config(idx).unwrap_or_else(|e| {
            fatalf!("cannot initialize AWS Config for -remoteWrite.url={}: {:#}", Quoted(sanitized_url), e)
        });

        let mut transport = httputil::new_transport("vmagent_remotewrite");
        transport.tls_handshake_timeout = TLS_HANDSHAKE_TIMEOUT.get().get_optional_arg(idx);
        transport.max_idle_conns_per_host = 2 * concurrency;
        transport.idle_conn_timeout = Duration::from_secs(60);
        transport.proxy = get_proxy(idx);
        let (transport, remote_write_url) =
            httputil::new_load_balancer_transport(auth.new_round_tripper(transport), url);
        let timeout = SEND_TIMEOUT.get().get_optional_arg(idx);
        let http =
            client::Client { transport, timeout: (!timeout.is_zero()).then_some(timeout), follow_redirects: true };

        let retry_max_interval = RETRY_MAX_INTERVAL.get();
        let retry_max_interval =
            if retry_max_interval.values().is_empty() { RETRY_MAX_TIME.get() } else { retry_max_interval };
        let (use_vm_proto, can_downgrade) = choose_protocol(idx, sanitized_url);

        let labels = format!("{{url={}}}", Quoted(sanitized_url));
        let counter = |name: &str| metrics::get_or_create_counter(&format!("vmagent_remotewrite_{name}_total{labels}"));
        let limit_reached = counter("rate_limit_reached");
        let limit = RATE_LIMIT.get().get_optional_arg(idx);
        let rate_limiter = (limit > 0).then(|| {
            infof!("applying {} bytes per second rate limit for -remoteWrite.url={}", limit, Quoted(sanitized_url));
            RateLimiter::new(limit, limit_reached, stop.clone())
        });
        metrics::get_or_create_gauge(&format!("vmagent_remotewrite_rate_limit{labels}"), move || limit as f64);
        let metrics = Metrics {
            bytes_sent: counter("bytes_sent"),
            blocks_sent: counter("blocks_sent"),
            request_duration: metrics::get_or_create_histogram(&format!(
                "vmagent_remotewrite_duration_seconds{labels}"
            )),
            requests_ok_count: metrics::get_or_create_counter(&format!(
                r#"vmagent_remotewrite_requests_total{{url={}, status_code="2XX"}}"#,
                Quoted(sanitized_url)
            )),
            errors_count: counter("errors"),
            packets_dropped: counter("packets_dropped"),
            retries_count: counter("retries_count"),
            send_duration: metrics::get_or_create_float_counter(&format!(
                "vmagent_remotewrite_send_duration_seconds_total{labels}"
            )),
        };
        Self {
            sanitized_url: sanitized_url.to_owned(),
            remote_write_url,
            use_vm_proto: Arc::new(AtomicBool::new(use_vm_proto)),
            can_downgrade_vm_proto: AtomicBool::new(can_downgrade),
            http,
            auth,
            aws,
            retry_min_interval: RETRY_MIN_INTERVAL.get().get_optional_arg(idx),
            retry_max_interval: retry_max_interval.get_optional_arg(idx),
            rate_limiter,
            metrics,
            stop,
        }
    }

    pub fn use_vm_proto(&self) -> &Arc<AtomicBool> {
        &self.use_vm_proto
    }

    fn error_text(&self, e: &anyhow::Error) -> String {
        error_with_sanitized_url(e, &self.remote_write_url.redacted(), &self.sanitized_url)
    }

    fn do_request(&self, body: &Arc<[u8]>) -> Result<Response> {
        let e = match self.http.send(self.new_request(body)?) {
            Ok(response) => return Ok(response),
            Err(e) => e,
        };
        let is_eof =
            e.chain().filter_map(|e| e.downcast_ref::<io::Error>()).any(|e| e.kind() == io::ErrorKind::UnexpectedEof);
        if !is_eof {
            return Err(e);
        }
        // Likely the connection became stale or timed out during the first request. Make another attempt.
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/4139
        self.new_request(body).and_then(|request| self.http.send(request)).context("second attempt")
    }

    fn new_request(&self, body: &Arc<[u8]>) -> Result<Request> {
        let mut request = Request::from_url("POST", self.remote_write_url.clone()).with_body(Arc::clone(body));
        self.auth.set_headers(&mut request, true)?;
        let h = &mut request.headers;
        h.set("User-Agent", "vmagent");
        h.set("Content-Type", "application/x-protobuf");
        if is_zstd(body) {
            h.set("Content-Encoding", "zstd");
            h.set("X-VictoriaMetrics-Remote-Write-Version", "1");
        } else {
            h.set("Content-Encoding", "snappy");
            h.set("X-Prometheus-Remote-Write-Version", "0.1.0");
        }
        if let Some(aws) = &self.aws {
            aws.sign_request(&mut request, &awsapi::hash_hex(body))
                .context("cannot sign remoteWrite request with AWS sigv4")?;
        }
        Ok(request)
    }

    /// Sends `block`, and retries until the remote storage takes or rejects it. Returns false only if
    /// the client is stopped.
    pub fn send_block(&self, block: &Arc<[u8]>) -> bool {
        let start = clock::monotonic_nanos();
        let ok = self.send_block_http(Arc::clone(block));
        self.metrics.send_duration.add((clock::monotonic_nanos() - start) as f64 / 1e9);
        ok
    }

    fn send_block_http(&self, mut block: Arc<[u8]>) -> bool {
        if let Some(limiter) = &self.rate_limiter {
            limiter.register(block.len() as i64);
        }
        let mut backoff = BackoffTimer::new(self.retry_min_interval, self.retry_max_interval);
        let mut retries_count = 0;
        loop {
            let start = clock::monotonic_nanos();
            let response = self.do_request(&block);
            self.metrics.request_duration.update_duration(start);
            let response = match response {
                Ok(response) => response,
                Err(e) => {
                    self.metrics.errors_count.inc();
                    throttled_warnf!(
                        logger::with_throttler("remoteWriteRetry", LOG_THROTTLE),
                        "couldn't send a block with size {} bytes to {}: {}; re-sending the block in {}",
                        block.len(),
                        Quoted(&self.sanitized_url),
                        self.error_text(&e),
                        format_duration(backoff.current_delay())
                    );
                    if !backoff.wait(&self.stop) {
                        return false;
                    }
                    self.metrics.retries_count.inc();
                    continue;
                }
            };

            let status = response.status;
            if status / 100 == 2 {
                discard_body(response);
                self.metrics.requests_ok_count.inc();
                self.metrics.bytes_sent.add(block.len() as u64);
                self.metrics.blocks_sent.inc();
                return true;
            }
            metrics::get_or_create_counter(&format!(
                r#"vmagent_remotewrite_requests_total{{url={}, status_code="{status}"}}"#,
                Quoted(&self.sanitized_url)
            ))
            .inc();
            match status {
                // Drop the block on this status code like Prometheus does.
                // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/873
                // and https://github.com/VictoriaMetrics/VictoriaMetrics/issues/1149
                409 => {
                    self.reject_block(&block, response);
                    return true;
                }
                // Servers use both status codes for unsupported encodings.
                // See https://github.com/VictoriaMetrics/VictoriaMetrics/pull/8462#issuecomment-2786918054
                400 | 415 => match self.downgrade_block(&block) {
                    Some(repacked) => {
                        block = repacked;
                        self.metrics.retries_count.inc();
                        discard_body(response);
                    }
                    None => {
                        self.reject_block(&block, response);
                        return true;
                    }
                },
                _ => {
                    retries_count += 1;
                    self.log_unexpected_response(block.len(), response, retries_count, &mut backoff);
                    if !backoff.wait(&self.stop) {
                        return false;
                    }
                    self.metrics.retries_count.inc();
                }
            }
        }
    }

    /// Returns a rejected block of the VictoriaMetrics remote write protocol re-packed for Prometheus
    /// remote write, and switches to the latter if this is allowed.
    fn downgrade_block(&self, block: &[u8]) -> Option<Arc<[u8]>> {
        if !is_zstd(block) {
            return None;
        }
        infof!(
            "received unsupported media type or bad request from remote storage at {}. Re-packing the block to Prometheus remote write and retrying.See https://docs.victoriametrics.com/victoriametrics/vmagent/#victoriametrics-remote-write-protocol",
            Quoted(&self.sanitized_url)
        );
        let repacked = match repack_block_from_zstd_to_snappy(block) {
            Ok(repacked) => repacked,
            Err(e) => {
                warnf!(
                    "failed to repack zstd block ({} bytes) to snappy: {:#}; The block will be rejected. Possible cause: ungraceful shutdown leading to persisted queue corruption.",
                    block.len(),
                    e
                );
                return None;
            }
        };
        if self.can_downgrade_vm_proto.swap(false, Ordering::Relaxed) {
            infof!(
                "received unsupported media type or bad request from remote storage at {}. Downgrading protocol from VictoriaMetrics to Prometheus remote write for all future requests. See https://docs.victoriametrics.com/victoriametrics/vmagent/#victoriametrics-remote-write-protocol",
                Quoted(&self.sanitized_url)
            );
            self.use_vm_proto.store(false, Ordering::Relaxed);
        }
        Some(repacked.into())
    }

    fn reject_block(&self, block: &[u8], response: Response) {
        let logger = logger::with_throttler("remoteWriteRejected", LOG_THROTTLE);
        let status = response.status;
        match response.bytes() {
            Ok(body) => throttled_errorf!(
                logger,
                "sending a block with size {} bytes to {} was rejected (skipping the block): status code {}; response body: {}",
                block.len(),
                Quoted(&self.sanitized_url),
                status,
                String::from_utf8_lossy(&body)
            ),
            Err(e) => throttled_errorf!(
                logger,
                "sending a block with size {} bytes to {} was rejected (skipping the block): status code {}; failed to read response body: {}",
                block.len(),
                Quoted(&self.sanitized_url),
                status,
                e
            ),
        }
        self.metrics.packets_dropped.inc();
    }

    fn log_unexpected_response(
        &self,
        block_len: usize,
        response: Response,
        retries_count: usize,
        backoff: &mut BackoffTimer,
    ) {
        let retry_after = parse_retry_after_header(response.headers.value("Retry-After"));
        if !retry_after.is_zero() {
            backoff.set_delay(retry_after);
        }
        let status = response.status;
        match response.bytes() {
            Ok(body) => errorf!(
                "unexpected status code received after sending a block with size {} bytes to {} during retry #{}: {}; response body={}; re-sending the block in {}",
                block_len,
                Quoted(&self.sanitized_url),
                retries_count,
                status,
                Quoted(&String::from_utf8_lossy(&body)),
                format_duration(backoff.current_delay())
            ),
            Err(e) => errorf!(
                "cannot read response body from {} during retry #{}: {}",
                Quoted(&self.sanitized_url),
                retries_count,
                e
            ),
        }
    }
}

/// Reads a short body, so that the connection can be reused.
fn discard_body(mut response: Response) {
    if response.content_length.is_some_and(|n| n > 0 && n <= MAX_IGNORED_BODY_SIZE) {
        // An error here only means that the connection isn't reused.
        let _ = io::copy(&mut response.body, &mut io::sink());
    }
}

/// Repacks a zstd-compressed block to a snappy-compressed one.
///
/// The block may be corrupted if vmagent was shut down ungracefully, see
/// <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/9417>
fn repack_block_from_zstd_to_snappy(zstd_block: &[u8]) -> Result<Vec<u8>> {
    let mut plain_block = Vec::with_capacity(zstd_block.len() * 2);
    decompress_zstd(&mut plain_block, zstd_block)?;
    let mut block = Vec::new();
    snappy::encode(&mut block, &plain_block);
    Ok(block)
}

/// Parses a `Retry-After` header, which holds a date or a number of seconds. Returns zero for
/// invalid values and for dates in the past.
fn parse_retry_after_header(s: &str) -> Duration {
    const HTTP_TIME_FORMAT: &str = "Mon, 02 Jan 2006 15:04:05 GMT";
    if s.is_empty() {
        return Duration::ZERO;
    }
    let seconds = match gotime::parse_millis(HTTP_TIME_FORMAT, s) {
        Ok(ms) => ms.saturating_sub(clock::now_millis()) / 1000,
        Err(_) => s.parse::<i64>().unwrap_or(0),
    };
    Duration::from_secs(u64::try_from(seconds).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `date` as Go's `http.TimeFormat`, without the time zone.
    fn http_date(unix_secs: i64) -> String {
        const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
        const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
        // 2006-01-02T15:04:05.000Z
        let utc = logger::format_utc_millis(unix_secs * 1000);
        let month: usize = utc[5..7].parse().unwrap();
        let day = DAYS[(unix_secs / 86400 % 7) as usize];
        format!("{day}, {} {} {} {}", &utc[8..10], MONTHS[month - 1], &utc[..4], &utc[11..19])
    }

    #[test]
    fn parse_retry_after_header() {
        let f = |retry_after: &str, want: Duration| {
            let got = super::parse_retry_after_header(retry_after);
            // expect `want == got` when the header is in seconds or invalid
            // expect the difference between result and expectResult to be lower than 10%
            let is_close = (want.as_secs_f64() - got.as_secs_f64()).abs() / want.as_secs_f64() < 0.10;
            assert!(
                want == got || is_close,
                "incorrect retry after duration for {retry_after:?}, want {want:?}, got {got:?}"
            );
        };
        let now = clock::now_millis() / 1000;
        // retry after header in seconds
        f("10", Duration::from_secs(10));
        // retry after header in date time
        f(&format!("{} GMT", http_date(now + 30)), Duration::from_secs(30));
        // retry after header invalid
        f("invalid-retry-after", Duration::ZERO);
        // retry after header not in GMT
        f(&format!("{} FAKETZ", http_date(now + 10)), Duration::ZERO);

        // The rest isn't in the Go test.
        f(&format!("{} GMT", http_date(now - 100)), Duration::ZERO);
        f("-5", Duration::ZERO);
        f(&i64::MAX.to_string(), Duration::from_secs(i64::MAX as u64));
        f("99999999999999999999", Duration::ZERO);
    }

    /// `-remoteWrite.url` is a secret flag, so not even its path may be shown.
    #[test]
    fn send_errors_hide_the_url() {
        // Nobody listens on this port once the listener is dropped.
        let addr = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let url = Url::parse(&format!("http://some-user:pass@{addr}/some-key/write?foo=some-arg")).unwrap();
        let (_stop, stopped) = crossbeam_channel::bounded(0);
        let client = Client::new(0, &url, "1:secret-url", 1, stopped);
        let e = client.do_request(&b"foo"[..].into()).unwrap_err();
        let e = client.error_text(&e);
        assert!(e.starts_with(r#"Post "1:secret-url": dial tcp4 127.0.0.1:"#), "{e}");
        assert!(!e.contains("some-"), "{e}");
    }

    #[test]
    fn repack_block_from_zstd_to_snappy() {
        let expected_plain_block = b"foobar";
        let mut zstd_block = Vec::new();
        vm_encoding::encoding::compress_zstd_level(&mut zstd_block, expected_plain_block, 1);

        let snappy_block = super::repack_block_from_zstd_to_snappy(&zstd_block).unwrap();

        let mut actual_plain_block = Vec::new();
        snappy::decode(&mut actual_plain_block, &snappy_block, 0).unwrap();
        assert_eq!(actual_plain_block, expected_plain_block);
    }

    #[test]
    fn repack_block_from_zstd_to_snappy_invalid_block() {
        assert!(super::repack_block_from_zstd_to_snappy(b"invalid zstd block").is_err());
    }
}
