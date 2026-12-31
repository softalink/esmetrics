//! The aggregation functions. A [`Value`] is the state of one output series in one window,
//! [`Shared`] is the part kept between the flushes and shared by the windows.
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use esm_runtime::metrics::{Counter, Fast, Histogram};
use esm_util::fasttime;
use xxhash_rust::xxh64::xxh64;

use super::flush::FlushCtx;
use super::push::Rec;

/// The config of `total*` and `increase*`.
pub(super) struct CounterConfig {
    /// Whether to take into account the first sample of a new series.
    pub keep_first_sample: bool,
    /// The first samples are ignored until this unix time in seconds even with
    /// `keep_first_sample`, since at startup new series can't be told from existing ones.
    pub ignore_first_sample_deadline: u64,
    pub resets: Arc<Counter>,
    pub out_of_order: Arc<Counter>,
}

/// The config of `rate_avg` and `rate_sum`.
pub(super) struct RateConfig {
    pub is_avg: bool,
    pub resets: Arc<Counter>,
    pub out_of_order: Arc<Counter>,
}

/// One entry of `outputs`.
pub(super) enum Output {
    Avg,
    CountSamples,
    CountSeries,
    HistogramBucket,
    Increase(CounterConfig),
    Last,
    Max,
    Min,
    Quantiles(Box<[f64]>),
    Rate(RateConfig),
    Stddev,
    Stdvar,
    SumSamples,
    SumSamplesTotal,
    Total(CounterConfig),
    UniqueSamples,
}

pub(super) enum Value {
    Avg {
        sum: f64,
        count: f64,
    },
    CountSamples(u64),
    /// Hashes of the input keys, to save memory at the cost of possible collisions.
    CountSeries(HashSet<u64>),
    HistogramBucket(Box<Histogram>),
    /// `None` until a sample is pushed.
    Increase(Option<f64>),
    Last {
        value: f64,
        timestamp: i64,
    },
    Max(Option<f64>),
    Min(Option<f64>),
    Quantiles(Option<Box<Fast>>),
    Rate,
    Std {
        count: f64,
        avg: f64,
        q: f64,
    },
    SumSamples(f64),
    Total(f64),
    /// The bits of the values, with `-0` normalized.
    UniqueSamples(HashSet<u64>),
}

#[derive(Clone, Copy)]
pub(super) struct LastValue {
    value: f64,
    timestamp: i64,
    delete_deadline: i64,
}

#[derive(Clone, Copy, Default)]
pub(super) struct RateWindow {
    /// The increase of the series during the window.
    increase: f64,
    timestamp: i64,
}

pub(super) struct RateSeries {
    value: f64,
    /// Shared between the windows to detect out of order samples.
    timestamp: i64,
    delete_deadline: i64,
    /// The timestamp of the last sample of the previous interval.
    prev_timestamp: i64,
    windows: [RateWindow; 2],
}

type SeriesMap<T> = HashMap<Box<[u8]>, T>;

pub(super) enum Shared {
    None,
    Histogram(Box<Histogram>),
    Increase(SeriesMap<LastValue>),
    Rate(SeriesMap<RateSeries>),
    Sum(f64),
    Total { last_values: SeriesMap<LastValue>, total: f64 },
}

/// Above this a float64 loses integer precision, so totals are reset.
const MAX_TOTAL: f64 = (1u64 << 53) as f64;

impl Output {
    pub fn new_value(&self) -> Value {
        match self {
            Self::Avg => Value::Avg { sum: 0.0, count: 0.0 },
            Self::CountSamples => Value::CountSamples(0),
            Self::CountSeries => Value::CountSeries(HashSet::new()),
            Self::HistogramBucket => Value::HistogramBucket(Box::default()),
            Self::Increase(_) => Value::Increase(None),
            Self::Last => Value::Last { value: 0.0, timestamp: 0 },
            Self::Max => Value::Max(None),
            Self::Min => Value::Min(None),
            Self::Quantiles(_) => Value::Quantiles(None),
            Self::Rate(_) => Value::Rate,
            Self::Stddev | Self::Stdvar => Value::Std { count: 0.0, avg: 0.0, q: 0.0 },
            Self::SumSamples | Self::SumSamplesTotal => Value::SumSamples(0.0),
            Self::Total(_) => Value::Total(0.0),
            Self::UniqueSamples => Value::UniqueSamples(HashSet::new()),
        }
    }

    pub fn new_shared(&self) -> Shared {
        match self {
            Self::HistogramBucket => Shared::Histogram(Box::default()),
            Self::Increase(_) => Shared::Increase(HashMap::new()),
            Self::Rate(_) => Shared::Rate(HashMap::new()),
            Self::SumSamples | Self::SumSamplesTotal => Shared::Sum(0.0),
            Self::Total(_) => Shared::Total { last_values: HashMap::new(), total: 0.0 },
            _ => Shared::None,
        }
    }
}

