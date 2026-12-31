//! The flusher thread of an aggregator.
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use esm_runtime::{clock, warnf};

use super::PushFunc;
use super::aggregator::{CurrentState, Inner, is_stale_tick};
use super::duration::format_nanos;
use super::flush::FlushCtx;
use super::sched::{Ticker, monotonic_deadline};

impl Inner {
    fn dedup_flush(&self, dedup_time: i64, cs: &mut CurrentState) {
        let Some(da) = &self.da else { return };
        self.min_deadline.store(cs.max_deadline, Ordering::Relaxed);
        let start = clock::monotonic_nanos();
        let delete_deadline = dedup_time.saturating_add(self.staleness_interval) / 1_000_000;
        da.flush(&|recs, keys| self.outputs.push_samples(recs, keys, delete_deadline, false), cs.is_green);

        let d = clock::monotonic_nanos() - start;
        da.flush_duration.update(d as f64 / 1e9);
        if d > self.dedup_interval {
            da.flush_timeouts.inc();
            warnf!(
                "deduplication couldn't be finished in the configured dedup_interval={}; it took {:.3}s; possible solutions: increase dedup_interval; use match filter matching smaller number of series; reduce samples' ingestion rate to stream aggregation",
                format_nanos(self.dedup_interval),
                d as f64 / 1e9
            );
        }
        let mut next = dedup_time.saturating_add(self.dedup_interval);
        // Skip the flush times passed during a slow flush; their samples go to the next one.
        while clock::now_nanos() > next {
            next += self.dedup_interval;
            da.flush_skipped.inc();
        }
        cs.max_deadline = next / 1_000_000;
    }

    /// Flushes the state; without `push_func` it is just reset.
    fn flush(&self, push_func: Option<&PushFunc>, flush_time: i64, cs: CurrentState, is_last: bool) {
        let start = clock::monotonic_nanos();
        let mut ctx = FlushCtx::new(
            flush_time / 1_000_000,
            push_func,
            (!self.keep_metric_names).then_some(self.suffix.as_str()),
            self.output_relabeling.as_ref(),
            &self.outputs.output_samples,
        );
        ctx.is_last = is_last;
        if self.da.is_none() {
            self.min_deadline.store(cs.max_deadline, Ordering::Relaxed);
            ctx.is_green = cs.is_green;
        }
        self.outputs.flush_state(&mut ctx);
        ctx.flush_series();

        let d = clock::monotonic_nanos() - start;
        self.flush_duration.update(d as f64 / 1e9);
        if d > self.interval {
            self.flush_timeouts.inc();
            warnf!(
                "stream aggregation couldn't be finished in the configured interval={}; it took {:.3}s; possible solutions: increase interval; use match filter matching smaller number of series; reduce samples' ingestion rate to stream aggregation",
                format_nanos(self.interval),
                d as f64 / 1e9
            );
        }
    }
}

pub(super) struct Flusher {
    pub a: Arc<Inner>,
    pub push_func: PushFunc,
    pub align: bool,
    pub drop_incomplete_first_interval: bool,
    pub skip_flush_on_shutdown: bool,
    pub ignore_first_intervals: i64,
}

impl Flusher {
    pub fn run(mut self) {
        let a = Arc::clone(&self.a);
        // The incomplete first interval, which exists with aligned flushes, is flushed only with
        // flush_on_shutdown and without ignore_first_intervals. It isn't counted by the latter.
        let mut flush_time = (a.min_deadline.load(Ordering::Relaxed) * 1_000_000).saturating_add(a.interval);
        let interval = if a.dedup_interval > 0 { a.dedup_interval } else { a.interval };

        let first_deadline = a.cs.read().max_deadline.saturating_mul(1_000_000);
        let mut ok = a.stop.wait_until(monotonic_deadline(first_deadline));
        let mut ticker = Ticker::new(interval);
        while ok {
            if a.enable_windows {
                let interval = Duration::from_nanos(interval.unsigned_abs());
                a.stop.sleep(a.flush_lag.take_flush_delay(interval));
            }

            let mut cs = *a.cs.read();
            let deadline = cs.max_deadline.saturating_mul(1_000_000);
            a.dedup_flush(deadline, &mut cs);

            if flush_time <= deadline {
                self.flush_interval(&mut flush_time, &mut cs);
            }
            if a.enable_windows {
                cs.is_green = !cs.is_green;
            }
            *a.cs.write() = cs;

            ok = loop {
                let Some(tick) = ticker.tick(&a.stop) else { break false };
                // Stale ticks are ignored:
                // https://github.com/VictoriaMetrics/VictoriaMetrics/pull/11904
                if !is_stale_tick(tick, a.cs.read().max_deadline, interval) {
                    break true;
                }
            };
        }

        let mut cs = *a.cs.read();
        let mut dedup_time = 0;
        if self.align {
            if a.dedup_interval > 0 {
                dedup_time = cs.max_deadline.saturating_mul(1_000_000);
            }
        } else {
            flush_time = clock::now_nanos();
            dedup_time = flush_time;
        }
        a.dedup_flush(dedup_time, &mut cs);
        let skip = self.skip_flush_on_shutdown || self.ignore_first_intervals > 0;
        a.flush((!skip).then_some(&self.push_func), flush_time, cs, true);
    }

    /// Flushes the aggregated state and moves to the next interval.
    fn flush_interval(&mut self, flush_time: &mut i64, cs: &mut CurrentState) {
        let a = &self.a;
        let push_func = if std::mem::take(&mut self.drop_incomplete_first_interval) {
            None
        } else if self.ignore_first_intervals > 0 {
            self.ignore_first_intervals -= 1;
            None
        } else {
            Some(&self.push_func)
        };
        a.flush(push_func, *flush_time, *cs, false);
        *flush_time += a.interval;
        // Skip the flush times passed during a slow flush; their samples go to the next one.
        while clock::now_nanos() > *flush_time {
            *flush_time += a.interval;
            a.flush_skipped.inc();
        }
        match &a.da {
            None => cs.max_deadline = *flush_time / 1_000_000,
            Some(da) => {
                // The flush may take longer than dedup_interval too.
                let mut dedup_time = cs.max_deadline.saturating_mul(1_000_000);
                while clock::now_nanos() > dedup_time {
                    dedup_time += a.dedup_interval;
                    da.flush_skipped.inc();
                }
                cs.max_deadline = dedup_time / 1_000_000;
            }
        }
    }
}
