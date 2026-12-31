//! The asynchronous client, which writes batches of series.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail};
use crossbeam_channel::{Receiver, Sender, TrySendError, after, bounded, select, tick};
use esm_encoding::encoding::{decompress_zstd, is_zstd};
use esm_encoding::{snappy, zstd};
use esm_http::client::{Client as Http, Request, Transport};
use esm_http::httputil::{new_load_balancer_transport, new_transport};
use esm_http::promauth::Config as AuthConfig;
use esm_http::url::Url;
use esm_runtime::gofmt::{Quoted, format_duration};
use esm_runtime::metrics::{self, Counter, FloatCounter, Histogram};
use esm_runtime::{cgroup, clock, errorf, infof, warnf};
use esm_util::contextutil::Context;
use esm_util::timeutil::BackoffTimer;
use parking_lot::{Mutex, RwLock};
use xxhash_rust::xxh64::xxh64;

use super::flags::*;
use super::{RemoteWriter, TimeSeries, marshal};
use crate::esmalertutil::{is_closed_connection, join_path};

const DEFAULT_MAX_BATCH_SIZE: usize = 10_000;
const DEFAULT_MAX_QUEUE_SIZE: usize = 100_000;
const DEFAULT_FLUSH_INTERVAL: Duration = Duration::from_secs(2);
/// The time for writing the queue on shutdown.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(30);

struct Metrics {
    errors: Arc<Counter>,
    total: Arc<Counter>,
    // The counters of the sent rows and bytes are kept for compatibility, as the histograms replace them.
    sent_rows: Arc<Counter>,
    sent_bytes: Arc<Counter>,
    flushed_rows: Arc<Histogram>,
    flushed_bytes: Arc<Histogram>,
    dropped_rows: Arc<Counter>,
    send_duration: Arc<FloatCounter>,
    flush_duration: Arc<Histogram>,
    queue_size: Arc<Histogram>,
}

static METRICS: LazyLock<Metrics> = LazyLock::new(|| {
    metrics::register_gauge("vmalert_remotewrite_queue_capacity", || MAX_QUEUE_SIZE.get() as f64);
    metrics::register_gauge("vmalert_remotewrite_concurrency", || CONCURRENCY.get() as f64);
    Metrics {
        errors: metrics::new_counter("vmalert_remotewrite_errors_total"),
        total: metrics::new_counter("vmalert_remotewrite_total"),
        sent_rows: metrics::new_counter("vmalert_remotewrite_sent_rows_total"),
        sent_bytes: metrics::new_counter("vmalert_remotewrite_sent_bytes_total"),
        flushed_rows: metrics::new_histogram("vmalert_remotewrite_sent_rows"),
        flushed_bytes: metrics::new_histogram("vmalert_remotewrite_sent_bytes"),
        dropped_rows: metrics::new_counter("vmalert_remotewrite_dropped_rows_total"),
        send_duration: metrics::new_float_counter("vmalert_remotewrite_send_duration_seconds_total"),
        flush_duration: metrics::new_histogram("vmalert_remotewrite_flush_duration_seconds"),
        queue_size: metrics::new_histogram("vmalert_remotewrite_queue_size"),
    }
});

esm_runtime::inventory::submit! {
    metrics::Init(|| {
        LazyLock::force(&METRICS);
    })
}

/// The number of all the samples which couldn't be written.
pub fn dropped_rows() -> u64 {
    METRICS.dropped_rows.get()
}

/// The settings of a [`Client`]. The defaults replace zeros.
#[derive(Default)]
pub struct Config {
    /// The URL of the remote storage.
    pub addr: String,
    pub auth_cfg: Option<Arc<AuthConfig>>,
    /// The number of threads which write from the queue.
    pub concurrency: usize,
    /// The maximum number of series in a request.
    pub max_batch_size: usize,
    /// The number of series in the queue. [`push`](RemoteWriter::push) fails if it is full.
    pub max_queue_size: usize,
    pub flush_interval: Duration,
    pub transport: Option<Transport>,
}