/// Adds the increase of the counter `key` since its previous sample to `total`.
fn push_counter(
    last_values: &mut SeriesMap<LastValue>,
    cfg: &CounterConfig,
    total: &mut f64,
    rec: &Rec,
    key: &[u8],
    delete_deadline: i64,
) {
    let now = fasttime::unix_timestamp();
    let keep_first_sample = cfg.keep_first_sample && now >= cfg.ignore_first_sample_deadline;
    let new = LastValue { value: rec.value, timestamp: rec.timestamp, delete_deadline };
    let Some(lv) = last_values.get_mut(key) else {
        if keep_first_sample {
            *total += rec.value;
        }
        last_values.insert(key.into(), new);
        return;
    };
    if lv.delete_deadline < now as i64 * 1000 {
        // The last value is stale, so this is a new series.
        if keep_first_sample {
            *total += rec.value;
        }
    } else {
        if rec.timestamp < lv.timestamp || (rec.timestamp == lv.timestamp && rec.value < lv.value) {
            // An out of order sample or a duplicate with a lower value.
            cfg.out_of_order.inc();
            return;
        }
        if rec.value >= lv.value {
            *total += rec.value - lv.value;
        } else {
            // A counter reset.
            *total += rec.value;
            cfg.resets.inc();
        }
    }
    *lv = new;
}

fn push_rate(
    series: &mut SeriesMap<RateSeries>,
    cfg: &RateConfig,
    window: usize,
    rec: &Rec,
    key: &[u8],
    delete_deadline: i64,
) {
    let new = || {
        let mut s = RateSeries {
            value: rec.value,
            timestamp: rec.timestamp,
            delete_deadline,
            prev_timestamp: rec.timestamp,
            windows: Default::default(),
        };
        s.windows[window].timestamp = rec.timestamp;
        s
    };
    let Some(s) = series.get_mut(key) else {
        series.insert(key.into(), new());
        return;
    };
    if s.delete_deadline < fasttime::unix_timestamp() as i64 * 1000 {
        // The last value is stale, reset it.
        *s = new();
        return;
    }
    if rec.timestamp < s.timestamp || (rec.timestamp == s.timestamp && rec.value < s.value) {
        cfg.out_of_order.inc();
        return;
    }
    let state = &mut s.windows[window];
    if rec.value >= s.value {
        state.increase += rec.value - s.value;
    } else {
        state.increase += rec.value;
        cfg.resets.inc();
    }
    state.timestamp = rec.timestamp;
    s.value = rec.value;
    s.delete_deadline = delete_deadline;
    s.timestamp = rec.timestamp;
}

fn flush_rate(series: &mut SeriesMap<RateSeries>, cfg: &RateConfig, window: usize, ctx: &mut FlushCtx, key: &[u8]) {
    let mut rate = 0.0;
    let mut count = 0u64;
    series.retain(|_, s| {
        if ctx.flush_timestamp > s.delete_deadline {
            return false;
        }
        let state = &mut s.windows[window];
        if state.timestamp > 0 {
            let d = state.timestamp.wrapping_sub(s.prev_timestamp) as f64 / 1000.0;
            if d > 0.0 {
                rate += state.increase / d;
                count += 1;
            }
            // Keep prev_timestamp if the window got no samples, otherwise the next flush
            // would skip them: https://github.com/VictoriaMetrics/VictoriaMetrics/issues/9017
            s.prev_timestamp = state.timestamp;
            *state = RateWindow::default();
        }
        !ctx.is_last
    });
    if count == 0 {
        return;
    }
    if cfg.is_avg {
        rate /= count as f64;
    }
    ctx.append_series(key, if cfg.is_avg { "rate_avg" } else { "rate_sum" }, rate);
}

fn drop_stale(last_values: &mut SeriesMap<LastValue>, ctx: &FlushCtx) {
    last_values.retain(|_, lv| !ctx.is_last && ctx.flush_timestamp <= lv.delete_deadline);
}

impl Value {
    pub fn push(
        &mut self,
        shared: &mut Shared,
        output: &Output,
        window: usize,
        rec: &Rec,
        input_key: &[u8],
        delete_deadline: i64,
    ) {
        let v = rec.value;
        match (self, shared, output) {
            (Self::Avg { sum, count }, ..) => {
                *sum += v;
                *count += 1.0;
            }
            (Self::CountSamples(n), ..) => *n += 1,
            (Self::CountSeries(hashes), ..) => {
                hashes.insert(xxh64(input_key, 0));
            }
            (Self::HistogramBucket(h), ..) => h.update(v),
            (Self::Increase(total), Shared::Increase(last), Output::Increase(cfg)) => {
                push_counter(last, cfg, total.get_or_insert(0.0), rec, input_key, delete_deadline);
            }
            (Self::Last { value, timestamp }, ..) => {
                if rec.timestamp >= *timestamp {
                    *value = v;
                    *timestamp = rec.timestamp;
                }
            }
            (Self::Max(max), ..) => {
                if max.is_none_or(|m| v > m) {
                    *max = Some(v);
                }
            }
            (Self::Min(min), ..) => {
                if min.is_none_or(|m| v < m) {
                    *min = Some(v);
                }
            }
            (Self::Quantiles(h), ..) => h.get_or_insert_default().update(v),
            (Self::Rate, Shared::Rate(series), Output::Rate(cfg)) => {
                push_rate(series, cfg, window, rec, input_key, delete_deadline);
            }
            (Self::Std { count, avg, q }, ..) => {
                *count += 1.0;
                let new_avg = *avg + (v - *avg) / *count;
                *q += (v - *avg) * (v - new_avg);
                *avg = new_avg;
            }
            (Self::SumSamples(delta), ..) => *delta += v,
            (Self::Total(delta), Shared::Total { last_values, .. }, Output::Total(cfg)) => {
                push_counter(last_values, cfg, delta, rec, input_key, delete_deadline);
            }
            (Self::UniqueSamples(set), ..) => {
                set.insert(if v == 0.0 { 0 } else { v.to_bits() });
            }
            _ => unreachable!("BUG: the state doesn't match the output"),
        }
    }

