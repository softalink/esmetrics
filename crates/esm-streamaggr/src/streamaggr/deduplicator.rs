//! A standalone deduplicator of samples.
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use esm_protocol::prompb::{Label, Sample, TimeSeries};
use esm_runtime::metrics::{self, Set};
use esm_runtime::{clock, fatalf, panicf, warnf};
use parking_lot::{Mutex, RwLock};

use super::PushFunc;
use super::aggregator::{CurrentState, is_stale_tick};
use super::cleanup::{LC, check_labels_cleanup_window, start_labels_cleaner};
use super::dedup::DedupAggr;
use super::flush_lag::FlushLag;
use super::label_cache::BatchCompressor;
use super::push::{Rec, recycle, with_push_ctx};
use super::sched::{self, Stop, Ticker};

struct Inner {
    da: Arc<DedupAggr>,
    cs: RwLock<CurrentState>,
    enable_windows: bool,
    drop_labels: Vec<String>,
    interval: Duration,
    min_deadline: AtomicI64,
    stop: Stop,
    flush_lag: FlushLag,
}

/// Leaves one sample per series per interval. [`Deduplicator::must_stop`] (or drop) frees it.
pub struct Deduplicator {
    inner: Arc<Inner>,
    flusher: Mutex<Option<JoinHandle<()>>>,
    ms: Arc<Set>,
}

fn nanos(d: Duration) -> i64 {
    i64::try_from(d.as_nanos()).unwrap_or(i64::MAX)
}

impl Deduplicator {
    /// The deduplicated samples are passed to `push_func` once per `interval`, which must be
    /// positive. `drop_labels` are removed from samples before deduplication; `alias` is the `url`
    /// label of the metrics.
    pub fn new(
        push_func: PushFunc,
        enable_windows: bool,
        interval: Duration,
        drop_labels: Vec<String>,
        alias: &str,
    ) -> Self {
        // 3*interval is the worst case, since windows add extra lag.
        if let Err(e) = check_labels_cleanup_window(3 * interval, "3*dedupInterval") {
            fatalf!("{}", e);
        }
        if interval.is_zero() {
            panicf!("BUG: the deduplication interval must be positive");
        }
        let ms = Arc::new(Set::new());
        let start = clock::now_nanos();
        let cs = CurrentState { is_green: false, max_deadline: start.saturating_add(nanos(interval)) / 1_000_000 };
        let metric_labels = format!("name=\"dedup\",url={}", esm_runtime::gofmt::Quoted(alias));
        let inner = Arc::new(Inner {
            da: DedupAggr::new(&ms, &metric_labels),
            cs: RwLock::new(cs),
            enable_windows,
            drop_labels,
            interval,
            min_deadline: AtomicI64::new(if enable_windows { start / 1_000_000 } else { 0 }),
            stop: Stop::new(),
            flush_lag: FlushLag::default(),
        });
        metrics::register_set(&ms);
        start_labels_cleaner();
        let flusher = Arc::clone(&inner);
        let handle = sched::spawn("streamaggr-dedup", move || flusher.run(&push_func));
        let handle = handle.unwrap_or_else(|e| fatalf!("cannot start the deduplication flusher: {}", e));
        Self { inner, flusher: Mutex::new(Some(handle)), ms }
    }

    /// Stops the flushes. The samples of the current interval are dropped.
    pub fn must_stop(&self) {
        let Some(handle) = self.flusher.lock().take() else { return };
        metrics::unregister_set(&self.ms, true);
        self.inner.stop.stop();
        if handle.join().is_err() {
            panicf!("BUG: the deduplication flusher panicked");
        }
    }

