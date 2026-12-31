//! `lib/pushmetrics`: periodic pushing of the `/metrics` page, as `metrics.InitPushExt` does.
use std::io::Write;
use std::sync::{Arc, LazyLock, Once};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use crossbeam_channel::{Receiver, Sender, tick};
use esm_runtime::flagutil::{self, ArrayString};
use esm_runtime::gofmt::Quoted;
use esm_runtime::{appmetrics, clock, errorf, fatalf, flag, infof, metrics, redact};
use flate2::Compression;
use flate2::write::GzEncoder;
use parking_lot::Mutex;

use crate::client::{Client, Request};
use crate::headers::Headers;
use crate::url::Url;

flag!(
    PUSH_URL: ArrayString,
    "pushmetrics.url",
    ArrayString::default(),
    "Optional URL to push metrics exposed at /metrics page. See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#push-metrics . By default, metrics exposed at /metrics page aren't pushed to any remote storage"
);
flag!(
    PUSH_INTERVAL: Duration,
    "pushmetrics.interval",
    Duration::from_secs(10),
    "Interval for pushing metrics to every -pushmetrics.url"
);
flag!(
    PUSH_EXTRA_LABEL: ArrayString,
    "pushmetrics.extraLabel",
    ArrayString::default(),
    "Optional labels to add to metrics pushed to every -pushmetrics.url . For example, -pushmetrics.extraLabel='instance=\"foo\"' adds instance=\"foo\" label to all the metrics pushed to every -pushmetrics.url"
);
flag!(
    PUSH_HEADER: ArrayString,
    "pushmetrics.header",
    ArrayString::default(),
    "Optional HTTP request header to send to every -pushmetrics.url . For example, -pushmetrics.header='Authorization: Basic foobar' adds 'Authorization: Basic foobar' header to every request to every -pushmetrics.url"
);
flag!(
    DISABLE_COMPRESSION: bool,
    "pushmetrics.disableCompression",
    false,
    "Whether to disable request body compression when pushing metrics to every -pushmetrics.url"
);

/// Hides the flags which may hold credentials. Call it before the logger initialization.
pub fn init_secret_flags() {
    flagutil::register_secret_flag("pushmetrics.url");
    flagutil::register_secret_flag("pushmetrics.header");
}

/// The `metrics_push_*` metrics, shown on `/metrics`.
fn push_set() -> &'static Arc<metrics::Set> {
    static SET: LazyLock<Arc<metrics::Set>> = LazyLock::new(Default::default);
    static REGISTER: Once = Once::new();
    REGISTER.call_once(|| metrics::register_set(&SET));
    &SET
}

/// Writes the metrics of a page into the buffer.
pub type WriteMetrics = fn(&mut String);

/// The optional settings of a push target.
#[derive(Clone, Debug, Default)]
pub struct PushOptions {
    /// Comma-separated `name="value"` labels added to every metric.
    pub extra_labels: String,
    /// `Name: value` request headers.
    pub headers: Vec<String>,
    pub disable_compression: bool,
    /// The request method; `GET` if empty.
    pub method: String,
}

/// One push target.
pub struct Pusher {
    url: Url,
    method: String,
    redacted: String,
    extra_labels: String,
    headers: Headers,
    disable_compression: bool,
    client: Client,
}

fn add_extra_labels(src: &str, extra_labels: &str) -> String {
    let mut dst = String::with_capacity(src.len());
    for line in src.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if line.starts_with('#') {
            dst.push_str(line);
        } else if let Some((name, rest)) = line.split_once('{') {
            dst.extend([name, "{", extra_labels, ",", rest]);
        } else {
            let n = line.rfind(' ').unwrap_or(line.len());
            dst.extend([&line[..n], "{", extra_labels, "}", &line[n..]]);
        }
        dst.push('\n');
    }
    dst
}

