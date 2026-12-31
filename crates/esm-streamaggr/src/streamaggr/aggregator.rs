//! One aggregation rule: its setup and push.
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use esm_encoding::encoding::marshal_var_uint64;
use esm_protocol::prompb::{Label, TimeSeries};
use esm_protocol::promrelabel::{IfExpression, ParsedConfigs, parse_relabel_configs};
use esm_runtime::gofmt::Quoted;
use esm_runtime::metrics::{self, Counter, Histogram, Set, Summary};
use esm_runtime::{clock, fatalf, panicf};
use esm_util::fasttime;
use parking_lot::{Mutex, RwLock};

use super::PushFunc;
use super::cleanup::{check_labels_cleanup_window, start_labels_cleaner};
use super::config::{Config, Options};
use super::dedup::DedupAggr;
use super::duration::{duration_option, format_nanos, truncate};
use super::flush_lag::FlushLag;
use super::flusher::Flusher;
use super::label_cache::BatchCompressor;
use super::outputs::AggrOutputs;
use super::push::{Rec, recycle, with_push_ctx};
use super::sched::{self, Stop};
use super::values::{CounterConfig, Output, RateConfig};

const SUPPORTED_OUTPUTS: &str = "[avg count_samples count_series histogram_bucket increase increase_prometheus last max min quantiles(phi1, ..., phiN) rate_avg rate_sum stddev stdvar sum_samples sum_samples_total total total_prometheus unique_samples]";

#[derive(Clone, Copy)]
pub(super) struct CurrentState {
    /// With windows, samples before `max_deadline` go to the green window if set.
    pub is_green: bool,
    /// The threshold between the windows, in milliseconds.
    pub max_deadline: i64,
}

/// A tick should fire at about `max_deadline`, while a stale one fires intervals earlier.
pub(super) fn is_stale_tick(tick_nanos: i64, max_deadline: i64, interval: i64) -> bool {
    tick_nanos.saturating_add(interval / 2) < max_deadline.saturating_mul(1_000_000)
}

pub(super) struct Inner {
    match_: Option<IfExpression>,
    drop_input_labels: Vec<String>,
    input_relabeling: ParsedConfigs,
    pub output_relabeling: Option<ParsedConfigs>,
    /// Durations are in nanoseconds.
    pub staleness_interval: i64,
    pub keep_metric_names: bool,
    ignore_old_samples: bool,
    pub enable_windows: bool,
    /// Sorted and without duplicates.
    by: Vec<String>,
    without: Vec<String>,
    pub interval: i64,
    /// Zero if deduplication is disabled.
    pub dedup_interval: i64,
    pub da: Option<Arc<DedupAggr>>,
    /// The state to be flushed next.
    pub cs: RwLock<CurrentState>,
    /// Older samples are ignored with `ignore_old_samples` or `enable_windows`.
    pub min_deadline: AtomicI64,
    pub outputs: AggrOutputs,
    pub flush_lag: FlushLag,
    /// Added to metric names: `:<interval>[_by_<by>][_without_<without>]_`.
    pub suffix: String,
    pub stop: Stop,

    pub flush_duration: Arc<Histogram>,
    samples_lag: Arc<Histogram>,
    ignored_old_samples_lag: Arc<Summary>,
    pub flush_timeouts: Arc<Counter>,
    pub flush_skipped: Arc<Counter>,
    ignored_old_samples: Arc<Counter>,
    ignored_nan_samples: Arc<Counter>,
    matched_samples: Arc<Counter>,
}

pub(super) struct Aggregator {
    inner: Arc<Inner>,
    /// The canonical form of the config, for detecting changes on reload.
    pub config_data: String,
    ms: Arc<Set>,
    flusher: Mutex<Option<JoinHandle<()>>>,
}

/// The durations of a config, in nanoseconds.
struct Intervals {
    interval: i64,
    dedup: i64,
    staleness: i64,
    ignore_first_sample: i64,
}

