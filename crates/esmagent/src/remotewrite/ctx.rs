//! `remoteWriteCtx`: everything for one `-remoteWrite.url`.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use esm_http::url::Url;
use esm_protocol::prommetadata;
use esm_protocol::prompb::{Label, MetricMetadata, TimeSeries};
use esm_protocol::promrelabel::ParsedConfigs;
use esm_runtime::flagutil::ArrayBool;
use esm_runtime::gofmt::Quoted;
use esm_runtime::metrics::{Counter, get_or_create_counter, get_or_create_gauge};
use esm_runtime::{cgroup, fatalf, memory, panicf, warnf};
use esm_streamaggr::{Deduplicator, PushFunc};
use xxhash_rust::xxh64::xxh64;

use super::flags::*;
use super::obfuscate::{Obfuscator, obfuscate_labels};
use super::pendingseries::{PendingSeries, Rounding, max_rows_per_block};
use super::relabel::{append_extra_labels, apply_relabeling, use_prom_compatible_naming};
use super::streamaggr::{self, StreamAggr};
use super::workers::{Workers, WorkersCount};
use crate::mdx::Filter;
use crate::persistentqueue::{DEFAULT_CHUNK_FILE_SIZE, FastQueue, OpenFastQueueOpts};
use crate::series::get_rows_count;

/// The last stage, which passes series to the queue.
pub(super) struct Sink {
    pub fq: Arc<FastQueue>,
    pub pss: Vec<PendingSeries>,
    pub pss_next_idx: AtomicUsize,
    /// The labels at `-remoteWrite.label`.
    pub labels_global: Vec<Label<'static>>,
    pub obfuscate_labels: Vec<String>,
    pub push_failures: Arc<Counter>,
    pub rows_dropped_on_push_failure: Arc<Counter>,
}

/// The filter for `-remoteWrite.mdx.enable`.
struct Mdx {
    filter: Arc<Filter>,
    rows_preserved: Arc<Counter>,
}

pub(super) struct RemoteWriteCtx {
    pub idx: usize,
    pub sink: Arc<Sink>,
    pub stream_aggr: StreamAggr,
    pub deduplicator: Option<Deduplicator>,
    mdx: Option<Mdx>,
    /// Whether to send metadata.
    pub enable_metadata: bool,
    pub rows_pushed_after_relabel: Arc<Counter>,
    pub rows_dropped_by_relabel: Arc<Counter>,
    pub metadata_dropped_on_push_failure: Arc<Counter>,
    /// `None` in tests.
    pub workers: Option<Workers>,
}

/// Metadata is disabled for MDX URLs. Otherwise the setting of the URL has priority over the
/// global `-enableMetadata`.
fn is_metadata_enabled(idx: usize, disable_metadata: &ArrayBool, enable_mdx: &ArrayBool, global: bool) -> bool {
    !enable_mdx.get_optional_arg(idx) && !disable_metadata.get_optional_arg(idx) && global
}

/// The directory of the queue. Its default name has the hash of the URL without the query args,
/// since changing them mustn't reset the queue.
fn queue_path(idx: usize, url: &Url) -> PathBuf {
    let queue_paths = REMOTE_WRITE_QUEUE_PATHS.get();
    let queue_path = queue_paths.get_optional_arg(idx);
    if !queue_path.is_empty() {
        return queue_path.into();
    }
    if !queue_paths.is_empty() {
        fatalf!("-remoteWrite.queuePath must not be empty for -remoteWrite.url at index {}", idx);
    }
    super::queues_dir().join(queue_dirname(idx, url))
}

fn queue_dirname(idx: usize, url: &Url) -> String {
    let mut url = url.clone();
    url.raw_query.clear();
    url.fragment.clear();
    format!("{}_{:016X}", idx + 1, xxh64(url.to_string().as_bytes(), 0))
}

/// The numbers of the threads and queues for an `-remoteWrite.url`.
struct Concurrency {
    workers: WorkersCount,
    /// Up to 16 per CPU, since bigger numbers only cost memory for buffers.
    queues: usize,
}

impl Concurrency {
    fn new(idx: usize) -> Self {
        let count = |n: i64| usize::try_from(n).unwrap_or(0);
        let (regular, inmemory) = (QUEUES.get().get_optional_arg(idx), INMEMORY_QUEUES.get().get_optional_arg(idx));
        let max_queues = cgroup::available_cpus() * 16;
        Self {
            workers: WorkersCount { regular: count(regular).max(1), inmemory: count(inmemory) },
            queues: count(regular.saturating_add(inmemory)).clamp(1, max_queues),
        }
    }
}

