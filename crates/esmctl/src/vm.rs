//! `app/vmctl/vm`: inserts time series via the import protocol of VictoriaMetrics.
mod stats;
mod timeseries;

use std::io::{self, BufWriter, Write};
use std::sync::{Arc, LazyLock};
use std::thread::JoinHandle;

use anyhow::{Context as _, Result, anyhow, bail};
use crossbeam_channel::{Receiver, Sender, bounded, select, unbounded};
use esm_backup::Context;
use esm_encoding::decimal::{round_to_decimal_digits, round_to_significant_figures};
use esm_http::client::{Client, Request, Transport};
use esm_http::promauth;
use esm_http::url::query_escape;
use esm_runtime::metrics::{self, Counter, Histogram};
use esm_runtime::{clock, redact};
use flate2::Compression;
use flate2::write::GzEncoder;
use parking_lot::{Mutex, RwLock};

pub use stats::{Stats, since};
pub use timeseries::{LabelPair, TimeSeries};

use crate::backoff::Backoff;
use crate::barpool::{self, Bar};
use crate::limiter::{Limiter, WriteLimiter};
use crate::secrets::Masker;

const DEFAULT_BATCH_SIZE: usize = 100_000;

/// The params of the [`Importer`].
pub struct Config {
    /// VictoriaMetrics address to perform import requests.
    pub addr: String,
    pub auth_cfg: promauth::Config,
    pub transport: Transport,
    /// Defines number of workers performing the import requests concurrently.
    pub concurrency: u8,
    /// Whether to apply gzip compression.
    pub compress: bool,
    /// AccountID for cluster version. Empty value assumes it is a single node version.
    pub account_id: String,
    /// Defines how many samples importer collects before sending the import request.
    pub batch_size: i64,
    /// The number of significant figures to leave in metric values before importing. Zero value saves all of them.
    pub significant_figures: i64,
    /// The number of decimal digits after the point that must be left in metric values before importing.
    pub round_digits: i64,
    /// Will be added to all imported series. Must be in label=value format.
    pub extra_labels: Vec<String>,
    /// Defines a data transfer speed in bytes per second, which all the workers share.
    pub rate_limit: i64,
    /// Defines backoff policy for retries.
    pub backoff: Backoff,
    /// Hides our credentials in the responses.
    pub masker: Masker,
}

struct ImportMetrics {
    requests_total: Arc<Counter>,
    request_errors_total: Arc<Counter>,
    samples_total: Arc<Counter>,
    bytes_total: Arc<Counter>,
    request_duration: Arc<Histogram>,
}

/// They appear once there is an importer, as in Go.
static METRICS: LazyLock<ImportMetrics> = LazyLock::new(|| ImportMetrics {
    requests_total: metrics::get_or_create_counter("vmctl_importer_requests_total"),
    request_errors_total: metrics::get_or_create_counter("vmctl_importer_request_errors_total"),
    samples_total: metrics::get_or_create_counter("vmctl_importer_samples_total"),
    bytes_total: metrics::get_or_create_counter("vmctl_importer_bytes_total"),
    request_duration: metrics::get_or_create_histogram("vmctl_importer_request_duration_seconds"),
});

/// The outcome of an import request which wasn't reported otherwise.
pub struct ImportError {
    /// The batch of time series processed by the importer at the moment.
    pub batch: Vec<TimeSeries>,
    /// If it is `None`, then `batch` is the latest delivered one.
    pub err: Option<anyhow::Error>,
}

/// Performs insertion of time series.
/// See <https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#how-to-import-time-series-data>
pub struct Importer {
    shared: Arc<Shared>,
    /// `None` once the importer is closed.
    input: RwLock<Option<Sender<TimeSeries>>>,
    /// Is disconnected once the importer is closed.
    closed: Receiver<()>,
    close: Mutex<Option<Sender<()>>>,
    errors: Receiver<ImportError>,
    workers: Mutex<Vec<JoinHandle<()>>>,
}

/// What the workers need.
struct Shared {
    addr: String,
    import_path: String,
    auth_cfg: promauth::Config,
    client: Client,
    compress: bool,
    limiter: Arc<Limiter>,
    stats: Mutex<Stats>,
    backoff: Backoff,
    masker: Masker,
    batch_size: usize,
    significant_figures: i64,
    round_digits: i64,
}

/// Adds extra labels query params to given url path.
pub fn add_extra_labels_to_import_path(path: &str, extra_labels: &[String]) -> Result<String> {
    let mut dst = path.to_owned();
    for extra_label in extra_labels {
        if !extra_label.contains('=') {
            bail!("bad format for extra_label flag, it must be `key=value`, got: {extra_label:?}");
        }
        let separator = if dst.contains('?') { '&' } else { '?' };
        dst = format!("{dst}{separator}extra_label={}", query_escape(extra_label));
    }
    Ok(dst)
}