fn parse_intervals(cfg: &Config, opts: &Options) -> Result<Intervals> {
    if cfg.interval.is_empty() {
        bail!("missing `interval` option");
    }
    let interval = duration_option("interval", &cfg.interval)?.unwrap_or_default();
    if interval < 1_000_000_000 {
        bail!("aggregation interval cannot be smaller than 1s; got {}", format_nanos(interval));
    }

    let opts_dedup = i64::try_from(opts.dedup_interval.as_nanos()).unwrap_or(i64::MAX);
    let dedup = duration_option("dedup_interval", &cfg.dedup_interval)?.unwrap_or(opts_dedup);
    if dedup > interval {
        bail!("dedup_interval={} cannot exceed interval={}", format_nanos(dedup), format_nanos(interval));
    }
    if dedup > 0 && interval % dedup != 0 {
        bail!("interval={} must be a multiple of dedup_interval={}", format_nanos(interval), format_nanos(dedup));
    }

    // By default equal to the interval, as the lookbehind window of queries:
    // https://github.com/VictoriaMetrics/VictoriaMetrics/issues/11102
    let staleness = duration_option("staleness_interval", &cfg.staleness_interval)?.unwrap_or(interval);
    if staleness < interval {
        bail!("staleness_interval={} cannot be smaller than interval={}", cfg.staleness_interval, cfg.interval);
    }
    // 3*interval is the worst case margin, since dedup_interval and enable_windows add lag.
    let min_window = staleness.saturating_add(interval.saturating_mul(3));
    check_labels_cleanup_window(Duration::from_nanos(min_window.unsigned_abs()), "staleness_interval+3*interval")?;

    // By default equal to the staleness interval:
    // https://github.com/VictoriaMetrics/VictoriaMetrics/issues/7116
    let ignore_first_sample =
        duration_option("ignore_first_sample_interval", &cfg.ignore_first_sample_interval)?.unwrap_or(staleness);
    Ok(Intervals { interval, dedup: dedup.max(0), staleness, ignore_first_sample })
}

fn sort_and_remove_duplicates(a: &[String]) -> Vec<String> {
    let mut a = a.to_vec();
    a.sort();
    a.dedup();
    a
}

fn go_list(a: &[String]) -> String {
    format!("[{}]", a.join(" "))
}

fn go_quoted_list(a: &[String]) -> String {
    let items: Vec<String> = a.iter().map(|s| Quoted(s).to_string()).collect();
    format!("[{}]", items.join(" "))
}

fn parse_quantiles(rest: &str, seen: &mut Vec<String>) -> Result<Output> {
    let Some(args) = rest.strip_suffix(')') else {
        bail!("missing closing brace for `quantiles()` output");
    };
    if args.is_empty() {
        bail!("`quantiles()` must contain at least one phi");
    }
    let mut phis = Vec::new();
    for arg in args.split(',') {
        let arg = arg.trim();
        let Ok(phi) = arg.parse::<f64>() else {
            let q = Quoted(arg);
            bail!("cannot parse phi={q} for quantiles({args}): strconv.ParseFloat: parsing {q}: invalid syntax");
        };
        // NaN passes, as in Go.
        if phi < 0.0 || phi > 1.0 {
            let phi = esm_runtime::gofmt::format_g(phi);
            bail!("phi inside quantiles({args}) must be in the range [0..1]; got {phi}");
        }
        phis.push(phi);
    }
    if seen.iter().any(|s| s == "quantiles") {
        bail!(
            "`outputs` list contains duplicated `quantiles()` function, please combine multiple phi* like `quantiles(0.5, 0.9)`"
        );
    }
    seen.push("quantiles".to_owned());
    Ok(Output::Quantiles(phis.into()))
}

