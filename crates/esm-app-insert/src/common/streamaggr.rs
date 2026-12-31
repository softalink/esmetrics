//! `streamaggr.go`: stream aggregation and deduplication of the ingested samples.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{Context, Result};
use crossbeam_channel::Sender;
use esm_app_storage::Sample;
use esm_protocol::prompb;
use esm_runtime::flagutil::ArrayString;
use esm_runtime::gofmt::Quoted;
use esm_runtime::metrics::{Counter, get_or_create_counter, get_or_create_gauge};
use esm_runtime::ratelimiter::RateLimiter;
use esm_runtime::{errorf, fatalf, flag, infof, procutil, redact};
use esm_storage::storage::metric_name::marshal_metric_name_raw;
use esm_storage::tenant::Tenant;
use esm_streamaggr::{Aggregators, Deduplicator, Options, PushFunc};
use esm_util::fasttime;
use parking_lot::{Mutex, RwLock};

use super::Writer;
use super::writer::{Buffer, MAX_MARSHALED_LEN, warn_unmarshalable};

flag!(CONFIG: String, "streamAggr.config", String::new(),
    "Optional path to file with stream aggregation config. \
     See https://docs.victoriametrics.com/victoriametrics/stream-aggregation/ . \
     See also -streamAggr.keepInput, -streamAggr.dropInput and -streamAggr.dedupInterval");
flag!(KEEP_INPUT: bool, "streamAggr.keepInput", false,
    "Whether to keep input samples that match any rule in -streamAggr.config. \
     By default, matched raw samples are aggregated and dropped, while unmatched samples are written to the remote storage. \
     See also -streamAggr.dropInput and https://docs.victoriametrics.com/victoriametrics/stream-aggregation/");
flag!(DROP_INPUT: bool, "streamAggr.dropInput", false,
    "Whether to drop input samples that not matching any rule in -streamAggr.config. \
     By default, only matched raw samples are dropped, while unmatched samples are written to the remote storage.\
     See also -streamAggr.keepInput and https://docs.victoriametrics.com/victoriametrics/stream-aggregation/");
flag!(DEDUP_INTERVAL: Duration, "streamAggr.dedupInterval", Duration::ZERO,
    "Input samples are de-duplicated with this interval before optional aggregation with -streamAggr.config . \
     See also -streamAggr.dropInputLabels and -dedup.minScrapeInterval and https://docs.victoriametrics.com/victoriametrics/stream-aggregation/#deduplication");
flag!(DROP_INPUT_LABELS: ArrayString, "streamAggr.dropInputLabels", ArrayString::default(),
    "An optional list of labels to drop from samples \
     before stream de-duplication and aggregation . See https://docs.victoriametrics.com/victoriametrics/stream-aggregation/#dropping-unneeded-labels");
flag!(IGNORE_OLD_SAMPLES: bool, "streamAggr.ignoreOldSamples", false,
    "Whether to ignore input samples with old timestamps outside the current aggregation interval. \
     See https://docs.victoriametrics.com/victoriametrics/stream-aggregation/#ignoring-old-samples");
flag!(IGNORE_FIRST_INTERVALS: i64, "streamAggr.ignoreFirstIntervals", 0,
    "Number of aggregation intervals to skip after the start. Increase this value if you observe incorrect aggregation results after restarts. It could be caused by receiving unordered delayed data from clients pushing data into the database. \
     See https://docs.victoriametrics.com/victoriametrics/stream-aggregation/#ignore-aggregation-intervals-on-start");
flag!(ENABLE_WINDOWS: bool, "streamAggr.enableWindows", false,
    "Enables aggregation within fixed windows for all aggregators. \
     This allows to get more precise results, but impacts resource usage as it requires twice more memory to store two states. \
     See https://docs.victoriametrics.com/victoriametrics/stream-aggregation/#aggregation-windows.");

/// What the collected samples pass through before the storage.
#[derive(Clone)]
pub(super) enum StreamAggr {
    Aggregators(Arc<Aggregators>),
    Deduplicator(Arc<Deduplicator>),
}

struct State {
    active: StreamAggr,
}

static STATE: RwLock<Option<State>> = RwLock::new(None);
/// Lets the ingestion skip the lock when nothing is configured.
static ENABLED: AtomicBool = AtomicBool::new(false);
static RELOADER: Mutex<Option<(Sender<()>, JoinHandle<()>)>> = Mutex::new(None);

fn set_state(active: Option<StreamAggr>) -> Option<StreamAggr> {
    let enabled = match &active {
        Some(StreamAggr::Aggregators(a)) => a.is_enabled(),
        Some(StreamAggr::Deduplicator(_)) => true,
        None => false,
    };
    let old = std::mem::replace(&mut *STATE.write(), active.map(|active| State { active }));
    ENABLED.store(enabled, Ordering::Release);
    old.map(|s| s.active)
}

pub(super) fn current() -> Option<StreamAggr> {
    if !ENABLED.load(Ordering::Acquire) {
        return None;
    }
    STATE.read().as_ref().map(|s| s.active.clone())
}