impl Importer {
    /// Checks that the destination is available and starts the workers.
    pub fn new(ctx: &Context, cfg: Config) -> Result<Importer> {
        if cfg.concurrency < 1 {
            bail!("concurrency can't be lower than 1");
        }
        let addr = cfg.addr.trim_end_matches('/').to_owned();
        let import_path = match cfg.account_id.as_str() {
            // See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#how-to-import-time-series-data
            "" => format!("{addr}/api/v1/import"),
            // See https://docs.victoriametrics.com/victoriametrics/cluster-victoriametrics/#url-format
            account_id => format!("{addr}/insert/{account_id}/prometheus/api/v1/import"),
        };
        let import_path = add_extra_labels_to_import_path(&import_path, &cfg.extra_labels)?;
        LazyLock::force(&METRICS);
        let shared = Arc::new(Shared {
            import_path,
            auth_cfg: cfg.auth_cfg,
            client: Client::new(Arc::new(cfg.transport)),
            compress: cfg.compress,
            limiter: Arc::new(Limiter::new(cfg.rate_limit)),
            stats: Mutex::new(Stats::new()),
            backoff: cfg.backoff,
            masker: cfg.masker,
            batch_size: usize::try_from(cfg.batch_size).ok().filter(|&n| n > 0).unwrap_or(DEFAULT_BATCH_SIZE),
            significant_figures: cfg.significant_figures,
            round_digits: cfg.round_digits,
            addr,
        });
        shared.ping().with_context(|| format!("ping to {:?} failed", redact::url(&shared.addr)))?;

        let (close, closed) = bounded(0);
        let (input, series) = bounded(usize::from(cfg.concurrency) * 4);
        // Go limits the number of the errors by the number of the workers, and hangs if nobody reads more of them.
        let (errors_tx, errors) = unbounded();
        let mut workers = Vec::new();
        for i in 0..cfg.concurrency {
            let worker = Worker {
                shared: Arc::clone(&shared),
                ctx: ctx.clone(),
                bar: barpool::add_worker(i),
                series: series.clone(),
                closed: closed.clone(),
                errors: errors_tx.clone(),
            };
            let thread = std::thread::Builder::new().name("vm-importer".to_owned());
            workers.push(thread.spawn(move || worker.run()).context("cannot start a worker")?);
        }
        shared.reset_stats();
        Ok(Importer {
            shared,
            input: RwLock::new(Some(input)),
            closed,
            close: Mutex::new(Some(close)),
            errors,
            workers: Mutex::new(workers),
        })
    }

    pub fn reset_stats(&self) {
        self.shared.reset_stats();
    }

    pub fn stats(&self) -> String {
        self.shared.stats.lock().to_string()
    }

    /// The results which are not returned by [`input`](Self::input). The channel is disconnected once the importer is
    /// closed.
    pub fn errors(&self) -> &Receiver<ImportError> {
        &self.errors
    }

    /// Passes the time series to the workers.
    pub fn input(&self, ts: TimeSeries) -> Result<()> {
        // The lock isn't held while waiting for a worker.
        let input = self.input.read().clone();
        let Some(input) = input else { bail!("importer is closed") };
        select! {
            recv(self.closed) -> _ => bail!("importer is closed"),
            send(input, ts) -> res => res.map_err(|_| anyhow!("importer is closed")),
            recv(self.errors) -> err => match err {
                Ok(ImportError { err: Some(err), .. }) => Err(err),
                _ => bail!("process aborted"),
            },
        }
    }

    /// Sends the signal to all the workers to exit, and waits until they are finished.
    pub fn close(&self) {
        *self.input.write() = None;
        drop(self.close.lock().take());
        // Another thread waits until this one has finished.
        for worker in self.workers.lock().drain(..) {
            let _ = worker.join();
        }
    }
}

struct Worker {
    shared: Arc<Shared>,
    ctx: Context,
    bar: Bar,
    series: Receiver<TimeSeries>,
    closed: Receiver<()>,
    errors: Sender<ImportError>,
}

impl Worker {
    fn run(self) {
        let mut batch: Vec<TimeSeries> = Vec::new();
        let mut data_points = 0;
        // In monotonic nanoseconds.
        let mut wait_for_batch = None;
        loop {
            let ts = select! {
                recv(self.closed) -> _ => break,
                recv(self.series) -> ts => ts,
            };
            // The input is closed right before the importer.
            let Ok(ts) = ts else { break };
            let waiting_since = *wait_for_batch.get_or_insert_with(clock::monotonic_nanos);
            data_points += ts.values.len();
            self.bar.add(ts.values.len() as i64);
            batch.push(self.shared.round(ts));
            if data_points < self.shared.batch_size {
                continue;
            }
            self.shared.stats.lock().idle += since(waiting_since);
            if let Err(err) = self.flush(&batch) {
                let _ = self.errors.send(ImportError { batch: std::mem::take(&mut batch), err: Some(err) });
            }
            data_points = 0;
            batch.clear();
            wait_for_batch = Some(clock::monotonic_nanos());
        }
        batch.extend(self.series.iter().map(|ts| self.shared.round(ts)));
        let (_, result) = self.shared.backoff.retry(&self.ctx, || self.shared.import(&batch));
        let _ = self.errors.send(ImportError { batch, err: result.err() });
    }