fn new_output(
    ms: &Set,
    metric_labels: &str,
    output: &str,
    seen: &mut Vec<String>,
    ignore_first_sample_secs: u64,
) -> Result<Output> {
    if seen.iter().any(|s| s == output) {
        bail!("`outputs` list contains duplicate aggregation function: {output}");
    }
    seen.push(output.to_owned());
    if let Some(rest) = output.strip_prefix("quantiles(") {
        return parse_quantiles(rest, seen);
    }

    let counter = |name: &str, reason: &str| ms.new_counter(&format!("{name}{{{reason}{metric_labels}}}"));
    let resets = || counter("vm_streamaggr_counter_resets_total", "");
    let out_of_order = || counter("vm_streamaggr_counter_dropped_samples_total", "reason=\"out_of_order\",");
    let counter_config = |keep_first_sample| CounterConfig {
        keep_first_sample,
        ignore_first_sample_deadline: fasttime::unix_timestamp().saturating_add(ignore_first_sample_secs),
        resets: resets(),
        out_of_order: out_of_order(),
    };
    let rate_config = |is_avg| RateConfig { is_avg, resets: resets(), out_of_order: out_of_order() };
    Ok(match output {
        "avg" => Output::Avg,
        "count_samples" => Output::CountSamples,
        "count_series" => Output::CountSeries,
        "histogram_bucket" => Output::HistogramBucket,
        "increase" => Output::Increase(counter_config(true)),
        "increase_prometheus" => Output::Increase(counter_config(false)),
        "last" => Output::Last,
        "max" => Output::Max,
        "min" => Output::Min,
        "rate_avg" => Output::Rate(rate_config(true)),
        "rate_sum" => Output::Rate(rate_config(false)),
        "stddev" => Output::Stddev,
        "stdvar" => Output::Stdvar,
        "sum_samples" => Output::SumSamples,
        "sum_samples_total" => Output::SumSamplesTotal,
        "total" => Output::Total(counter_config(true)),
        "total_prometheus" => Output::Total(counter_config(false)),
        "unique_samples" => Output::UniqueSamples,
        _ => bail!(
            "unsupported output={}; supported values: {SUPPORTED_OUTPUTS}; see https://docs.victoriametrics.com/victoriametrics/stream-aggregation/",
            Quoted(output)
        ),
    })
}

fn check_keep_metric_names(cfg: &Config, opts: &Options) -> Result<()> {
    if opts.keep_input {
        bail!(
            "`-streamAggr.keepInput` and `keep_metric_names` options can't be enabled in the same time,as it may result in time series collision"
        );
    }
    if cfg.outputs.len() != 1 {
        bail!(
            "`outputs` list must contain only a single entry if `keep_metric_names` is set; got {}; see https://docs.victoriametrics.com/victoriametrics/stream-aggregation/#output-metric-names",
            go_quoted_list(&cfg.outputs)
        );
    }
    let o = &cfg.outputs[0];
    if o == "histogram_bucket" || (o.starts_with("quantiles(") && o.contains(',')) {
        bail!(
            "`keep_metric_names` cannot be applied to `outputs: {}`, since they can generate multiple time series; see https://docs.victoriametrics.com/victoriametrics/stream-aggregation/#output-metric-names",
            go_quoted_list(&cfg.outputs)
        );
    }
    Ok(())
}

/// The suffix of the output metric names.
fn metric_suffix(interval: &str, by: &[String], without: &[String]) -> String {
    let mut suffix = format!(":{interval}");
    for (kind, labels) in [("by", by), ("without", without)] {
        let labels: Vec<&str> = labels.iter().map(String::as_str).filter(|l| *l != "__name__").collect();
        if !labels.is_empty() {
            suffix.push_str(&format!("_{kind}_{}", labels.join("_")));
        }
    }
    suffix.push('_');
    suffix
}

