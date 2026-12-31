//! `streamaggr.go`: stream aggregation and deduplication before sending.
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use esm_protocol::prompb::TimeSeries;
use esm_runtime::flagutil::{ArrayBool, ArrayDuration, ArrayInt, ArrayString};
use esm_runtime::gofmt::Quoted;
use esm_runtime::metrics::{Counter, get_or_create_counter};
use esm_runtime::{errorf, fatalf, flag, infof, redact};
use esm_streamaggr::{Aggregators, Deduplicator, Options, PushFunc};
use esm_util::fasttime;
use parking_lot::RwLock;

use super::flags::REMOTE_WRITE_URLS;
use super::shown_remote_write_url;

flag!(STREAM_AGGR_GLOBAL_CONFIG: String, "streamAggr.config", String::new(),
    "Optional path to file with stream aggregation config. See https://docs.victoriametrics.com/victoriametrics/stream-aggregation/ . See also -streamAggr.keepInput, -streamAggr.dropInput and -streamAggr.dedupInterval");
flag!(STREAM_AGGR_GLOBAL_KEEP_INPUT: bool, "streamAggr.keepInput", false,
    "Whether to keep input samples that match any rule in -streamAggr.config. By default, matched raw samples are aggregated and dropped, while unmatched samples are written to the remote storage. See also -streamAggr.dropInput and https://docs.victoriametrics.com/victoriametrics/stream-aggregation/");
flag!(STREAM_AGGR_GLOBAL_DROP_INPUT: bool, "streamAggr.dropInput", false,
    "Whether to drop input samples that not matching any rule in -streamAggr.config. By default, only matched raw samples are dropped, while unmatched samples are written to the remote storage. See also -streamAggr.keepInput and https://docs.victoriametrics.com/victoriametrics/stream-aggregation/");
flag!(STREAM_AGGR_GLOBAL_DEDUP_INTERVAL: Duration, "streamAggr.dedupInterval", Duration::ZERO,
    "Input samples are de-duplicated with this interval on aggregator before optional aggregation with -streamAggr.config . See also -dedup.minScrapeInterval and https://docs.victoriametrics.com/victoriametrics/stream-aggregation/#deduplication");
flag!(STREAM_AGGR_GLOBAL_IGNORE_OLD_SAMPLES: bool, "streamAggr.ignoreOldSamples", false,
    "Whether to ignore input samples with old timestamps outside the current aggregation interval for aggregator. See https://docs.victoriametrics.com/victoriametrics/stream-aggregation/#ignoring-old-samples");
flag!(STREAM_AGGR_GLOBAL_IGNORE_FIRST_INTERVALS: i64, "streamAggr.ignoreFirstIntervals", 0,
    "Number of aggregation intervals to skip after the start for aggregator. Increase this value if you observe incorrect aggregation results after esmagent restarts. It could be caused by receiving unordered delayed data from clients pushing data into the esmagent. See https://docs.victoriametrics.com/victoriametrics/stream-aggregation/#ignore-aggregation-intervals-on-start");
flag!(STREAM_AGGR_GLOBAL_DROP_INPUT_LABELS: ArrayString, "streamAggr.dropInputLabels", ArrayString::default(),
    "An optional list of labels to drop from samples for aggregator before stream de-duplication and aggregation . See https://docs.victoriametrics.com/victoriametrics/stream-aggregation/#dropping-unneeded-labels");
flag!(STREAM_AGGR_GLOBAL_ENABLE_WINDOWS: bool, "streamAggr.enableWindows", false,
    "Enables aggregation within fixed windows for all global aggregators. This allows to get more precise results, but impacts resource usage as it requires twice more memory to store two states. See https://docs.victoriametrics.com/victoriametrics/stream-aggregation/#aggregation-windows.");
flag!(STREAM_AGGR_CONFIG: ArrayString, "remoteWrite.streamAggr.config", ArrayString::default(),
    "Optional path to file with stream aggregation config for the corresponding -remoteWrite.url. See https://docs.victoriametrics.com/victoriametrics/stream-aggregation/ . See also -remoteWrite.streamAggr.keepInput, -remoteWrite.streamAggr.dropInput and -remoteWrite.streamAggr.dedupInterval");
