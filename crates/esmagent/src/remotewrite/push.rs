//! `TryPush`: the way of the received data to the contexts of the URLs.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use anyhow::anyhow;
use crossbeam_channel::Sender;
use esm_http::auth::Token;
use esm_protocol::prompb::{self, MetricMetadata, TimeSeries, WriteRequest};
use esm_protocol::promrelabel;
use esm_runtime::metrics::get_or_create_counter;
use esm_runtime::ratelimiter::RateLimiter;
use esm_runtime::{clock, counter, panicf, warnf};
use esm_storage::timeserieslimits;
use esm_util::bloomfilter::Limiter;
use esm_util::httperror::ErrorWithStatusCode;
use parking_lot::{Mutex, RwLock};

use super::ctx::RemoteWriteCtx;
use super::flags::{MAX_INGESTION_RATE, SORT_LABELS};
use super::pendingseries::max_rows_per_block;
use super::relabel::{RelabelConfigs, TenantIds, apply_relabeling, tenant_to_labels, use_prom_compatible_naming};
use super::shard::get_labels_hash;
use super::{State, state};
use crate::series::{SeriesBuf, borrow_labels, get_rows_count};

counter!(GLOBAL_ROWS_PUSHED_BEFORE_RELABEL, "vmagent_remotewrite_global_rows_pushed_before_relabel_total");
counter!(ROWS_DROPPED_BY_GLOBAL_RELABEL, "vmagent_remotewrite_global_relabel_metrics_dropped_total");
counter!(HOURLY_SERIES_LIMIT_ROWS_DROPPED, "vmagent_hourly_series_limit_rows_dropped_total");
counter!(DAILY_SERIES_LIMIT_ROWS_DROPPED, "vmagent_daily_series_limit_rows_dropped_total");

static INGESTION_RATE_LIMITER: RwLock<Option<Arc<RateLimiter>>> = RwLock::new(None);
/// Dropping it unblocks the callers of the limiter.
static INGESTION_RATE_LIMITER_STOP: Mutex<Option<Sender<()>>> = Mutex::new(None);

/// Limits the received samples to `-maxIngestionRate` per second. Call it before [`super::init`], and
/// [`stop_ingestion_rate_limiter`] before [`super::stop`], as the latter waits for the pushes in progress.
pub fn start_ingestion_rate_limiter() {
    let limit = *MAX_INGESTION_RATE.get();
    if limit <= 0 {
        return;
    }
    let limit_reached = get_or_create_counter("vmagent_max_ingestion_rate_limit_reached_total");
    let (stop, stopped) = crossbeam_channel::bounded(0);
    *INGESTION_RATE_LIMITER_STOP.lock() = Some(stop);
    *INGESTION_RATE_LIMITER.write() = Some(Arc::new(RateLimiter::new(limit, limit_reached, stopped)));
}

/// Unblocks the callers of the ingestion rate limiter.
pub fn stop_ingestion_rate_limiter() {
    INGESTION_RATE_LIMITER_STOP.lock().take();
}

/// The error for the client if [`try_push`] returns false.
pub fn queue_full_http_retry_error() -> anyhow::Error {
    let err = anyhow!(
        "remote storage systems cannot keep up with the data ingestion rate; retry the request later or remove -remoteWrite.disableOnDiskQueue from esmagent command-line flags, so it could save pending data to -remoteWrite.tmpDataPath; see https://docs.victoriametrics.com/victoriametrics/vmagent/#disabling-on-disk-persistence"
    );
    ErrorWithStatusCode { err, status_code: 429 }.into()
}

/// Sends `wr` to the remote storage systems at `-remoteWrite.url`. The data which can't be sent is dropped.
pub fn push_drop_samples_on_failure(at: Option<&Token>, wr: &WriteRequest<'_>) {
    if let Some(state) = state() {
        let tss: Vec<TimeSeries<'_, '_>> = wr.timeseries().collect();
        state.try_push(at, &tss, &wr.metadata, true);
    }
}