impl Pusher {
    pub fn new(push_url: &str, options: &PushOptions) -> Result<Self> {
        let shown = redact::url(push_url);
        let url = Url::parse(push_url).map_err(|e| anyhow!("cannot parse pushURL={}: {e}", Quoted(&shown)))?;
        if url.scheme != "http" && url.scheme != "https" {
            bail!("unsupported scheme in pushURL={}; expecting 'http' or 'https'", Quoted(&shown));
        }
        if url.host.is_empty() {
            bail!("missing host in pushURL={}", Quoted(&shown));
        }
        let extra_labels = options.extra_labels.clone();
        if !extra_labels.is_empty() {
            metrics::validate_metric(&format!("m{{{extra_labels}}}"))
                .map_err(|e| anyhow!("invalid extraLabels={}: {e}", Quoted(&extra_labels)))?;
        }
        let mut headers = Headers::new();
        for (i, h) in options.headers.iter().enumerate() {
            let Some((name, value)) = h.split_once(':') else {
                // The header itself isn't printed, as it may hold a credential.
                bail!("missing `:` delimiter in the header number {}", i + 1);
            };
            headers.add(name.trim(), value.trim());
        }
        let pusher = Self {
            redacted: url.redacted(),
            url,
            method: if options.method.is_empty() { "GET".to_owned() } else { options.method.clone() },
            extra_labels,
            headers,
            disable_compression: options.disable_compression,
            client: Client::default(),
        };
        // As in Go, the counters are there before the first push.
        for name in ["metrics_push_total", "metrics_push_bytes_pushed_total", "metrics_push_errors_total"] {
            push_set().get_or_create_counter(&pusher.metric(name));
        }
        Ok(pusher)
    }

    fn metric(&self, name: &str) -> String {
        format!("{name}{{url={}}}", Quoted(&self.redacted))
    }

    /// Pushes the metrics once, within `timeout`.
    pub fn push(&self, write_metrics: WriteMetrics, timeout: Duration) -> Result<()> {
        let mut page = String::new();
        write_metrics(&mut page);
        if !self.extra_labels.is_empty() {
            page = add_extra_labels(&page, &self.extra_labels);
        }
        let body = if self.disable_compression {
            page.into_bytes()
        } else {
            let mut gz = GzEncoder::new(Vec::new(), Compression::default());
            gz.write_all(page.as_bytes())?;
            gz.finish()?
        };
        let set = push_set();
        set.get_or_create_counter(&self.metric("metrics_push_total")).inc();
        set.get_or_create_counter(&self.metric("metrics_push_bytes_pushed_total")).add(body.len() as u64);
        set.get_or_create_histogram(&self.metric("metrics_push_block_size_bytes")).update(body.len() as f64);
        let errors = set.get_or_create_counter(&self.metric("metrics_push_errors_total"));

        let mut request = Request::from_url(&self.method, self.url.clone()).with_body(body);
        request.deadline = Some(Instant::now() + timeout);
        request.headers.set("Content-Type", "text/plain");
        // The configured headers may override `Content-Type`.
        for (name, value) in self.headers.iter() {
            if name.eq_ignore_ascii_case("Content-Type") {
                request.headers.set(name, value);
            } else {
                request.headers.add(name, value);
            }
        }
        if !self.disable_compression {
            request.headers.set("Content-Encoding", "gzip");
        }
        let start = clock::monotonic_nanos();
        let result = self.client.send(request);
        set.get_or_create_histogram(&self.metric("metrics_push_duration_seconds")).update_duration(start);
        let response = match result {
            Ok(response) => response,
            Err(err) => {
                errors.inc();
                bail!("cannot push metrics to {}: {err:#}", Quoted(&self.redacted));
            }
        };
        let status = response.status;
        if status / 100 != 2 {
            // The body may echo the request, credentials included, so only its size is told.
            let len = response.bytes().map_or_else(|_| "unreadable".to_owned(), |b| format!("{} bytes", b.len()));
            errors.inc();
            bail!(
                "unexpected status code in response from {}: {status}; expecting 2xx; response body: {len}",
                Quoted(&self.redacted)
            );
        }
        Ok(())
    }