flag!(STREAM_AGGR_DROP_INPUT: ArrayBool, "remoteWrite.streamAggr.dropInput", ArrayBool::default(),
    "Whether to drop input samples that not matching any rule in the corresponding -remoteWrite.streamAggr.config. By default, only matched raw samples are dropped, while unmatched samples are written to the corresponding -remoteWrite.url . See also -remoteWrite.streamAggr.keepInput and https://docs.victoriametrics.com/victoriametrics/stream-aggregation/");
flag!(STREAM_AGGR_KEEP_INPUT: ArrayBool, "remoteWrite.streamAggr.keepInput", ArrayBool::default(),
    "Whether to keep input samples that match any rule in the corresponding -remoteWrite.streamAggr.config. By default, matched raw samples are aggregated and dropped, while unmatched samples are written to the corresponding -remoteWrite.url . See also -remoteWrite.streamAggr.dropInput and https://docs.victoriametrics.com/victoriametrics/stream-aggregation/");
flag!(STREAM_AGGR_DEDUP_INTERVAL: ArrayDuration, "remoteWrite.streamAggr.dedupInterval", ArrayDuration::new(Duration::ZERO),
    "Input samples are de-duplicated with this interval before optional aggregation with -remoteWrite.streamAggr.config at the corresponding -remoteWrite.url. See also -dedup.minScrapeInterval and https://docs.victoriametrics.com/victoriametrics/stream-aggregation/#deduplication");
flag!(STREAM_AGGR_IGNORE_OLD_SAMPLES: ArrayBool, "remoteWrite.streamAggr.ignoreOldSamples", ArrayBool::default(),
    "Whether to ignore input samples with old timestamps outside the current aggregation interval for the corresponding -remoteWrite.streamAggr.config at the corresponding -remoteWrite.url. See https://docs.victoriametrics.com/victoriametrics/stream-aggregation/#ignoring-old-samples");
flag!(STREAM_AGGR_IGNORE_FIRST_INTERVALS: ArrayInt, "remoteWrite.streamAggr.ignoreFirstIntervals", ArrayInt::new(0),
    "Number of aggregation intervals to skip after the start for the corresponding -remoteWrite.streamAggr.config at the corresponding -remoteWrite.url. Increase this value if you observe incorrect aggregation results after esmagent restarts. It could be caused by receiving buffered delayed data from clients pushing data into the esmagent. See https://docs.victoriametrics.com/victoriametrics/stream-aggregation/#ignore-aggregation-intervals-on-start");
flag!(STREAM_AGGR_DROP_INPUT_LABELS: ArrayString, "remoteWrite.streamAggr.dropInputLabels", ArrayString::default(),
    "An optional list of labels to drop from samples before stream de-duplication and aggregation with -remoteWrite.streamAggr.config and -remoteWrite.streamAggr.dedupInterval at the corresponding -remoteWrite.url. Multiple labels per remoteWrite.url must be delimited by '^^': -remoteWrite.streamAggr.dropInputLabels='replica^^az,replica'. See https://docs.victoriametrics.com/victoriametrics/stream-aggregation/#dropping-unneeded-labels");
flag!(STREAM_AGGR_ENABLE_WINDOWS: ArrayBool, "remoteWrite.streamAggr.enableWindows", ArrayBool::default(),
    "Enables aggregation within fixed windows for all remote write's aggregators. This allows to get more precise results, but impacts resource usage as it requires twice more memory to store two states. See https://docs.victoriametrics.com/victoriametrics/stream-aggregation/#aggregation-windows.");

/// What happens to the series passed to aggregators.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct InputPolicy {
    /// Keep the aggregated series.
    pub keep_input: bool,
    /// Drop the series which aren't aggregated.
    pub drop_input: bool,
}

/// Stream aggregation, either global or for one `-remoteWrite.url`.
#[derive(Default)]
pub(super) struct StreamAggr {
    aggregators: RwLock<Option<Arc<Aggregators>>>,
    policy: InputPolicy,
    /// The name of the flag with the path to the config.
    flag_name: &'static str,
}

fn config_metric(name: &str, path: &str) -> Arc<Counter> {
    get_or_create_counter(&format!("vmagent_streamaggr_config_{name}{{path={}}}", Quoted(path)))
}