pub(super) fn new_aggregator(
    cfg: Option<&Config>,
    config_data: String,
    path: &str,
    push_func: PushFunc,
    opts: &Options,
    alias: &str,
    position: usize,
) -> Result<Arc<Aggregator>> {
    let Some(cfg) = cfg else { bail!("aggregation config must not be null") };
    let Intervals { interval, dedup: dedup_interval, staleness, ignore_first_sample } = parse_intervals(cfg, opts)?;

    let drop_input_labels = cfg.drop_input_labels.as_ref().unwrap_or(&opts.drop_input_labels).clone();
    let input_relabeling =
        parse_relabel_configs(&cfg.input_relabel_configs).context("cannot parse input_relabel_configs")?;
    let output_relabeling =
        parse_relabel_configs(&cfg.output_relabel_configs).context("cannot parse output_relabel_configs")?;

    let mut by = sort_and_remove_duplicates(&cfg.by);
    let without = sort_and_remove_duplicates(&cfg.without);
    if !by.is_empty() && !without.is_empty() {
        bail!(
            "`by: {}` and `without: {}` lists cannot be set simultaneously; see https://docs.victoriametrics.com/victoriametrics/stream-aggregation/",
            go_list(&by),
            go_list(&without)
        );
    }
    if !by.is_empty() && !by.iter().any(|l| l == "__name__") {
        by.insert(0, "__name__".to_owned());
    }

    let keep_metric_names = cfg.keep_metric_names.unwrap_or(opts.keep_metric_names);
    if keep_metric_names {
        check_keep_metric_names(cfg, opts)?;
    }
    let ignore_old_samples = cfg.ignore_old_samples.unwrap_or(opts.ignore_old_samples);
    let ignore_first_intervals = cfg.ignore_first_intervals.unwrap_or(opts.ignore_first_intervals);
    let enable_windows = cfg.enable_windows.unwrap_or(opts.enable_windows);
    let name = if cfg.name.is_empty() { "none" } else { &cfg.name };

    if cfg.outputs.is_empty() {
        bail!(
            "`outputs` list must contain at least a single entry from the list {SUPPORTED_OUTPUTS}; see https://docs.victoriametrics.com/victoriametrics/stream-aggregation/"
        );
    }
    let ms = Arc::new(Set::new());
    let common = format!("name={},path={},url={},position=\"{position}\"", Quoted(name), Quoted(path), Quoted(alias));
    let mut seen = Vec::new();
    let ignore_first_sample_secs = (ignore_first_sample / 1_000_000_000).max(0).unsigned_abs();
    let outputs = cfg
        .outputs
        .iter()
        .map(|o| {
            let labels = format!("output={},{common}", Quoted(o));
            new_output(&ms, &labels, o, &mut seen, ignore_first_sample_secs)
        })
        .collect::<Result<Vec<_>>>()?;
    let metric_labels = format!("outputs={},{common}", Quoted(&seen.join(",")));
    let counter = |name: &str, reason: &str| ms.new_counter(&format!("{name}{{{reason}{metric_labels}}}"));
    let output_samples = counter("vm_streamaggr_output_samples_total", "");
    let use_input_key = dedup_interval == 0;
    let outputs = AggrOutputs::new(outputs, enable_windows && use_input_key, use_input_key, output_samples);

    let align = !cfg.no_align_flush_to_interval.unwrap_or(opts.no_align_flush_to_interval);
    let skip_flush_on_shutdown = !cfg.flush_on_shutdown.unwrap_or(opts.flush_on_shutdown);

    let start = clock::now_nanos();
    let (mut min_time, mut dedup_start) = (start, start);
    if align {
        min_time = truncate(start, interval);
        if dedup_interval > 0 {
            dedup_start = truncate(start, dedup_interval);
        }
    }
    let incomplete_first_interval = start != min_time;
    let max_deadline =
        if dedup_interval > 0 { dedup_start.saturating_add(dedup_interval) } else { min_time.saturating_add(interval) }
            / 1_000_000;

    let inner = Arc::new(Inner {
        match_: cfg.match_.clone(),
        drop_input_labels,
        input_relabeling,
        output_relabeling: (!output_relabeling.is_empty()).then_some(output_relabeling),
        staleness_interval: staleness,
        keep_metric_names,
        ignore_old_samples,
        enable_windows,
        suffix: metric_suffix(&cfg.interval, &by, &without),
        by,
        without,
        interval,
        dedup_interval,
        da: (dedup_interval > 0).then(|| DedupAggr::new(&ms, &metric_labels)),
        cs: RwLock::new(CurrentState { is_green: false, max_deadline }),
        min_deadline: AtomicI64::new(min_time / 1_000_000),
        outputs,
        flush_lag: FlushLag::default(),
        stop: Stop::new(),
        flush_duration: ms.new_histogram(&format!("vm_streamaggr_flush_duration_seconds{{{metric_labels}}}")),
        samples_lag: ms.new_histogram(&format!("vm_streamaggr_samples_lag_seconds{{{metric_labels}}}")),
        ignored_old_samples_lag: ms
            .new_summary(&format!("vm_streamaggr_ignored_samples_lag_seconds{{reason=\"too_old\",{metric_labels}}}")),
        matched_samples: counter("vm_streamaggr_matched_samples_total", ""),
        flush_timeouts: counter("vm_streamaggr_flush_timeouts_total", ""),
        flush_skipped: counter("vm_streamaggr_flush_skipped_total", ""),
        ignored_nan_samples: counter("vm_streamaggr_ignored_samples_total", "reason=\"nan\","),
        ignored_old_samples: counter("vm_streamaggr_ignored_samples_total", "reason=\"too_old\","),
    });
    metrics::register_set(&ms);
    start_labels_cleaner();

    let flusher = Flusher {
        a: Arc::clone(&inner),
        push_func,
        align,
        drop_incomplete_first_interval: incomplete_first_interval
            && (skip_flush_on_shutdown || ignore_first_intervals > 0),
        skip_flush_on_shutdown,
        ignore_first_intervals,
    };
    let handle = sched::spawn("streamaggr-flush", move || flusher.run());
    let handle = handle.unwrap_or_else(|e| fatalf!("cannot start the stream aggregation flusher: {}", e));
    Ok(Arc::new(Aggregator { inner, config_data, ms, flusher: Mutex::new(Some(handle)) }))
}