    /// Pushes every `interval` until `stop` gets disconnected.
    fn run(&self, write_metrics: WriteMetrics, interval: Duration, stop: &Receiver<()>) {
        let ticker = tick(interval);
        loop {
            crossbeam_channel::select! {
                recv(ticker) -> _ => {
                    if let Err(err) = self.push(write_metrics, interval + Duration::from_secs(1)) {
                        errorf!("metrics: push: {err:#}");
                    }
                }
                recv(stop) -> _ => return,
            }
        }
    }
}

#[derive(Default)]
struct State {
    stop: Option<Sender<()>>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

static STATE: Mutex<State> = Mutex::new(State { stop: None, threads: Vec::new() });

/// The settings replacing the `-pushmetrics.*` flags.
#[derive(Clone, Debug, Default)]
pub struct Config {
    pub urls: Vec<String>,
    /// `-pushmetrics.interval` if zero.
    pub interval: Duration,
    pub extra_labels: Vec<String>,
    pub headers: Vec<String>,
    pub disable_compression: bool,
}

fn flag_config() -> Config {
    Config {
        urls: PUSH_URL.get().to_vec(),
        interval: *PUSH_INTERVAL.get(),
        extra_labels: PUSH_EXTRA_LABEL.get().to_vec(),
        headers: PUSH_HEADER.get().to_vec(),
        disable_compression: *DISABLE_COMPRESSION.get(),
    }
}

/// The config given to [`init_with`], used again for the final push.
static CONFIG: Mutex<Option<Config>> = Mutex::new(None);

fn options(config: &Config) -> PushOptions {
    PushOptions {
        extra_labels: config.extra_labels.join(","),
        headers: config.headers.clone(),
        disable_compression: config.disable_compression,
        method: String::new(),
    }
}

/// Starts pushing to every `-pushmetrics.url`. Call it after the logger initialization.
pub fn init() {
    start(flag_config());
}

/// Like [`init`], with `config` instead of the flags.
pub fn init_with(mut config: Config) {
    if config.interval.is_zero() {
        config.interval = *PUSH_INTERVAL.get();
    }
    start(config);
}

fn start(config: Config) {
    let mut state = STATE.lock();
    let (stop_tx, stop_rx) = crossbeam_channel::bounded(0);
    for url in &config.urls {
        let pusher = match Pusher::new(url, &options(&config)) {
            Ok(p) if !config.interval.is_zero() => p,
            Ok(_) => fatalf!("cannot initialize pushmetrics: interval must be positive; got 0s"),
            Err(err) => fatalf!("cannot initialize pushmetrics: {err:#}"),
        };
        push_set()
            .get_or_create_float_counter(&pusher.metric("metrics_push_interval_seconds"))
            .set(config.interval.as_secs_f64());
        let (stop, interval) = (stop_rx.clone(), config.interval);
        let spawned = std::thread::Builder::new()
            .name("pushmetrics".to_owned())
            .spawn(move || pusher.run(appmetrics::write_prometheus_metrics, interval, &stop));
        match spawned {
            Ok(thread) => state.threads.push(thread),
            Err(err) => errorf!("cannot spawn the pushmetrics thread: {err}"),
        }
    }
    state.stop = Some(stop_tx);
    *CONFIG.lock() = Some(config);
}

/// Stops the periodic pushes. Call it before releasing what the metrics refer to.
pub fn stop() {
    let mut state = STATE.lock();
    state.stop = None;
    for thread in state.threads.drain(..) {
        let _ = thread.join();
    }
}

/// [`stop`], then one final push, for short-living applications.
pub fn stop_and_push() {
    stop();
    let Some(config) = CONFIG.lock().clone() else { return };
    if config.urls.is_empty() {
        return;
    }
    let start = clock::monotonic_nanos();
    infof!("pushing metrics on shutdown to configured -pushmetrics.url");
    // All the destinations at once, to shut down faster.
    std::thread::scope(|s| {
        for url in &config.urls {
            let config = &config;
            s.spawn(move || {
                let result = Pusher::new(url, &options(config))
                    .and_then(|p| p.push(appmetrics::write_prometheus_metrics, config.interval));
                if let Err(err) = result {
                    errorf!("failed to push metrics to {:?}: {err:#}", redact::url(url));
                }
            });
        }
    });
    let elapsed = (clock::monotonic_nanos() - start) as f64 / 1e9;
    infof!("pushing metrics on shutdown finished in {elapsed:.3} seconds");
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::net::TcpListener;

    use super::*;

    #[test]
    fn adds_extra_labels() {
        let got = add_extra_labels("# HELP a\n a 1\nb{x=\"y\"} 2\n\n", "i=\"f\"");
        assert_eq!(got, "# HELP a\na{i=\"f\"} 1\nb{i=\"f\",x=\"y\"} 2\n");
    }

    #[test]
    fn counters_exist_before_the_first_push() {
        Pusher::new("http://u:p@startup.invalid/x", &PushOptions::default()).unwrap();
        let mut page = String::new();
        push_set().write_prometheus(&mut page);
        for name in ["metrics_push_total", "metrics_push_bytes_pushed_total", "metrics_push_errors_total"] {
            let want = format!("{name}{{url=\"http://u:xxxxx@startup.invalid/x\"}} 0\n");
            assert!(page.contains(&want), "missing {want} in {page}");
        }
    }

    #[test]
    fn pushes_once() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://u:p@{}/api", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut data = Vec::new();
            let mut buf = [0; 1024];
            while !data.ends_with(b"m 1\n") {
                let n = conn.read(&mut buf).unwrap();
                data.extend_from_slice(&buf[..n]);
            }
            conn.write_all(b"HTTP/1.1 204 No Content\r\n\r\n").unwrap();
            String::from_utf8(data).unwrap()
        });
        let options =
            PushOptions { disable_compression: true, headers: vec!["X-A: b".to_owned()], ..PushOptions::default() };
        let pusher = Pusher::new(&url, &options).unwrap();
        pusher.push(|page| page.push_str("m 1\n"), Duration::from_secs(5)).unwrap();
        let request = server.join().unwrap();
        assert!(request.starts_with("GET /api HTTP/1.1\r\n"), "{request}");
        assert!(request.contains("X-A: b\r\n") && request.contains("Authorization: Basic "), "{request}");
        let mut page = String::new();
        push_set().write_prometheus(&mut page);
        assert!(page.contains("metrics_push_total{url=\"http://u:xxxxx@"), "{page}");
    }

    #[test]
    fn rejects_bad_targets() {
        for url in ["ftp://x", "http://", "::"] {
            assert!(Pusher::new(url, &PushOptions::default()).is_err(), "{url}");
        }
        let options = PushOptions { extra_labels: "a=b".to_owned(), ..PushOptions::default() };
        assert!(Pusher::new("http://x", &options).is_err());
    }

    #[test]
    fn push_errors_do_not_echo_the_response_body() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/api", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            assert!(conn.read(&mut [0; 4096]).unwrap() > 0);
            let response =
                "HTTP/1.1 401 Unauthorized\r\nContent-Length: 19\r\nConnection: close\r\n\r\nBearer S3CRET_TOKEN";
            conn.write_all(response.as_bytes()).unwrap();
        });
        let options = PushOptions { disable_compression: true, ..PushOptions::default() };
        let pusher = Pusher::new(&url, &options).unwrap();
        let err = format!("{:#}", pusher.push(|page| page.push_str("m 1\n"), Duration::from_secs(5)).unwrap_err());
        server.join().unwrap();
        assert!(!err.contains("S3CRET_TOKEN"), "{err}");
        assert!(err.contains("401") && err.contains("response body: 19 bytes"), "{err}");
    }
}