struct Shared {
    addr: String,
    http: Http,
    auth_cfg: Option<Arc<AuthConfig>>,
    flush_interval: Duration,
    max_batch_size: usize,
    input: Receiver<TimeSeries>,
    /// Canceled on close.
    done: Context,
    /// Whether to use the protocol of VictoriaMetrics, until the remote storage turns out not to support it.
    is_vm_remote_write: AtomicBool,
}

/// Queues series and writes them with several threads.
pub struct Client {
    shared: Arc<Shared>,
    input: RwLock<Option<Sender<TimeSeries>>>,
    max_queue_size: usize,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

impl Client {
    pub fn new(ctx: &Context, config: Config) -> Result<Client> {
        if config.addr.is_empty() {
            bail!("config.Addr can't be empty");
        }
        let or = |n: usize, default: usize| if n == 0 { default } else { n };
        let max_queue_size = or(config.max_queue_size, DEFAULT_MAX_QUEUE_SIZE);
        let flush_interval =
            if config.flush_interval.is_zero() { DEFAULT_FLUSH_INTERVAL } else { config.flush_interval };
        let transport = config.transport.unwrap_or_else(|| new_transport("vmalert_remotewrite"));
        let url = Url::parse(&config.addr).context("cannot parse -remoteWrite.url")?;
        let (transport, url) = new_load_balancer_transport(Arc::new(transport), &url);
        let addr = url.to_string();
        let (tx, input) = bounded(max_queue_size);
        let shared = Arc::new(Shared {
            addr: addr.strip_suffix('/').unwrap_or(&addr).to_owned(),
            http: Http { timeout: Some(SEND_TIMEOUT.get()), ..Http::new(transport) },
            auth_cfg: config.auth_cfg,
            flush_interval,
            max_batch_size: or(config.max_batch_size, DEFAULT_MAX_BATCH_SIZE),
            input,
            done: Context::new(),
            is_vm_remote_write: AtomicBool::new(true),
        });
        let threads = (0..or(config.concurrency, cgroup::available_cpus() * 2)).map(|id| {
            let (shared, ctx) = (Arc::clone(&shared), ctx.clone());
            std::thread::Builder::new().name(format!("remotewrite-{id}")).spawn(move || shared.run(&ctx, id))
        });
        let threads = threads.collect::<std::io::Result<Vec<_>>>().context("cannot start a thread")?;
        Ok(Client { shared, input: RwLock::new(Some(tx)), max_queue_size, threads: Mutex::new(threads) })
    }
}

impl RemoteWriter for Client {
    /// Fails if the client is closed or the queue is full.
    fn push(&self, s: TimeSeries) -> Result<()> {
        METRICS.total.inc();
        let input = self.input.read();
        let result = match input.as_ref() {
            None => Err((s, "client is closed".to_owned())),
            Some(input) => input.try_send(s).map_err(|e| match e {
                TrySendError::Disconnected(s) => (s, "client is closed".to_owned()),
                TrySendError::Full(s) => {
                    let n = self.max_queue_size;
                    let e = format!(
                        "failed to push timeseries - queue is full ({n} entries). Queue size is controlled by -remoteWrite.maxQueueSize flag"
                    );
                    (s, e)
                }
            }),
        };
        result.map_err(|(s, e)| {
            METRICS.errors.inc();
            METRICS.dropped_rows.add(s.samples.len() as u64);
            anyhow!(e)
        })
    }

    /// Writes what is in the queue and stops the threads.
    fn close(&self) -> Result<()> {
        if self.input.write().take().is_none() {
            bail!("client is already closed");
        }
        self.shared.done.cancel();
        let start = Instant::now();
        infof!("shutting down remote write client: flushing remained series");
        for thread in self.threads.lock().drain(..) {
            let _ = thread.join();
        }
        infof!("shutting down remote write client: finished in {}", format_duration(start.elapsed()));
        Ok(())
    }
}

/// The context of a write, and the time when it is over.
struct WriteContext<'a> {
    ctx: &'a Context,
    deadline: Option<Instant>,
}

impl WriteContext<'_> {
    fn is_done(&self) -> bool {
        self.ctx.is_canceled() || self.deadline.is_some_and(|d| Instant::now() >= d)
    }
}

struct SendError {
    err: anyhow::Error,
    is_retriable: bool,
}

/// Counts the time until it is dropped.
struct FlushTimer {
    start: i64,
}

