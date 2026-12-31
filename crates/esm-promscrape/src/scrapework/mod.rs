//! The scraping of one target.
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, LazyLock, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use crossbeam_channel::{Receiver, Sender, bounded};
use esm_http::auth::Token;
use esm_http::promauth::Config as AuthConfig;
use esm_http::proxy::ProxyUrl;
use esm_protocol::prompb::WriteRequest;
use esm_protocol::promrelabel::ParsedConfigs;
use esm_protocol::promutil::Labels;
use esm_protocol::protoparser::protoparserutil::get_uncompressed_reader;
use esm_runtime::gofmt::{Quoted, format_duration};
use esm_runtime::metrics::{Counter, Histogram, get_or_create_counter, get_or_create_histogram};
use esm_runtime::{cgroup, clock, errorf, warnf};
use esm_util::bloomfilter::Limiter;
use esm_util::chunkedbuffer;
use parking_lot::Mutex;

use crate::flags::*;
use crate::redact::{redact_label_value, redact_url};
use crate::targetstatus::{CompressedLabels, tsm_global};

mod process;
mod write_request;

#[cfg(test)]
pub(crate) use write_request::{WriteRequestCtx, append_extra_labels, float_label_value_normalizer, is_auto_metric};

/// Receives the scraped data. It must be safe to call from several threads at once.
pub type PushDataFn = Arc<dyn Fn(Option<&Token>, &WriteRequest<'_>) + Send + Sync>;

/// Reads a scrape response into the buffer; returns whether it is gzipped.
pub(crate) type ReadDataFn = Box<dyn Fn(&mut chunkedbuffer::Buffer) -> Result<bool> + Send + Sync>;

/// A target to scrape, immutable for its lifetime.
#[derive(Clone, Default)]
pub struct ScrapeWork {
    /// The full URL, including the query args.
    pub scrape_url: String,
    pub scrape_interval: Duration,
    pub scrape_timeout: Duration,
    /// The maximum size of the uncompressed response.
    pub max_scrape_size: i64,
    pub honor_labels: bool,
    pub honor_timestamps: bool,
    pub deny_redirects: bool,
    /// The labels before relabeling, sorted; `None` with `-promscrape.dropOriginalLabels`.
    pub(crate) original_labels: Option<Arc<CompressedLabels>>,
    /// The labels added to the scraped metrics, sorted.
    pub labels: Labels<'static>,
    /// `global.external_labels`, added after the relabeling.
    pub external_labels: Option<Arc<Labels<'static>>>,
    pub proxy_url: Option<ProxyUrl>,
    pub proxy_auth_config: Option<Arc<AuthConfig>>,
    pub auth_config: Option<Arc<AuthConfig>>,
    pub relabel_configs: Arc<ParsedConfigs>,
    pub metric_relabel_configs: Arc<ParsedConfigs>,
    pub sample_limit: i64,
    pub disable_compression: bool,
    pub disable_keep_alive: bool,
    pub stream_parse: bool,
    pub scrape_align_interval: Duration,
    pub scrape_offset: Duration,
    pub series_limit: i64,
    pub label_limit: i64,
    pub no_stale_markers: bool,
    pub auth_token: Option<Token>,
    /// The unix socket to scrape through, if non-empty.
    pub unix_socket: String,
    /// The `job_name` of the config, which relabeling may change in `labels`.
    pub job_name_original: String,
}

impl ScrapeWork {
    fn can_switch_to_stream_parse_mode(&self) -> bool {
        // The limits can't be applied in stream parsing mode.
        self.sample_limit <= 0 && self.series_limit <= 0
    }

    /// Identifies the target, for telling which targets appeared and disappeared.
    /// It may hold the credentials of the scrape URL, so it must never be shown.
    pub(crate) fn key(&self) -> String {
        let auth = |c: &Option<Arc<AuthConfig>>| c.as_ref().map_or_else(String::new, ToString::to_string);
        format!(
            "JobNameOriginal={}, ScrapeURL={}, UnixSocket={}, ScrapeInterval={}, ScrapeTimeout={}, HonorLabels={}, \
             HonorTimestamps={}, DenyRedirects={}, Labels={}, ExternalLabels={}, MaxScrapeSize={}, \
             ProxyURL={}, ProxyAuthConfig={}, AuthConfig={}, MetricRelabelConfigs={}, \
             SampleLimit={}, DisableCompression={}, DisableKeepAlive={}, StreamParse={}, \
             ScrapeAlignInterval={}, ScrapeOffset={}, SeriesLimit={}, LabelLimit={}, NoStaleMarkers={}",
            self.job_name_original,
            self.scrape_url,
            self.unix_socket,
            format_duration(self.scrape_interval),
            format_duration(self.scrape_timeout),
            self.honor_labels,
            self.honor_timestamps,
            self.deny_redirects,
            self.labels,
            self.external_labels.as_deref().map_or_else(|| "{}".to_owned(), ToString::to_string),
            self.max_scrape_size,
            self.proxy_url.as_ref().map_or_else(String::new, ProxyUrl::digest),
            auth(&self.proxy_auth_config),
            auth(&self.auth_config),
            Quoted(&self.metric_relabel_configs.to_string()),
            self.sample_limit,
            self.disable_compression,
            self.disable_keep_alive,
            self.stream_parse,
            format_duration(self.scrape_align_interval),
            format_duration(self.scrape_offset),
            self.series_limit,
            self.label_limit,
            self.no_stale_markers
        )
    }

    pub(crate) fn job(&self) -> String {
        String::from_utf8_lossy(self.labels.get("job")).into_owned()
    }

    /// The URL without its credentials.
    pub(crate) fn shown_url(&self) -> std::borrow::Cow<'_, str> {
        redact_url(&self.scrape_url)
    }

    /// The labels for log messages, without credentials.
    pub(crate) fn shown_labels(&self) -> String {
        labels_string(&self.labels)
    }
}