/// Tries sending series and metadata to the remote storage systems at `-remoteWrite.url`.
///
/// If it returns false, then the client must get [`queue_full_http_retry_error`]. A part of the data may
/// be sent in this case, so repeating the call may send it multiple times.
#[must_use]
pub fn try_push(at: Option<&Token>, tss: &[TimeSeries<'_, '_>], mms: &[MetricMetadata<'_>]) -> bool {
    state().is_some_and(|state| state.try_push(at, tss, mms, state.drop_samples_on_failure))
}

/// Sends the results of the global stream aggregation and deduplication.
pub(super) fn push_aggregated(tss: &[TimeSeries<'_, '_>]) {
    let Some(state) = state() else { return };
    let rwctxs = state.eligible_rwctxs(get_rows_count(tss), true).unwrap_or_default();
    if rwctxs.is_empty() {
        return;
    }
    let rcs = Arc::clone(&state.relabel_configs.read());
    if !state.try_push_timeseries(&rwctxs, tss, &rcs, true) {
        panicf!("BUG: tryPushTimeSeriesToRemoteStorages() must return true when forceDropSamplesOnFailure=true");
    }
}

/// Batches with fewer rows aren't worth the start of threads.
const MIN_PARALLEL_ROWS: usize = 1000;

/// Calls `f` for all of `items`, in parallel if there are many `rows`. Returns whether all the calls succeeded.
fn all_succeed<T: Sync>(items: &[T], rows: usize, f: impl Fn(&T) -> bool + Sync) -> bool {
    let ok = AtomicBool::new(true);
    let run = |item: &T| {
        if !f(item) {
            ok.store(false, Ordering::Relaxed);
        }
    };
    if items.len() < 2 || rows < MIN_PARALLEL_ROWS {
        items.iter().for_each(run);
    } else {
        std::thread::scope(|s| {
            for item in &items[1..] {
                // The threads may have run out.
                if std::thread::Builder::new().spawn_scoped(s, || run(item)).is_err() {
                    run(item);
                }
            }
            run(&items[0]);
        });
    }
    ok.load(Ordering::Relaxed)
}

/// The number of the first series which make a block. Big requests are processed in blocks in order to
/// reduce the memory usage.
fn block_len(tss: &[TimeSeries<'_, '_>], max_samples: i64) -> usize {
    // Allow up to 10x of labels per each block on average.
    let max_labels = max_samples.saturating_mul(10);
    let (mut samples, mut labels) = (0i64, 0i64);
    for (i, ts) in tss.iter().enumerate() {
        samples += ts.samples.len() as i64;
        labels += (ts.samples.len() * ts.labels.len()) as i64;
        if samples >= max_samples || labels >= max_labels {
            return i + 1;
        }
    }
    tss.len()
}

fn sort_labels<'a>(tss: &[TimeSeries<'a, 'a>]) -> SeriesBuf<'a> {
    let mut dst = SeriesBuf::for_series(tss, 0);
    for ts in tss {
        dst.labels.extend(borrow_labels(ts.labels));
        promrelabel::sort_labels(dst.pending_labels());
        dst.finish_series(ts.samples);
    }
    dst
}

/// `logger::with_throttler` isn't used, since it needs a formatted message, which is expensive to build.
fn log_skipped_series(ts: &TimeSeries<'_, '_>, flag_name: &str, flag_value: usize) {
    const INTERVAL_NANOS: i64 = 5_000_000_000;
    static NEXT: AtomicI64 = AtomicI64::new(0);
    let now = clock::monotonic_nanos();
    let next = NEXT.load(Ordering::Relaxed);
    if now >= next && NEXT.compare_exchange(next, now + INTERVAL_NANOS, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
        warnf!("skip series {} because {}={} reached", prompb::labels_to_string(ts.labels), flag_name, flag_value);
    }
}

impl State {
    /// Returns the contexts which take data. Returns `None` if any of them is blocked, unless the
    /// `rows` may be dropped.
    fn eligible_rwctxs(&self, rows: usize, force_drop_samples_on_failure: bool) -> Option<Vec<&RemoteWriteCtx>> {
        // With sharding all the contexts are used, in order to keep the distribution of the series.
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/10507
        if !self.is_any_on_disk_queue_disabled || self.sharder.is_some() {
            return Some(self.rwctxs.iter().collect());
        }
        let mut rwctxs = Vec::with_capacity(self.rwctxs.len());
        for rwctx in &self.rwctxs {
            if !rwctx.sink.fq.is_write_blocked() {
                rwctxs.push(rwctx);
                continue;
            }
            rwctx.sink.push_failures.inc();
            if !force_drop_samples_on_failure {
                return None;
            }
            rwctx.sink.rows_dropped_on_push_failure.add(rows as u64);
        }
        Some(rwctxs)
    }

    fn try_push(
        &self,
        at: Option<&Token>,
        tss: &[TimeSeries<'_, '_>],
        mms: &[MetricMetadata<'_>],
        force_drop_samples_on_failure: bool,
    ) -> bool {
        let rows = get_rows_count(tss);
        // Check for blocked queues first. This saves the CPU time for processing the data if the remote
        // storage cannot keep up.
        let Some(rwctxs) = self.eligible_rwctxs(rows, force_drop_samples_on_failure) else { return false };
        if rwctxs.is_empty() {
            // All the queues are blocked, and the samples are dropped.
            return true;
        }
        if !try_push_metadata(at, &rwctxs, mms, force_drop_samples_on_failure) {
            return false;
        }
        if tss.is_empty() {
            return true;
        }

        GLOBAL_ROWS_PUSHED_BEFORE_RELABEL.add(rows as u64);
        let tenant =
            at.map(|at| TenantIds { account_id: at.account_id.to_string(), project_id: at.project_id.to_string() });
        let rcs = Arc::clone(&self.relabel_configs.read());
        let limiter = INGESTION_RATE_LIMITER.read().clone();
        let max_samples = max_rows_per_block();
        let mut tail = tss;
        while !tail.is_empty() {
            let (block, rest) = tail.split_at(block_len(tail, max_samples));
            tail = rest;
            if let Some(limiter) = &limiter {
                limiter.register(get_rows_count(block) as i64);
            }
            if !self.try_push_block(&rwctxs, block, tenant.as_ref(), &rcs, force_drop_samples_on_failure) {
                return false;
            }
        }
        true
    }

    fn try_push_block(
        &self,
        rwctxs: &[&RemoteWriteCtx],
        block: &[TimeSeries<'_, '_>],
        tenant: Option<&TenantIds>,
        rcs: &RelabelConfigs,
        force_drop_samples_on_failure: bool,
    ) -> bool {
        let (with_tenant, relabeled, sorted);
        let mut tss: Vec<TimeSeries<'_, '_>> = block.to_vec();
        if let Some(tenant) = tenant {
            with_tenant = tenant_to_labels(&tss, tenant);
            tss = with_tenant.timeseries();
        }
        let pcs = rcs.global.as_ref().filter(|pcs| !pcs.is_empty());
        let prom_compatible_naming = use_prom_compatible_naming();
        if pcs.is_some() || prom_compatible_naming {
            let rows_count_before_relabel = get_rows_count(&tss);
            relabeled = apply_relabeling(&tss, pcs, prom_compatible_naming);
            tss = relabeled.timeseries();
            ROWS_DROPPED_BY_GLOBAL_RELABEL.add((rows_count_before_relabel - get_rows_count(&tss)) as u64);
        }
        if timeserieslimits::enabled() {
            tss.retain(|ts| !timeserieslimits::is_exceeding(ts.labels.iter().map(|l| (&*l.name, &*l.value))));
        }
        if *SORT_LABELS.get() {
            sorted = sort_labels(&tss);
            tss = sorted.timeseries();
        }
        self.limit_series_cardinality(&mut tss);
        self.stream_aggr.push(&mut tss);
        if let Some(d) = &self.deduplicator {
            d.push(&tss);
            return true;
        }
        self.try_push_timeseries(rwctxs, &tss, rcs, force_drop_samples_on_failure)
    }

    fn limit_series_cardinality(&self, tss: &mut Vec<TimeSeries<'_, '_>>) {
        if self.hourly_series_limiter.is_none() && self.daily_series_limiter.is_none() {
            return;
        }
        let exceeded = |limiter: &Option<Arc<Limiter>>, h: u64| {
            limiter.as_ref().filter(|limiter| !limiter.add(h)).map(|limiter| limiter.max_items())
        };
        tss.retain(|ts| {
            let h = get_labels_hash(ts.labels);
            if let Some(limit) = exceeded(&self.hourly_series_limiter, h) {
                HOURLY_SERIES_LIMIT_ROWS_DROPPED.add(ts.samples.len() as u64);
                log_skipped_series(ts, "-remoteWrite.maxHourlySeries", limit);
                return false;
            }
            if let Some(limit) = exceeded(&self.daily_series_limiter, h) {
                DAILY_SERIES_LIMIT_ROWS_DROPPED.add(ts.samples.len() as u64);
                log_skipped_series(ts, "-remoteWrite.maxDailySeries", limit);
                return false;
            }
            true
        });
    }

    /// Replicates `tss` among `rwctxs`, or shards them with `-remoteWrite.shardByURL`.
    fn try_push_timeseries(
        &self,
        rwctxs: &[&RemoteWriteCtx],
        tss: &[TimeSeries<'_, '_>],
        rcs: &RelabelConfigs,
        force_drop_samples_on_failure: bool,
    ) -> bool {
        if tss.is_empty() {
            return true;
        }
        let rows = get_rows_count(tss);
        let push = |rwctx: &RemoteWriteCtx, tss: &[TimeSeries<'_, '_>]| {
            rwctx.try_push_timeseries(tss, rcs.for_url(rwctx.idx), force_drop_samples_on_failure)
        };
        match &self.sharder {
            Some(sharder) if sharder.replicas < rwctxs.len() => {
                let healthy: Vec<usize> = rwctxs.iter().map(|rwctx| rwctx.idx).collect();
                let shards = sharder.shard(tss, &healthy);
                let shards: Vec<_> = rwctxs.iter().zip(shards).filter(|(_, shard)| !shard.is_empty()).collect();
                all_succeed(&shards, rows, |(rwctx, shard)| push(rwctx, shard))
            }
            _ => all_succeed(rwctxs, rows, |rwctx| push(rwctx, tss)),
        }
    }
}

/// Sends metadata to all of `rwctxs`. It isn't sharded, since it is small and since the shard of the
/// corresponding series is unknown. Relabeling and aggregation don't apply to it either.
fn try_push_metadata(
    at: Option<&Token>,
    rwctxs: &[&RemoteWriteCtx],
    mms: &[MetricMetadata<'_>],
    force_drop_samples_on_failure: bool,
) -> bool {
    if mms.is_empty() {
        return true;
    }
    let mms: Vec<MetricMetadata<'_>> = mms
        .iter()
        .filter(|m| !timeserieslimits::is_metric_metadata_exceeding(&m.metric_family_name, &m.help, &m.unit))
        .map(|m| MetricMetadata {
            metric_type: m.metric_type,
            metric_family_name: (&*m.metric_family_name).into(),
            help: (&*m.help).into(),
            unit: (&*m.unit).into(),
            account_id: at.map_or(m.account_id, |at| at.account_id),
            project_id: at.map_or(m.project_id, |at| at.project_id),
        })
        .collect();
    all_succeed(rwctxs, mms.len(), |rwctx| rwctx.try_push_metadata(&mms, force_drop_samples_on_failure))
}

#[cfg(test)]
mod tests {
    use esm_protocol::prompb::{Label, Sample};

    use super::*;

    #[test]
    fn block_lens() {
        let samples = [Sample::default(); 5];
        let labels = vec![Label::new("a", "b"); 20];
        let ts = |labels_count: usize, samples_count: usize| TimeSeries {
            labels: &labels[..labels_count],
            samples: &samples[..samples_count],
        };
        assert_eq!(block_len(&[ts(1, 5), ts(1, 5), ts(1, 5)], 10), 2);
        assert_eq!(block_len(&[ts(1, 5), ts(1, 1)], 10), 2);
        assert_eq!(block_len(&[ts(20, 5), ts(1, 1)], 10), 1);
        // Every block has at least one series.
        assert_eq!(block_len(&[ts(1, 5), ts(1, 1)], 0), 1);
        assert_eq!(block_len(&[ts(0, 0), ts(1, 1)], -1), 1);
    }

    #[test]
    fn all_succeed_calls_everyone() {
        let calls = AtomicI64::new(0);
        for rows in [0, MIN_PARALLEL_ROWS] {
            for failed in 0..3 {
                calls.store(0, Ordering::Relaxed);
                let f = |i: &i64| {
                    calls.fetch_add(1, Ordering::Relaxed);
                    *i != failed
                };
                assert!(!all_succeed(&[0, 1, 2], rows, f));
                assert_eq!(calls.load(Ordering::Relaxed), 3);
                assert!(all_succeed(&[7, 8, 9], rows, f));
            }
        }
    }
}