impl Drop for FlushTimer {
    fn drop(&mut self) {
        METRICS.flush_duration.update_duration(self.start);
        METRICS.send_duration.add((clock::monotonic_nanos() - self.start) as f64 / 1e9);
    }
}

impl Shared {
    fn run(&self, ctx: &Context, id: usize) {
        let mut batch = Vec::new();
        // Spread the writes over the interval to avoid congestion at the destination.
        let hash = xxh64(id.to_string().as_bytes(), 0);
        let jitter = self.flush_interval.mul_f64(hash as f64 / 2f64.powi(64));
        select! {
            recv(self.done.done()) -> _ => return self.shutdown(batch),
            recv(ctx.done()) -> _ => return self.shutdown(batch),
            recv(after(jitter)) -> _ => {}
        }
        let ticker = tick(self.flush_interval);
        let write_ctx = WriteContext { ctx, deadline: None };
        loop {
            select! {
                recv(self.done.done()) -> _ => return self.shutdown(batch),
                recv(ctx.done()) -> _ => return self.shutdown(batch),
                recv(ticker) -> _ => {
                    self.flush(&write_ctx, &mut batch);
                    // After a slow write there may be a stale tick, which would cause a small write.
                    let _ = ticker.try_recv();
                }
                recv(self.input) -> s => {
                    let Ok(s) = s else { return self.shutdown(batch) };
                    batch.push(s);
                    if batch.len() >= self.max_batch_size {
                        self.flush(&write_ctx, &mut batch);
                    }
                }
            }
        }
    }

    /// Writes the rest of the queue.
    fn shutdown(&self, mut batch: Vec<TimeSeries>) {
        let ctx = Context::new();
        let ctx = WriteContext { ctx: &ctx, deadline: Some(Instant::now() + SHUTDOWN_TIMEOUT) };
        // The queue ends with the close. Until then the groups may write the results of the last evaluation.
        while let Ok(s) = self.input.recv() {
            batch.push(s);
            if batch.len() >= self.max_batch_size {
                self.flush(&ctx, &mut batch);
            }
        }
        self.flush(&ctx, &mut batch);
    }

    /// Writes the batch and empties it. Failed requests are repeated for a while.
    fn flush(&self, ctx: &WriteContext, batch: &mut Vec<TimeSeries>) {
        METRICS.queue_size.update(self.input.len() as f64);
        if batch.is_empty() {
            return;
        }
        let _timer = FlushTimer { start: clock::monotonic_nanos() };
        let data = marshal(batch);
        let mut block = Vec::new();
        if self.is_vm_remote_write.load(Ordering::Relaxed) {
            zstd::compress_level(&mut block, &data, 0);
        } else {
            snappy::encode(&mut block, &data);
        }
        if self.send_with_retries(ctx, block.into()) {
            METRICS.sent_rows.add(batch.len() as u64);
            METRICS.flushed_rows.update(batch.len() as f64);
        } else {
            METRICS.errors.inc();
            METRICS.dropped_rows.add(batch.iter().map(|s| s.samples.len() as u64).sum());
            errorf!("attempts to send remote-write request failed - dropping {} time series", batch.len());
        }
        batch.clear();
    }

    /// Returns whether the block was written.
    fn send_with_retries(&self, ctx: &WriteContext, block: Arc<[u8]>) -> bool {
        let max_time = RETRY_MAX_TIME.get();
        let mut backoff = BackoffTimer::new(RETRY_MIN_INTERVAL.get(), max_time);
        let start = Instant::now();
        for attempt in 1.. {
            let mut result = self.send(ctx, &block);
            if result.as_ref().is_err_and(|e| is_closed_connection(&e.err)) {
                result = self.send(ctx, &block);
            }
            let Err(e) = result else {
                METRICS.sent_bytes.add(block.len() as u64);
                METRICS.flushed_bytes.update(block.len() as f64);
                return true;
            };
            warnf!("attempt {} to send request failed: {:#} (retriable: {})", attempt, e.err, e.is_retriable);
            if !e.is_retriable {
                break;
            }
            if ctx.is_done() {
                errorf!("interrupting retry attempt {}: context cancelled", attempt);
                break;
            }
            let Some(mut left) = max_time.checked_sub(start.elapsed()) else { break };
            if let Some(deadline) = ctx.deadline {
                left = left.min(deadline.saturating_duration_since(Instant::now()));
            }
            if backoff.current_delay() > left {
                backoff.set_delay(left);
            }
            backoff.wait(ctx.ctx.done());
        }
        false
    }