fn set_reload_succeeded(path: &str) {
    config_metric("reload_successful", path).set(1);
    config_metric("reload_success_timestamp_seconds", path).set(fasttime::unix_timestamp());
}

impl StreamAggr {
    fn new(aggregators: Option<Aggregators>, policy: InputPolicy, flag_name: &'static str) -> Self {
        if let Some(sas) = &aggregators {
            set_reload_succeeded(&sas.file_path());
        }
        Self { aggregators: RwLock::new(aggregators.map(Arc::new)), policy, flag_name }
    }

    #[cfg(test)]
    pub(super) fn for_test(aggregators: Aggregators, policy: InputPolicy) -> Self {
        Self { aggregators: RwLock::new(Some(Arc::new(aggregators))), policy, flag_name: "" }
    }

    /// Aggregates `tss`, and removes the series which mustn't be sent as they are.
    pub fn push(&self, tss: &mut Vec<TimeSeries<'_, '_>>) {
        let Some(sas) = self.aggregators.read().clone().filter(|sas| sas.is_enabled()) else { return };
        let mut match_idxs = Vec::new();
        sas.push(tss, &mut match_idxs);
        let mut is_matched = match_idxs.iter().map(|&m| m == 1);
        let mut is_matched = move || is_matched.next().unwrap_or(false);
        match self.policy {
            InputPolicy { keep_input: false, drop_input: false } => tss.retain(|_| !is_matched()),
            InputPolicy { keep_input: false, drop_input: true } => tss.clear(),
            InputPolicy { keep_input: true, drop_input: false } => {}
            // Keep only the aggregated series.
            InputPolicy { keep_input: true, drop_input: true } => tss.retain(|_| is_matched()),
        }
    }

    pub fn reload(&self) {
        let Some(sas) = self.aggregators.read().clone() else { return };
        let path = sas.file_path();
        infof!("reloading stream aggregation configs pointed by -{}={}", self.flag_name, Quoted(&path));
        config_metric("reloads_total", &path).inc();
        match sas.reload() {
            Err(e) => {
                config_metric("reloads_errors_total", &path).inc();
                config_metric("reload_successful", &path).set(0);
                errorf!(
                    "cannot reload -{}={}; continue using the previously loaded config; error: {:#}",
                    self.flag_name,
                    Quoted(&path),
                    e
                );
                return;
            }
            Ok(Some(new)) => {
                *self.aggregators.write() = Some(Arc::new(new));
                sas.must_stop();
                infof!("successfully reloaded -{}={}", self.flag_name, Quoted(&path));
            }
            Ok(None) => infof!("-{}={} wasn't changed since the last reload", self.flag_name, Quoted(&path)),
        }
        set_reload_succeeded(&path);
    }

    pub fn must_stop(&self) {
        // The lock isn't held during the final flush, which may push series here.
        let sas = self.aggregators.write().take();
        if let Some(sas) = sas {
            sas.must_stop();
        }
    }
}

fn load_global(push_func: PushFunc) -> Result<Option<Aggregators>> {
    let path = STREAM_AGGR_GLOBAL_CONFIG.get();
    if path.is_empty() {
        return Ok(None);
    }
    let options = Options {
        dedup_interval: *STREAM_AGGR_GLOBAL_DEDUP_INTERVAL.get(),
        drop_input_labels: STREAM_AGGR_GLOBAL_DROP_INPUT_LABELS.get().to_vec(),
        ignore_old_samples: *STREAM_AGGR_GLOBAL_IGNORE_OLD_SAMPLES.get(),
        ignore_first_intervals: *STREAM_AGGR_GLOBAL_IGNORE_FIRST_INTERVALS.get(),
        keep_input: *STREAM_AGGR_GLOBAL_KEEP_INPUT.get(),
        enable_windows: *STREAM_AGGR_GLOBAL_ENABLE_WINDOWS.get(),
        ..Options::default()
    };
    let sas = esm_streamaggr::load_from_file(path, push_func, Some(options), "global")
        .with_context(|| format!("cannot load -streamAggr.config={}", Quoted(&redact::url(path))))?;
    Ok(Some(sas))
}

fn drop_input_labels(idx: usize) -> Vec<String> {
    let labels = STREAM_AGGR_DROP_INPUT_LABELS.get().get_optional_arg(idx);
    if labels.is_empty() { Vec::new() } else { labels.split("^^").map(str::to_owned).collect() }
}