fn open_queue(idx: usize, path: &Path, sanitized_url: &str, concurrency: &Concurrency) -> FastQueue {
    let mut max_pending_bytes = MAX_PENDING_BYTES_PER_URL.get().get_optional_arg(idx);
    let min_pending_bytes = DEFAULT_CHUNK_FILE_SIZE as i64;
    if max_pending_bytes != 0 && max_pending_bytes < min_pending_bytes {
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/4195
        warnf!(
            "rounding the -remoteWrite.maxDiskUsagePerURL={} to the minimum supported value: {}",
            max_pending_bytes,
            min_pending_bytes
        );
        max_pending_bytes = min_pending_bytes;
    }
    let max_rows = usize::try_from(max_rows_per_block()).unwrap_or(0).max(1);
    let max_inmemory_blocks = memory::allowed() / REMOTE_WRITE_URLS.get().len().max(1) / max_rows / 100;
    let opts = OpenFastQueueOpts {
        // If more blocks are pending, then the remote storage doesn't keep up. It is better to store
        // them to files then.
        max_inmemory_blocks: max_inmemory_blocks.clamp(2, 100 * concurrency.queues),
        max_pending_bytes,
        is_pq_disabled: DISABLE_ON_DISK_QUEUE.get().get_optional_arg(idx),
        prioritize_inmemory_data: concurrency.workers.inmemory > 0,
    };
    FastQueue::must_open(path, sanitized_url, opts)
}

fn register_queue_metrics(fq: &Arc<FastQueue>, path: &str, sanitized_url: &str, queues: usize) {
    let labels = format!("{{path={}, url={}}}", Quoted(path), Quoted(sanitized_url));
    let gauge = |name: &str, f: fn(&FastQueue) -> f64| {
        let fq = Arc::clone(fq);
        get_or_create_gauge(&format!("vmagent_remotewrite_{name}{labels}"), move || f(&fq));
    };
    gauge("pending_data_bytes", |fq| fq.get_pending_bytes() as f64);
    gauge("pending_inmemory_blocks", |fq| fq.get_inmemory_queue_len() as f64);
    gauge("queue_blocked", |fq| f64::from(u8::from(fq.is_write_blocked())));
    let name = format!("vmagent_remotewrite_queues{{url={}}}", Quoted(sanitized_url));
    get_or_create_gauge(&name, move || queues as f64);
}