    fn send(&self, ctx: &WriteContext, data: &Arc<[u8]>) -> Result<(), SendError> {
        let retriable = |err| SendError { err, is_retriable: true };
        let fatal = |err| SendError { err, is_retriable: false };
        let req = self.new_request(ctx, data)?;
        let url = req.url.redacted();
        let resp = self.http.send(req).map_err(|e| {
            let len = data.len();
            retriable(e.context(format!("error while sending request to {url}; Data len {len}({len})")))
        })?;
        let status = resp.status;
        let body = resp.bytes().unwrap_or_default();
        // According to https://prometheus.io/docs/concepts/remote_write_spec/ receivers must respond
        // with 2xx if the write is successful.
        if status / 100 == 2 {
            return Ok(());
        }
        // The specification of remote write v1 implies 400 for unsupported encodings, that of v2 demands 415.
        // Implementations of v1 use both.
        if matches!(status, 400 | 415) && is_zstd(data) {
            infof!(
                "received unsupported media type or bad request from remote storage at {}. Re-packing the block to Prometheus remote write and retrying.See https://docs.victoriametrics.com/victoriametrics/vmagent/#victoriametrics-remote-write-protocol",
                Quoted(&url)
            );
            match repack_block_from_zstd_to_snappy(data) {
                Ok(data) => {
                    infof!(
                        "received unsupported media type or bad request from remote storage at {}. Downgrading protocol from VictoriaMetrics to Prometheus remote write for all future requests. See https://docs.victoriametrics.com/victoriametrics/vmagent/#victoriametrics-remote-write-protocol",
                        Quoted(&url)
                    );
                    self.is_vm_remote_write.store(false, Ordering::Relaxed);
                    return self.send(ctx, &data);
                }
                Err(e) => warnf!(
                    "failed to repack zstd block ({} bytes) to snappy: {:#}; The block will be rejected. Possible cause: ungraceful shutdown leading to persisted queue corruption.",
                    data.len(),
                    e
                ),
            }
        }
        let body = String::from_utf8_lossy(&body);
        let err = anyhow!("unexpected response code {status} for {url}. Response body {}", Quoted(&body));
        // Requests must not be repeated after 4xx responses other than 429.
        Err(if status / 100 == 4 && status != 429 { fatal(err) } else { retriable(err) })
    }

    fn new_request(&self, ctx: &WriteContext, data: &Arc<[u8]>) -> Result<Request, SendError> {
        let error = |is_retriable| move |err| SendError { err, is_retriable };
        let mut req = Request::new("POST", &self.addr)
            .context("failed to create new HTTP request")
            .map_err(error(true))?
            .with_body(Arc::clone(data));
        req.context = Some(ctx.ctx.clone());
        req.deadline = ctx.deadline;
        req.headers.set("User-Agent", "vmalert");
        req.headers.set("Content-Type", "application/x-protobuf");
        if is_zstd(data) {
            req.headers.set("Content-Encoding", "zstd");
            req.headers.set("X-VictoriaMetrics-Remote-Write-Version", "1");
        } else {
            req.headers.set("Content-Encoding", "snappy");
            req.headers.set("X-Prometheus-Remote-Write-Version", "0.1.0");
        }
        if let Some(auth) = &self.auth_cfg {
            auth.set_headers(&mut req, true).map_err(error(false))?;
        }
        if !DISABLE_PATH_APPEND.get() {
            req.url.path = join_path(&[&req.url.path, "/api/v1/write"]);
        }
        Ok(req)
    }
}

fn repack_block_from_zstd_to_snappy(block: &[u8]) -> Result<Arc<[u8]>> {
    let mut plain = Vec::with_capacity(block.len() * 2);
    decompress_zstd(&mut plain, block)?;
    let mut packed = Vec::new();
    snappy::encode(&mut packed, &plain);
    Ok(packed.into())
}