/// Go's `Labels.String`, without credentials.
pub(crate) fn labels_string(labels: &Labels) -> String {
    let mut shown = labels.clone();
    for l in &mut shown.labels {
        let name = String::from_utf8_lossy(&l.name);
        if let Ok(value) = std::str::from_utf8(&l.value)
            && let std::borrow::Cow::Owned(v) = redact_label_value(&name, value)
        {
            l.value = v.into_bytes().into();
        }
    }
    shown.to_string()
}

/// What the scrapes and the stale markers of a target share.
pub(crate) struct Target {
    pub config: Arc<ScrapeWork>,
    push_data: PushDataFn,
    /// The scraper group, such as `static_configs`.
    pub group: String,
    series_limit_exceeded: AtomicBool,
    series_limiter: OnceLock<Option<Limiter>>,
    /// The parse errors of the current scrape, for `-promscrape.maxParseErrorsPerScrape`.
    pub parse_errors_count: AtomicI64,
}

/// What a scrape leaves for the next one.
#[derive(Default)]
struct State {
    /// The last successful response, compressed; empty with stale markers off.
    last_scrape_compressed: Vec<u8>,
    last_scrape_len: usize,
    last_scrape_success: bool,
    // For -promscrape.suppressScrapeErrorsDelay.
    next_error_log_time: i64,
    failure_requests_count: u64,
    success_requests_count: u64,
}

pub(crate) struct ScrapeWorker {
    pub target: Arc<Target>,
    read_data: ReadDataFn,
    state: Mutex<State>,
    /// Set when the target disappears; a response read afterwards is dropped.
    cancelled: AtomicBool,
}

/// A counting semaphore as wide as the CPUs, bounding the memory used at once.
pub(crate) struct Limit(Sender<()>, Receiver<()>);

pub(crate) struct Permit<'a>(&'a Limit);