impl RemoteWriteCtx {
    pub fn new(idx: usize, url: &Url, sanitized_url: &str, labels_global: &[Label<'static>]) -> Self {
        let queue_path = queue_path(idx, url);
        let concurrency = Concurrency::new(idx);
        let fq = Arc::new(open_queue(idx, &queue_path, sanitized_url, &concurrency));
        let queue_path = queue_path.to_string_lossy();
        register_queue_metrics(&fq, &queue_path, sanitized_url, concurrency.queues);
        if url.scheme != "http" && url.scheme != "https" {
            fatalf!("unsupported scheme: {} for remoteWriteURL: {}, want `http`, `https`", url.scheme, sanitized_url);
        }
        let workers = Workers::start(idx, url, sanitized_url, &fq, concurrency.queues, concurrency.workers);

        let rounding = Rounding {
            significant_figures: SIGNIFICANT_FIGURES.get().get_optional_arg(idx),
            round_digits: ROUND_DIGITS.get().get_optional_arg(idx),
        };
        // Each of the pending series can saturate a CPU.
        let pss = (0..concurrency.queues.min(cgroup::available_cpus()))
            .map(|_| PendingSeries::new(&fq, workers.client().use_vm_proto(), rounding))
            .collect();
        let labels = format!("{{path={},url={}}}", Quoted(&queue_path), Quoted(sanitized_url));
        let counter = |name: &str| get_or_create_counter(&format!("vmagent_remotewrite_{name}_total{labels}"));
        let sink = Arc::new(Sink {
            fq,
            pss,
            pss_next_idx: AtomicUsize::new(0),
            labels_global: labels_global.to_vec(),
            obfuscate_labels: obfuscate_labels(idx),
            push_failures: counter("push_failures"),
            rows_dropped_on_push_failure: counter("samples_dropped"),
        });
        let pushed = Arc::clone(&sink);
        let push_func: PushFunc = Arc::new(move |tss| pushed.push_track_dropped(tss));
        let (stream_aggr, deduplicator) = streamaggr::new_per_url(idx, push_func);

        let mdx = ENABLE_MDX.get().get_optional_arg(idx).then(|| {
            let filter = Arc::new(Filter::new());
            let tracked = Arc::clone(&filter);
            get_or_create_gauge(&format!("vmagent_remotewrite_mdx_tracked_instances{labels}"), move || {
                tracked.vm_instances_count() as f64
            });
            Mdx { filter, rows_preserved: counter("mdx_rows_preserved") }
        });
        Self {
            idx,
            sink,
            stream_aggr,
            deduplicator,
            mdx,
            enable_metadata: is_metadata_enabled(
                idx,
                DISABLE_METADATA_PER_URL.get(),
                ENABLE_MDX.get(),
                prommetadata::is_enabled(),
            ),
            rows_pushed_after_relabel: counter("rows_pushed_after_relabel"),
            rows_dropped_by_relabel: counter("relabel_metrics_dropped"),
            metadata_dropped_on_push_failure: counter("metadata_dropped"),
            workers: Some(workers),
        }
    }

    pub fn must_stop(&self) {
        // The aggregators push their last results to the pending series, so they are stopped first.
        self.stream_aggr.must_stop();
        if let Some(d) = &self.deduplicator {
            d.must_stop();
        }
        for ps in &self.sink.pss {
            ps.must_stop();
        }
        self.sink.fq.unblock_all_readers();
        if let Some(workers) = &self.workers {
            workers.must_stop();
        }
        self.sink.fq.must_close();
    }

    /// Relabels, aggregates and sends `tss`; `pcs` are the relabeling rules of this URL.
    ///
    /// Returns false if the series couldn't be sent. They are dropped and counted instead if
    /// `force_drop_samples_on_failure` is set.
    pub fn try_push_timeseries(
        &self,
        tss: &[TimeSeries<'_, '_>],
        pcs: Option<&ParsedConfigs>,
        force_drop_samples_on_failure: bool,
    ) -> bool {
        let (filtered, relabeled);
        let mut tss: Vec<TimeSeries<'_, '_>> = tss.to_vec();
        if let Some(mdx) = &self.mdx {
            filtered = mdx.filter.filter(&tss);
            tss = filtered.timeseries();
            if tss.is_empty() {
                return true;
            }
            mdx.rows_preserved.add(get_rows_count(&tss) as u64);
        }
        if pcs.is_some() {
            let rows_count_before_relabel = get_rows_count(&tss);
            relabeled = apply_relabeling(&tss, pcs, use_prom_compatible_naming());
            tss = relabeled.timeseries();
            self.rows_dropped_by_relabel.add((rows_count_before_relabel - get_rows_count(&tss)) as u64);
        }
        self.rows_pushed_after_relabel.add(get_rows_count(&tss) as u64);

        self.stream_aggr.push(&mut tss);
        if let Some(d) = &self.deduplicator {
            d.push(&tss);
            return true;
        }
        if self.sink.try_push(&tss) {
            return true;
        }
        self.sink.push_failures.inc();
        if force_drop_samples_on_failure {
            self.sink.rows_dropped_on_push_failure.add(get_rows_count(&tss) as u64);
        }
        force_drop_samples_on_failure
    }

    /// Sends metadata; `force_drop_on_failure` has the same meaning as for [`Self::try_push_timeseries`].
    pub fn try_push_metadata(&self, mms: &[MetricMetadata<'_>], force_drop_on_failure: bool) -> bool {
        // Skip remote storage with disabled metadata
        if !self.enable_metadata || self.sink.next_pending_series().try_push_metadata(mms) {
            return true;
        }
        self.sink.push_failures.inc();
        if force_drop_on_failure {
            self.metadata_dropped_on_push_failure.add(mms.len() as u64);
        }
        force_drop_on_failure
    }
}

impl Sink {
    fn next_pending_series(&self) -> &PendingSeries {
        let n = self.pss_next_idx.fetch_add(1, Ordering::Relaxed);
        &self.pss[n % self.pss.len()]
    }

    /// Adds the global labels, obfuscates `tss` and passes them to the queue.
    fn try_push(&self, tss: &[TimeSeries<'_, '_>]) -> bool {
        let (extended, obfuscator, obfuscated);
        let mut tss: Vec<TimeSeries<'_, '_>> = tss.to_vec();
        if !self.labels_global.is_empty() {
            extended = append_extra_labels(&tss, &self.labels_global);
            tss = extended.timeseries();
        }
        if !self.obfuscate_labels.is_empty() {
            obfuscator = Obfuscator::new(&tss, &self.obfuscate_labels);
            obfuscated = obfuscator.apply(&tss);
            tss = obfuscated.timeseries();
        }
        self.next_pending_series().try_push_timeseries(&tss)
    }

    /// Sends the results of aggregation.
    fn push_track_dropped(&self, tss: &[TimeSeries<'_, '_>]) {
        if self.try_push(tss) {
            return;
        }
        if !self.fq.is_persistent_queue_disabled() {
            panicf!("BUG: tryPushInternal must return true if -remoteWrite.disableOnDiskQueue isn't set");
        }
        self.push_failures.inc();
        self.rows_dropped_on_push_failure.add(get_rows_count(tss) as u64);
    }
}

#[cfg(test)]
mod tests;