/// The stages between the collected samples and the storage.
pub(super) struct Pipeline {
    pub stream_aggr: Option<StreamAggr>,
    pub limiter: Option<Arc<RateLimiter>>,
}

impl Pipeline {
    /// Aggregates the rows of `buf`, removes the consumed ones and waits for the rate limit.
    pub(super) fn apply(&self, buf: &mut Buffer) {
        if let Some(sa) = &self.stream_aggr {
            let match_idxs = push(sa, buf);
            if !*KEEP_INPUT.get() {
                // Remove aggregated rows.
                if *DROP_INPUT.get() {
                    buf.rows.clear();
                } else {
                    let mut matched = match_idxs.iter();
                    buf.rows.retain(|_| matched.next() != Some(&1));
                }
            }
        }
        if let Some(limiter) = &self.limiter {
            limiter.register(buf.rows.len() as i64);
        }
    }
}

/// Splits the marshaled labels into (name, value) pairs.
fn raw_labels(mut src: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    fn item<'a>(src: &mut &'a [u8]) -> Option<&'a [u8]> {
        let (len, tail) = src.split_first_chunk::<2>()?;
        let n = usize::from(u16::from_be_bytes(*len));
        let (item, tail) = tail.split_at_checked(n)?;
        *src = tail;
        Some(item)
    }
    std::iter::from_fn(move || Some((item(&mut src)?, item(&mut src)?)))
}

/// Pushes every row of `buf` as a series of one sample; returns which of them matched.
fn push(sa: &StreamAggr, buf: &Buffer) -> Vec<u32> {
    let mut labels = Vec::new();
    let mut ends = Vec::with_capacity(buf.rows.len());
    for row in &buf.rows {
        let mut group = buf.group(row);
        if group.is_empty() {
            group = raw_labels(buf.labels(row)).filter(|(k, _)| k.is_empty()).last().map_or(group, |(_, v)| v);
        }
        labels.push(prompb::Label::new("__name__", group));
        let tags = raw_labels(buf.labels(row)).filter(|(k, _)| !k.is_empty());
        labels.extend(tags.map(|(k, v)| prompb::Label::new(k, v)));
        ends.push(labels.len());
    }
    let samples: Vec<prompb::Sample> =
        buf.rows.iter().map(|r| prompb::Sample { value: r.value, timestamp: r.timestamp }).collect();
    let mut start = 0;
    let tss: Vec<prompb::TimeSeries<'_, '_>> = ends
        .iter()
        .zip(&samples)
        .map(|(&end, sample)| {
            let ts = prompb::TimeSeries { labels: &labels[start..end], samples: std::slice::from_ref(sample) };
            start = end;
            ts
        })
        .collect();
    let mut match_idxs = Vec::new();
    match sa {
        StreamAggr::Aggregators(a) => a.push(&tss, &mut match_idxs),
        StreamAggr::Deduplicator(d) => {
            match_idxs.resize(tss.len(), 1);
            d.push(&tss);
        }
    }
    match_idxs
}

/// Writes the output of the aggregation to the storage.
fn push_aggregate_series(tss: &[prompb::TimeSeries<'_, '_>]) {
    let current_timestamp = fasttime::unix_timestamp() as i64 * 1000;
    let vms = esm_app_storage::storage();
    let mut writer = Writer::unfiltered(&vms);
    let mut name = Vec::new();
    for ts in tss {
        let Some(sample) = ts.samples.first() else { continue };
        if ts.labels.iter().any(|l| l.name.len() > MAX_MARSHALED_LEN || l.value.len() > MAX_MARSHALED_LEN) {
            warn_unmarshalable();
            continue;
        }
        let is_name = |l: &prompb::Label<'_>| l.name.is_empty() || l.name.as_ref() == b"__name__";
        let group_at = ts.labels.iter().rposition(|l| is_name(l) && !l.value.is_empty());
        let rest = ts.labels.iter().enumerate().filter(|(i, _)| Some(*i) != group_at);
        name.clear();
        marshal_metric_name_raw(&mut name, Tenant {}, rest.map(|(_, l)| (l.name.as_ref(), l.value.as_ref())));
        let metric_group = group_at.map_or(&[][..], |i| ts.labels[i].value.as_ref());
        let sample = Sample { metric_group, timestamp: current_timestamp, value: sample.value };
        if let Err(e) = writer.write(&name, &[sample]) {
            errorf!("cannot store aggregate series: {:#}", e);
            // The remaining samples would likely fail in the same way.
            return;
        }
    }
    if let Err(e) = writer.finish() {
        errorf!("cannot flush aggregate series: {:#}", e);
    }
}

fn options() -> Options {
    Options {
        dedup_interval: *DEDUP_INTERVAL.get(),
        drop_input_labels: DROP_INPUT_LABELS.get().iter().cloned().collect(),
        ignore_old_samples: *IGNORE_OLD_SAMPLES.get(),
        ignore_first_intervals: *IGNORE_FIRST_INTERVALS.get(),
        enable_windows: *ENABLE_WINDOWS.get(),
        ..Options::default()
    }
}