fn load_per_url(idx: usize, push_func: PushFunc) -> Result<Option<Aggregators>> {
    let path = STREAM_AGGR_CONFIG.get().get_optional_arg(idx);
    if path.is_empty() {
        return Ok(None);
    }
    let options = Options {
        dedup_interval: STREAM_AGGR_DEDUP_INTERVAL.get().get_optional_arg(idx),
        drop_input_labels: drop_input_labels(idx),
        ignore_old_samples: STREAM_AGGR_IGNORE_OLD_SAMPLES.get().get_optional_arg(idx),
        ignore_first_intervals: STREAM_AGGR_IGNORE_FIRST_INTERVALS.get().get_optional_arg(idx),
        keep_input: STREAM_AGGR_KEEP_INPUT.get().get_optional_arg(idx),
        enable_windows: STREAM_AGGR_ENABLE_WINDOWS.get().get_optional_arg(idx),
        ..Options::default()
    };
    let sas = esm_streamaggr::load_from_file(path, push_func, Some(options), &shown_remote_write_url(idx))
        .with_context(|| format!("cannot load -remoteWrite.streamAggr.config={}", Quoted(&redact::url(path))))?;
    Ok(Some(sas))
}

/// Checks `-streamAggr.config` and `-remoteWrite.streamAggr.config`.
pub fn check_stream_aggr_configs() -> Result<()> {
    // Dropping the aggregators stops them.
    drop(load_global(Arc::new(|_| {}))?);
    let (configs, urls) = (STREAM_AGGR_CONFIG.get().len(), REMOTE_WRITE_URLS.get().len());
    if configs > urls {
        bail!(
            "too many -remoteWrite.streamAggr.config args: {configs}; it mustn't exceed the number of -remoteWrite.url args: {urls}"
        );
    }
    for idx in 0..configs {
        drop(load_per_url(idx, Arc::new(|_| {}))?);
    }
    Ok(())
}

/// The aggregation and deduplication set by the `-streamAggr.*` flags.
pub(super) fn new_global(push_func: PushFunc) -> (StreamAggr, Option<Deduplicator>) {
    let sas = load_global(Arc::clone(&push_func))
        .unwrap_or_else(|e| fatalf!("cannot initialize global stream aggregators: {:#}", e));
    let policy = InputPolicy {
        keep_input: *STREAM_AGGR_GLOBAL_KEEP_INPUT.get(),
        drop_input: *STREAM_AGGR_GLOBAL_DROP_INPUT.get(),
    };
    let interval = *STREAM_AGGR_GLOBAL_DEDUP_INTERVAL.get();
    let deduplicator = (!interval.is_zero()).then(|| {
        let drop_labels = STREAM_AGGR_GLOBAL_DROP_INPUT_LABELS.get().to_vec();
        Deduplicator::new(push_func, *STREAM_AGGR_GLOBAL_ENABLE_WINDOWS.get(), interval, drop_labels, "dedup-global")
    });
    (StreamAggr::new(sas, policy, "streamAggr.config"), deduplicator)
}

/// The aggregation and deduplication for the `-remoteWrite.url` at `idx`.
pub(super) fn new_per_url(idx: usize, push_func: PushFunc) -> (StreamAggr, Option<Deduplicator>) {
    let sas = load_per_url(idx, Arc::clone(&push_func))
        .unwrap_or_else(|e| fatalf!("cannot initialize stream aggregators: {:#}", e));
    let policy = InputPolicy {
        keep_input: STREAM_AGGR_KEEP_INPUT.get().get_optional_arg(idx),
        drop_input: STREAM_AGGR_DROP_INPUT.get().get_optional_arg(idx),
    };
    let interval = STREAM_AGGR_DEDUP_INTERVAL.get().get_optional_arg(idx);
    let deduplicator = (!interval.is_zero()).then(|| {
        let enable_windows = STREAM_AGGR_ENABLE_WINDOWS.get().get_optional_arg(idx);
        Deduplicator::new(push_func, enable_windows, interval, drop_input_labels(idx), &format!("dedup-{}", idx + 1))
    });
    (StreamAggr::new(sas, policy, "remoteWrite.streamAggr.config"), deduplicator)
}