    fn flush(&self, batch: &[TimeSeries]) -> Result<()> {
        let (attempts, result) = self.shared.backoff.retry(&self.ctx, || self.shared.import(batch));
        result.with_context(|| format!("import failed with {attempts} retries"))?;
        self.shared.stats.lock().retries = attempts;
        Ok(())
    }
}

/// Counts the bytes written.
struct CountingWriter<W> {
    w: W,
    n: u64,
}

impl<W: Write> Write for CountingWriter<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let n = self.w.write(data)?;
        self.n += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.w.flush()
    }
}

impl Shared {
    fn reset_stats(&self) {
        *self.stats.lock() = Stats::new();
    }

    fn round(&self, mut ts: TimeSeries) -> TimeSeries {
        if self.significant_figures > 0 {
            let digits = i32::try_from(self.significant_figures).unwrap_or(i32::MAX);
            ts.values.iter_mut().for_each(|v| *v = round_to_significant_figures(*v, digits));
        }
        if self.round_digits < 100 {
            let digits = i32::try_from(self.round_digits).unwrap_or(i32::MIN);
            ts.values.iter_mut().for_each(|v| *v = round_to_decimal_digits(*v, digits));
        }
        ts
    }

    fn shown_addr(&self) -> std::borrow::Cow<'_, str> {
        redact::url(&self.addr)
    }

    fn new_request(&self, method: &str, url: &str) -> Result<Request> {
        let request =
            Request::new(method, url).with_context(|| format!("cannot create request to {:?}", self.shown_addr()));
        let mut request = request?;
        self.auth_cfg
            .set_headers(&mut request, true)
            .with_context(|| format!("failed to set headers for {:?}", self.shown_addr()))?;
        Ok(request)
    }

    fn ping(&self) -> Result<()> {
        let request = self.new_request("GET", &format!("{}/health", self.addr))?;
        let status = self.client.send(request)?.status;
        if status != 200 {
            bail!("bad status code: {status}");
        }
        Ok(())
    }

    /// Marshals `batch`. Returns the size without compression, too.
    fn marshal(&self, batch: &[TimeSeries]) -> io::Result<(Vec<u8>, u64)> {
        let write = |w: &mut dyn Write| -> io::Result<u64> {
            // The limit is for the uncompressed data.
            let mut w = CountingWriter { w: WriteLimiter::new(w, Arc::clone(&self.limiter)), n: 0 };
            let mut buffered = BufWriter::with_capacity(16 * 1024, &mut w);
            batch.iter().try_for_each(|ts| ts.write(&mut buffered))?;
            buffered.flush()?;
            drop(buffered);
            Ok(w.n)
        };
        let mut body = Vec::new();
        if !self.compress {
            let n = write(&mut body)?;
            return Ok((body, n));
        }
        let mut encoder = GzEncoder::new(body, Compression::new(1));
        let n = write(&mut encoder)?;
        Ok((encoder.finish()?, n))
    }

    /// Imports the batch with a single request.
    fn import(&self, batch: &[TimeSeries]) -> Result<()> {
        if batch.is_empty() {
            return Ok(());
        }
        let start_time = clock::monotonic_nanos();
        METRICS.requests_total.inc();
        let result = self.send_batch(batch, start_time);
        match &result {
            Ok(bytes) => {
                let samples = batch.iter().map(|ts| ts.values.len() as u64).sum();
                METRICS.samples_total.add(samples);
                METRICS.bytes_total.add(*bytes);
                let mut stats = self.stats.lock();
                stats.bytes += bytes;
                stats.samples += samples;
                stats.requests += 1;
            }
            Err(_) => METRICS.request_errors_total.inc(),
        }
        result.map(|_| ())
    }

    fn send_batch(&self, batch: &[TimeSeries], start_time: i64) -> Result<u64> {
        let mut request = self.new_request("POST", &self.import_path)?;
        if self.compress {
            request.headers.set("Content-Encoding", "gzip");
        }
        let (body, bytes) = self.marshal(batch).context("write err")?;
        let result = self.send(request.with_body(body));
        METRICS.request_duration.update_duration(start_time);
        result.with_context(|| format!("import request error for {:?}", self.shown_addr()))?;
        Ok(bytes)
    }

    fn send(&self, request: Request) -> Result<()> {
        let response = self.client.send(request).context("unexpected error when performing request")?;
        let status = response.status;
        if status == 204 {
            return Ok(());
        }
        let body =
            response.bytes().with_context(|| format!("failed to read response body for status code {status}"))?;
        let body = self.masker.mask(&body);
        // Such requests are retried, too, see `backoff::BadRequest`.
        let prefix = if status == 400 { "bad request: " } else { "" };
        bail!("{prefix}unexpected response code {status}: {body}")
    }
}

#[cfg(test)]
mod tests;