impl Aggregator {
    /// Stops the flusher. Nothing is pushed by the aggregator after this call.
    pub fn must_stop(&self) {
        let Some(handle) = self.flusher.lock().take() else { return };
        metrics::unregister_set(&self.ms, true);
        self.inner.stop.stop();
        if handle.join().is_err() {
            panicf!("BUG: the stream aggregation flusher panicked");
        }
    }

    #[cfg(test)]
    pub fn is_stopped(&self) -> bool {
        self.inner.stop.is_stopped()
    }

    pub fn test_counters(&self) -> (u64, u64) {
        let a = &self.inner;
        let dedup_skipped = a.da.as_ref().map_or(0, |da| da.flush_skipped.get());
        (a.flush_skipped.get() + dedup_skipped, a.ignored_old_samples.get())
    }

    pub fn push(&self, tss: &[TimeSeries<'_, '_>], match_idxs: &mut [u32]) {
        self.inner.push(tss, match_idxs);
    }
}

impl Inner {
    fn push(&self, tss: &[TimeSeries<'_, '_>], match_idxs: &mut [u32]) {
        with_push_ctx(|ctx| {
            let now = clock::now_nanos();
            let now_msec = now / 1_000_000;
            let delete_deadline = now.saturating_add(self.staleness_interval) / 1_000_000;
            let min_deadline = self.min_deadline.load(Ordering::Relaxed);
            let cs = *self.cs.read();
            let check_old = self.ignore_old_samples || self.enable_windows;
            let (mut max_lag, mut max_dropped_lag, mut has_accepted) = (0, 0, false);

            let mut labels: Vec<Label> = recycle(std::mem::take(&mut ctx.labels));
            let mut input: Vec<Label> = recycle(std::mem::take(&mut ctx.input_labels));
            let mut output: Vec<Label> = recycle(std::mem::take(&mut ctx.output_labels));
            let mut compressor = BatchCompressor::new();
            for (ts, matched) in tss.iter().zip(match_idxs) {
                if self.match_.as_ref().is_some_and(|m| !m.matches(ts.labels)) {
                    continue;
                }
                *matched = 1;

                labels.clear();
                labels.extend(
                    ts.labels
                        .iter()
                        .filter(|l| !self.drop_input_labels.iter().any(|n| n.as_bytes() == &*l.name))
                        .map(|l| Label::new(&l.name, &l.value)),
                );
                self.input_relabeling.apply(&mut labels, 0);
                if labels.is_empty() {
                    // Deleted by the relabeling.
                    continue;
                }
                labels.sort_by(|a, b| a.name.cmp(&b.name));

                // The key is the length of the compressed output labels, then they, then the
                // compressed input labels.
                input.clear();
                output.clear();
                if self.by.is_empty() && self.without.is_empty() {
                    output.append(&mut labels);
                } else {
                    let (list, listed_are_input) =
                        if self.without.is_empty() { (&self.by, false) } else { (&self.without, true) };
                    for label in labels.drain(..) {
                        let listed = list.iter().any(|n| n.as_bytes() == &*label.name);
                        if listed == listed_are_input { &mut input } else { &mut output }.push(label);
                    }
                }
                ctx.tmp.clear();
                compressor.compress(&mut ctx.tmp, &output);
                let start = ctx.keys.len() as u32;
                marshal_var_uint64(&mut ctx.keys, ctx.tmp.len() as u64);
                ctx.keys.extend_from_slice(&ctx.tmp);
                compressor.compress(&mut ctx.keys, &input);
                let end = ctx.keys.len() as u32;

                for s in ts.samples {
                    if s.value.is_nan() {
                        self.ignored_nan_samples.inc();
                        continue;
                    }
                    let lag = now_msec.wrapping_sub(s.timestamp);
                    if check_old && s.timestamp < min_deadline {
                        self.ignored_old_samples.inc();
                        max_dropped_lag = max_dropped_lag.max(lag);
                        continue;
                    }
                    max_lag = max_lag.max(lag);
                    has_accepted = true;
                    // The windows swap roles on every flush. If cs.is_green, green collects the
                    // current one and blue the next one, otherwise the reverse.
                    let in_current_window = s.timestamp <= cs.max_deadline;
                    let dst = if self.enable_windows && in_current_window == cs.is_green {
                        &mut ctx.green
                    } else {
                        &mut ctx.blue
                    };
                    dst.push(Rec { start, end, value: s.value, timestamp: s.timestamp });
                }
            }
            drop(compressor);
            ctx.labels = recycle(labels);
            ctx.input_labels = recycle(input);
            ctx.output_labels = recycle(output);

            if self.enable_windows {
                // Before pushing: if this batch has the biggest lag since the last tick, a
                // concurrent flush then waits for the samples that follow.
                self.flush_lag.update(has_accepted, max_lag, max_dropped_lag);
            }
            // Only for accepted samples, otherwise a false 0s lag is reported.
            if has_accepted {
                self.samples_lag.update(max_lag as f64 / 1000.0);
            }
            if max_dropped_lag > 0 {
                self.ignored_old_samples_lag.update(max_dropped_lag as f64 / 1000.0);
            }

            // The current window first, so state shared by the windows sees timestamps in order.
            let mut windows = [(&ctx.blue, false), (&ctx.green, true)];
            if cs.is_green {
                windows.reverse();
            }
            for (recs, is_green) in windows {
                if recs.is_empty() {
                    continue;
                }
                self.matched_samples.add(recs.len() as u64);
                match &self.da {
                    Some(da) => da.push_samples(recs, &ctx.keys, is_green),
                    None => self.outputs.push_samples(recs, &ctx.keys, delete_deadline, is_green),
                }
            }
        });
    }
}