impl Limit {
    fn per_cpu() -> Limit {
        let (tx, rx) = bounded(cgroup::available_cpus().max(1));
        Limit(tx, rx)
    }

    pub(crate) fn acquire(&self) -> Permit<'_> {
        // Both ends live as long as the limit, so neither call fails.
        let _ = self.0.send(());
        Permit(self)
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        let _ = (self.0).1.recv();
    }
}

static PROCESS_LIMIT: LazyLock<Limit> = LazyLock::new(Limit::per_cpu);
static STALE_LIMIT: LazyLock<Limit> = LazyLock::new(Limit::per_cpu);

pub(crate) struct ScrapeMetrics {
    scrape_duration: Arc<Histogram>,
    scrape_response_size: Arc<Histogram>,
    scraped_samples: Arc<Histogram>,
    pub skipped_by_sample_limit: Arc<Counter>,
    pub skipped_by_label_limit: Arc<Counter>,
    failed: Arc<Counter>,
    pub missed: Arc<Counter>,
    push_data_duration: Arc<Histogram>,
    stale_samples_created: Arc<Counter>,
}

pub(crate) static METRICS: LazyLock<ScrapeMetrics> = LazyLock::new(|| ScrapeMetrics {
    scrape_duration: get_or_create_histogram("vm_promscrape_scrape_duration_seconds"),
    scrape_response_size: get_or_create_histogram("vm_promscrape_scrape_response_size_bytes"),
    scraped_samples: get_or_create_histogram("vm_promscrape_scraped_samples"),
    skipped_by_sample_limit: get_or_create_counter("vm_promscrape_scrapes_skipped_by_sample_limit_total"),
    skipped_by_label_limit: get_or_create_counter("vm_promscrape_scrapes_skipped_by_label_limit_total"),
    failed: get_or_create_counter("vm_promscrape_scrapes_failed_total"),
    missed: get_or_create_counter("vm_promscrape_scrapes_missed_total"),
    push_data_duration: get_or_create_histogram("vm_promscrape_push_data_duration_seconds"),
    stale_samples_created: get_or_create_counter("vm_promscrape_stale_samples_created_total"),
});

esm_runtime::inventory::submit! {
    esm_runtime::metrics::Init(|| {
        LazyLock::force(&METRICS);
    })
}

/// Why a scrape which is in flight while its target disappears ends.
const CANCELED: &str = "context canceled";

impl Target {
    pub(crate) fn series_limiter(&self) -> Option<&Limiter> {
        self.series_limiter
            .get_or_init(|| {
                let limit = self.config.series_limit;
                (limit > 0).then(|| Limiter::new(limit as usize, Duration::from_secs(24 * 3600)))
            })
            .as_ref()
    }

    pub(crate) fn push_data(&self, wr: &WriteRequest) {
        let start = clock::now_nanos();
        (self.push_data)(self.config.auth_token.as_ref(), wr);
        METRICS.push_data_duration.update_duration(start);
    }

    pub(crate) fn log_error(&self, s: &str) {
        if !*SUPPRESS_SCRAPE_ERRORS.get() {
            errorf!(
                "error when scraping {} from job {} with labels {}: {}; scrape errors can be disabled by -promscrape.suppressScrapeErrors command-line flag",
                Quoted(&self.config.shown_url()),
                Quoted(&self.config.job()),
                self.config.shown_labels(),
                s
            );
        }
    }

    /// Logs `s` unless the scrape already logged `-promscrape.maxParseErrorsPerScrape` errors.
    fn log_parse_error(&self, s: &str) {
        if *SUPPRESS_SCRAPE_ERRORS.get() {
            return;
        }
        let n = self.parse_errors_count.fetch_add(1, Ordering::Relaxed) + 1;
        let max = *MAX_PARSE_ERRORS_PER_SCRAPE.get();
        if max > 0 && n > max {
            return;
        }
        errorf!(
            "error when scraping {} from job {} with labels {}: {}; see how to limit or disable these errors at https://docs.victoriametrics.com/victoriametrics/vmagent/#troubleshooting",
            Quoted(&self.config.shown_url()),
            Quoted(&self.config.job()),
            self.config.shown_labels(),
            s
        );
    }
}