/// The config path as shown in messages, without credentials.
fn shown_path() -> String {
    redact::url(CONFIG.get()).into_owned()
}

fn load(push_func: PushFunc) -> Result<Aggregators> {
    esm_streamaggr::load_from_file(CONFIG.get(), push_func, Some(options()), "global")
}

/// Checks the config at `-streamAggr.config`.
pub fn check_stream_aggr_config() -> Result<()> {
    if CONFIG.get().is_empty() {
        return Ok(());
    }
    let sas = load(Arc::new(|_| {}))
        .with_context(|| format!("error when loading -streamAggr.config={}", Quoted(&shown_path())))?;
    sas.must_stop();
    Ok(())
}

struct ReloadMetrics {
    reloads: Arc<Counter>,
    errors: Arc<Counter>,
    success: Arc<AtomicBool>,
    timestamp: Arc<Counter>,
}

/// Registers the gauge of the last reload and returns the value behind it.
fn success_gauge() -> Arc<AtomicBool> {
    let success = Arc::new(AtomicBool::new(false));
    let value = Arc::clone(&success);
    get_or_create_gauge("vminsert_streamagg_config_last_reload_successful", move || {
        f64::from(u8::from(value.load(Ordering::Relaxed)))
    });
    success
}

impl ReloadMetrics {
    fn succeeded(&self) {
        self.success.store(true, Ordering::Relaxed);
        self.timestamp.set(fasttime::unix_timestamp());
    }
}

/// Starts stream aggregation and deduplication as configured by the `-streamAggr.*` flags.
pub fn init_stream_aggr() {
    if CONFIG.get().is_empty() {
        let interval = *DEDUP_INTERVAL.get();
        if !interval.is_zero() {
            let labels = DROP_INPUT_LABELS.get().iter().cloned().collect();
            let d =
                Deduplicator::new(Arc::new(push_aggregate_series), *ENABLE_WINDOWS.get(), interval, labels, "global");
            set_state(Some(StreamAggr::Deduplicator(Arc::new(d))));
        }
        return;
    }
    let metrics = ReloadMetrics {
        reloads: get_or_create_counter("vminsert_streamagg_config_reloads_total"),
        errors: get_or_create_counter("vminsert_streamagg_config_reloads_errors_total"),
        success: success_gauge(),
        timestamp: get_or_create_counter("vminsert_streamagg_config_last_reload_success_timestamp_seconds"),
    };
    let sighup = procutil::new_sighup_chan();
    let sas = match load(Arc::new(push_aggregate_series)) {
        Ok(sas) => Arc::new(sas),
        Err(e) => fatalf!("cannot load -streamAggr.config={}: {:#}", Quoted(&shown_path()), e),
    };
    set_state(Some(StreamAggr::Aggregators(sas)));
    metrics.succeeded();

    let (stop_tx, stop_rx) = crossbeam_channel::bounded::<()>(0);
    let reloader = std::thread::Builder::new().name("streamaggr-reload".to_owned()).spawn(move || {
        loop {
            crossbeam_channel::select! {
                recv(sighup) -> signal => if signal.is_err() { return },
                recv(stop_rx) -> _ => return,
            }
            reload(&metrics);
        }
    });
    match reloader {
        Ok(handle) => *RELOADER.lock() = Some((stop_tx, handle)),
        Err(e) => fatalf!("cannot start the reloader of -streamAggr.config: {}", e),
    }
}

fn reload(metrics: &ReloadMetrics) {
    let path = shown_path();
    infof!("reloading -streamAggr.config={}", Quoted(&path));
    metrics.reloads.inc();
    let Some(StreamAggr::Aggregators(old)) = STATE.read().as_ref().map(|s| s.active.clone()) else { return };
    match old.reload() {
        Err(e) => {
            metrics.success.store(false, Ordering::Relaxed);
            metrics.errors.inc();
            errorf!(
                "cannot reload -streamAggr.config={}: use the previously loaded config; error: {:#}",
                Quoted(&path),
                e
            );
            return;
        }
        Ok(Some(new)) => {
            set_state(Some(StreamAggr::Aggregators(Arc::new(new))));
            old.must_stop();
            infof!("successfully reloaded stream aggregation config at -streamAggr.config={}", Quoted(&path));
        }
        Ok(None) => infof!("nothing changed in -streamAggr.config={}", Quoted(&path)),
    }
    metrics.succeeded();
}

/// Stops stream aggregation, flushing its state.
pub fn must_stop_stream_aggr() {
    if let Some((stop, reloader)) = RELOADER.lock().take() {
        drop(stop);
        let _ = reloader.join();
    }
    match set_state(None) {
        Some(StreamAggr::Aggregators(a)) => a.must_stop(),
        Some(StreamAggr::Deduplicator(d)) => d.must_stop(),
        None => {}
    }
}