    pub fn push(&self, tss: &[TimeSeries<'_, '_>]) {
        let d = &*self.inner;
        with_push_ctx(|ctx| {
            let cs = *d.cs.read();
            let now = clock::now_millis();
            let min_deadline = d.min_deadline.load(Ordering::Relaxed);
            let (mut max_lag, mut max_dropped_lag, mut has_accepted) = (0, 0, false);
            let mut labels: Vec<Label> = recycle(std::mem::take(&mut ctx.labels));
            let mut compressor = BatchCompressor::new();
            for ts in tss {
                labels.clear();
                labels.extend(
                    ts.labels
                        .iter()
                        .filter(|l| !d.drop_labels.iter().any(|n| n.as_bytes() == &*l.name))
                        .map(|l| Label::new(&l.name, &l.value)),
                );
                if labels.is_empty() {
                    continue;
                }
                labels.sort_by(|a, b| a.name.cmp(&b.name));
                let start = ctx.keys.len() as u32;
                compressor.compress(&mut ctx.keys, &labels);
                let end = ctx.keys.len() as u32;
                for &Sample { value, timestamp } in ts.samples {
                    let lag = now.wrapping_sub(timestamp);
                    if d.enable_windows && min_deadline > timestamp {
                        d.da.dropped_samples.inc();
                        max_dropped_lag = max_dropped_lag.max(lag);
                        continue;
                    }
                    max_lag = max_lag.max(lag);
                    has_accepted = true;
                    // The windows swap roles on every flush. If cs.is_green, green collects the
                    // current one and blue the next one, otherwise the reverse.
                    let in_current_window = timestamp <= cs.max_deadline;
                    let dst = if d.enable_windows && in_current_window == cs.is_green {
                        &mut ctx.green
                    } else {
                        &mut ctx.blue
                    };
                    dst.push(Rec { start, end, value, timestamp });
                }
            }
            drop(compressor);
            ctx.labels = recycle(labels);
            if d.enable_windows {
                // Before pushing: if this batch has the biggest lag since the last tick, a
                // concurrent flush then waits for the samples that follow.
                d.flush_lag.update(has_accepted, max_lag, max_dropped_lag);
            }
            if !ctx.blue.is_empty() {
                d.da.push_samples(&ctx.blue, &ctx.keys, false);
            }
            if !ctx.green.is_empty() {
                d.da.push_samples(&ctx.green, &ctx.keys, true);
            }
        });
    }

    /// Flushes now, as a tick does.
    #[cfg(test)]
    pub(super) fn flush(&self, push_func: &PushFunc) {
        self.inner.flush(push_func);
    }

    /// The numbers of skipped flushes and of dropped samples.
    #[doc(hidden)]
    pub fn test_counters(&self) -> (u64, u64) {
        (self.inner.da.flush_skipped.get(), self.inner.da.dropped_samples.get())
    }
}

impl Drop for Deduplicator {
    fn drop(&mut self) {
        self.must_stop();
    }
}

impl Inner {
    fn run(&self, push_func: &PushFunc) {
        let interval = nanos(self.interval);
        let mut ticker = Ticker::new(interval);
        while let Some(tick) = ticker.tick(&self.stop) {
            // Stale ticks are ignored: https://github.com/VictoriaMetrics/VictoriaMetrics/pull/11904
            if is_stale_tick(tick, self.cs.read().max_deadline, interval) {
                continue;
            }
            if self.enable_windows {
                self.stop.sleep(self.flush_lag.take_flush_delay(self.interval));
            }
            self.flush(push_func);
        }
    }

    fn flush(&self, push_func: &PushFunc) {
        let mut cs = *self.cs.read();
        self.min_deadline.store(cs.max_deadline, Ordering::Relaxed);
        let start = clock::monotonic_nanos();
        self.da.flush(&|recs, keys| push_deduplicated(push_func, recs, keys), cs.is_green);

        let duration = Duration::from_nanos((clock::monotonic_nanos() - start).max(0).unsigned_abs());
        self.da.flush_duration.update(duration.as_secs_f64());
        if duration > self.interval {
            self.da.flush_timeouts.inc();
            warnf!(
                "deduplication couldn't be finished in the configured dedupInterval={}; it took {:.3}s; possible solutions: increase dedupInterval; reduce samples' ingestion rate",
                esm_runtime::gofmt::format_duration(self.interval),
                duration.as_secs_f64()
            );
        }
        let interval = nanos(self.interval);
        let mut deadline = cs.max_deadline.saturating_mul(1_000_000).saturating_add(interval);
        // Skip the flush times passed during a slow flush; their samples go to the next one.
        while clock::now_nanos() > deadline {
            deadline += interval;
            self.da.flush_skipped.inc();
        }
        cs.max_deadline = deadline / 1_000_000;
        if self.enable_windows {
            cs.is_green = !cs.is_green;
        }
        *self.cs.write() = cs;
    }
}

fn push_deduplicated(push_func: &PushFunc, recs: &[Rec], keys: &[u8]) {
    let mut labels = Vec::new();
    let mut ends = Vec::with_capacity(recs.len());
    for rec in recs {
        LC.decompress(&mut labels, rec.key(keys));
        ends.push(labels.len());
    }
    let samples: Vec<Sample> = recs.iter().map(|r| Sample { value: r.value, timestamp: r.timestamp }).collect();
    let starts = std::iter::once(0).chain(ends.iter().copied());
    let tss: Vec<TimeSeries> = starts
        .zip(ends.iter().copied())
        .zip(samples.chunks(1))
        .map(|((start, end), samples)| TimeSeries { labels: &labels[start..end], samples })
        .collect();
    push_func(&tss);
}