impl ScrapeWorker {
    pub(crate) fn new(
        config: Arc<ScrapeWork>,
        group: &str,
        read_data: ReadDataFn,
        push_data: PushDataFn,
    ) -> Arc<ScrapeWorker> {
        Arc::new(ScrapeWorker {
            target: Arc::new(Target {
                config,
                push_data,
                group: group.to_owned(),
                series_limit_exceeded: AtomicBool::new(false),
                series_limiter: OnceLock::new(),
                parse_errors_count: AtomicI64::new(0),
            }),
            read_data,
            state: Mutex::default(),
            cancelled: AtomicBool::new(false),
        })
    }

    pub(crate) fn config(&self) -> &ScrapeWork {
        &self.target.config
    }

    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// Fetches the response of the target as a scrape does, for `/target_response`.
    pub(crate) fn get_target_response(&self) -> Result<Vec<u8>> {
        let mut cb = chunkedbuffer::get();
        let res = (self.read_data)(&mut cb).and_then(|gzipped| {
            let mut dst = Vec::new();
            self.read_from_buffer(&mut dst, &cb, gzipped).map(|()| dst)
        });
        chunkedbuffer::put(cb);
        res
    }

    fn read_from_buffer(&self, dst: &mut Vec<u8>, src: &chunkedbuffer::Buffer, gzipped: bool) -> Result<()> {
        let cfg = self.config();
        if !gzipped {
            src.must_write_to(dst);
            return Ok(());
        }
        let url = cfg.shown_url();
        let reader = get_uncompressed_reader(src.new_reader(), "gzip")
            .with_context(|| format!("cannot decompress response body from {url}"))?;
        std::io::Read::read_to_end(&mut std::io::Read::take(reader, cfg.max_scrape_size.max(0) as u64 + 1), dst)
            .with_context(|| format!("cannot read gzipped response body from {url}"))?;
        if dst.len() as i64 > cfg.max_scrape_size {
            crate::client::max_scrape_size_exceeded().inc();
            bail!(
                "the uncompressed response from {} exceeds -promscrape.maxScrapeSize or max_scrape_size in the scrape config ({} bytes). \
                 Possible solutions are: reduce the response size for the target, increase -promscrape.maxScrapeSize command-line flag, \
                 increase max_scrape_size value in scrape config for the given target",
                Quoted(&url),
                cfg.max_scrape_size
            );
        }
        Ok(())
    }

    pub(crate) fn scrape_and_log_error(
        &self,
        self_arc: &Arc<ScrapeWorker>,
        scrape_timestamp: i64,
        real_timestamp: i64,
    ) {
        let err = scrape_internal(self_arc, scrape_timestamp, real_timestamp).err();
        if *SUPPRESS_SCRAPE_ERRORS.get() || self.is_cancelled() {
            return;
        }
        let cfg = self.config();
        let max = *MAX_PARSE_ERRORS_PER_SCRAPE.get();
        let suppressed = self.target.parse_errors_count.load(Ordering::Relaxed) - max;
        if max > 0 && suppressed > 0 {
            warnf!(
                "suppressed {} parse errors when scraping {} from job {} with labels {} after logging -promscrape.maxParseErrorsPerScrape={} errors",
                suppressed,
                Quoted(&cfg.shown_url()),
                Quoted(&cfg.job()),
                cfg.shown_labels(),
                max
            );
        }
        let delay = *SUPPRESS_SCRAPE_ERRORS_DELAY.get();
        let delay_msecs = delay.as_millis() as i64;
        let mut state = self.state.lock();
        let Some(err) = err else {
            state.success_requests_count += 1;
            return;
        };
        state.failure_requests_count += 1;
        if state.next_error_log_time == 0 {
            state.next_error_log_time = real_timestamp + delay_msecs;
        }
        if real_timestamp < state.next_error_log_time {
            return;
        }
        warnf!(
            "cannot scrape target {} ({}) {} out of {} times during -promscrape.suppressScrapeErrorsDelay={}; the last error: {:#}",
            Quoted(&cfg.shown_url()),
            cfg.shown_labels(),
            state.failure_requests_count,
            state.failure_requests_count + state.success_requests_count,
            format_duration(delay),
            err
        );
        state.next_error_log_time = real_timestamp + delay_msecs;
        state.failure_requests_count = 0;
        state.success_requests_count = 0;
    }