    pub fn flush(&mut self, shared: &mut Shared, output: &Output, window: usize, ctx: &mut FlushCtx, key: &[u8]) {
        match (self, shared, output) {
            (Self::Avg { sum, count }, ..) => {
                if *count > 0.0 {
                    ctx.append_series(key, "avg", *sum / *count);
                    (*sum, *count) = (0.0, 0.0);
                }
            }
            (Self::CountSamples(n), ..) => {
                if *n > 0 {
                    ctx.append_series(key, "count_samples", *n as f64);
                    *n = 0;
                }
            }
            (Self::CountSeries(hashes), ..) => {
                if !hashes.is_empty() {
                    ctx.append_series(key, "count_series", hashes.len() as f64);
                    hashes.clear();
                }
            }
            (Self::HistogramBucket(h), Shared::Histogram(total), _) => {
                total.merge(h);
                h.reset();
                total.visit_non_zero_buckets(|vmrange, count| {
                    ctx.append_series_with_label(key, "histogram_bucket", count as f64, "vmrange", vmrange);
                });
            }
            (Self::Increase(total), Shared::Increase(last), Output::Increase(cfg)) => {
                drop_stale(last, ctx);
                if let Some(total) = total.take() {
                    let suffix = if cfg.keep_first_sample { "increase" } else { "increase_prometheus" };
                    ctx.append_series(key, suffix, total);
                }
            }
            (Self::Last { value, timestamp }, ..) => {
                if *timestamp > 0 {
                    ctx.append_series(key, "last", *value);
                    *timestamp = 0;
                }
            }
            (Self::Max(max), ..) => {
                if let Some(v) = max.take() {
                    ctx.append_series(key, "max", v);
                }
            }
            (Self::Min(min), ..) => {
                if let Some(v) = min.take() {
                    ctx.append_series(key, "min", v);
                }
            }
            (Self::Quantiles(h), _, Output::Quantiles(phis)) => {
                // The histogram is dropped, so a window without samples produces nothing.
                let Some(h) = h.take() else { return };
                for (quantile, phi) in h.quantiles(phis).into_iter().zip(phis) {
                    let phi = esm_runtime::gofmt::format_g(*phi);
                    ctx.append_series_with_label(key, "quantiles", quantile, "quantile", &phi);
                }
            }
            (Self::Rate, Shared::Rate(series), Output::Rate(cfg)) => flush_rate(series, cfg, window, ctx, key),
            (Self::Std { count, avg, q }, _, output) => {
                if *count > 0.0 {
                    let var = *q / *count;
                    match output {
                        Output::Stddev => ctx.append_series(key, "stddev", var.sqrt()),
                        _ => ctx.append_series(key, "stdvar", var),
                    }
                    (*count, *avg, *q) = (0.0, 0.0, 0.0);
                }
            }
            (Self::SumSamples(delta), Shared::Sum(total), output) => {
                let delta = std::mem::take(delta);
                if matches!(output, Output::SumSamples) {
                    ctx.append_series(key, "sum_samples", delta);
                    return;
                }
                let sum = *total + delta;
                *total = if sum.abs() >= MAX_TOTAL { 0.0 } else { sum };
                ctx.append_series(key, "sum_samples_total", sum);
            }
            (Self::Total(delta), Shared::Total { last_values, total }, Output::Total(cfg)) => {
                let sum = *total + std::mem::take(delta);
                drop_stale(last_values, ctx);
                *total = if sum.abs() >= MAX_TOTAL { 0.0 } else { sum };
                ctx.append_series(key, if cfg.keep_first_sample { "total" } else { "total_prometheus" }, sum);
            }
            (Self::UniqueSamples(set), ..) => {
                if !set.is_empty() {
                    ctx.append_series(key, "unique_samples", set.len() as f64);
                    set.clear();
                }
            }
            _ => unreachable!("BUG: the state doesn't match the output"),
        }
    }
}