    /// Sends the stale markers of a disappeared target and drops its series limiter.
    ///
    /// Waits for the processing of a scrape in progress, but not for its response.
    /// `send_markers` is false on shutdown, like in Prometheus.
    pub(crate) fn finish(&self, send_markers: bool, timestamp: i64) {
        self.cancel();
        if send_markers {
            let _permit = PROCESS_LIMIT.acquire();
            let state = self.state.lock();
            let last = self.load_last_scrape(&state);
            self.target.send_stale_series(&String::from_utf8_lossy(&last), "", timestamp, true);
        }
        // Waits for a scrape which got its response before the cancellation.
        drop(self.state.lock());
    }
}

/// One scrape: reads the response and processes it.
pub(crate) fn scrape_internal(sw: &Arc<ScrapeWorker>, scrape_timestamp: i64, real_timestamp: i64) -> Result<()> {
    sw.target.parse_errors_count.store(0, Ordering::Relaxed);

    // The response is read whole even in stream parsing mode, so that the scrape duration
    // doesn't include the processing.
    let mut cb = chunkedbuffer::get();
    let res = (sw.read_data)(&mut cb);
    let duration_seconds = (clock::now_millis() - real_timestamp) as f64 / 1e3;
    METRICS.scrape_duration.update(duration_seconds);

    let _permit = PROCESS_LIMIT.acquire();
    let mut state = sw.state.lock();
    if sw.is_cancelled() {
        chunkedbuffer::put(cb);
        bail!(CANCELED);
    }
    let mut body = esm_util::leveledbytebufferpool::get(state.last_scrape_len);
    let res = res.and_then(|gzipped| sw.read_from_buffer(&mut body.b, &cb, gzipped));
    chunkedbuffer::put(cb);
    METRICS.scrape_response_size.update(body.b.len() as f64);

    let cfg = sw.config();
    let min = MIN_RESPONSE_SIZE_FOR_STREAM_PARSE.get().n;
    let stream = *STREAM_PARSE.get()
        || cfg.stream_parse
        || (min > 0 && cfg.can_switch_to_stream_parse_mode() && body.b.len() as i64 >= min);
    let res = match res {
        Ok(()) if stream => {
            sw.process_data_in_stream_mode(&mut state, scrape_timestamp, real_timestamp, &body.b, duration_seconds, sw)
        }
        res => {
            sw.process_data_one_shot(&mut state, scrape_timestamp, real_timestamp, &body.b, duration_seconds, res, sw)
        }
    };
    esm_util::leveledbytebufferpool::put(body);
    res
}

/// Registers the outcome of a scrape on the target status pages.
fn update_status(
    sw: &Arc<ScrapeWorker>,
    up: bool,
    scrape_time: i64,
    duration_seconds: f64,
    response_size: usize,
    samples: usize,
    err: Option<&anyhow::Error>,
) {
    let duration_msecs = (duration_seconds * 1000.0) as i64;
    let err = err.map(|e| format!("{e:#}"));
    tsm_global().update(sw, up, scrape_time, duration_msecs, response_size, samples, err);
}
