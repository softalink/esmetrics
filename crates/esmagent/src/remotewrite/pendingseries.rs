//! `pendingseries.go`: the buffer which turns series into compressed blocks.
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use esm_encoding::{decimal, snappy, zstd};
use esm_protocol::prompb::{Label, MetricMetadata, MetricType, Sample, TimeSeries, marshal_write_request};
use esm_runtime::flagutil::Bytes;
use esm_runtime::metrics::{Histogram, get_or_create_histogram};
use esm_runtime::{cgroup, fatalf, flag, panicf, warnf};
use esm_util::fasttime;
use esm_util::pool::Pool;
use esm_util::timeutil::add_jitter_to_duration;
use parking_lot::Mutex;

use crate::persistentqueue::{FastQueue, MAX_BLOCK_SIZE};

flag!(FLUSH_INTERVAL: Duration, "remoteWrite.flushInterval", Duration::from_secs(1),
    "Interval for flushing the data to remote storage. This option takes effect only when less than -remoteWrite.maxRowsPerBlock data points per -remoteWrite.flushInterval are pushed to -remoteWrite.url");
flag!(MAX_UNPACKED_BLOCK_SIZE: Bytes, "remoteWrite.maxBlockSize", Bytes::new(8 * 1024 * 1024),
    "The maximum block size to send to remote storage. Bigger blocks may improve performance at the cost of the increased memory usage. See also -remoteWrite.maxRowsPerBlock");
flag!(MAX_ROWS_PER_BLOCK: i64, "remoteWrite.maxRowsPerBlock", 10000,
    "The maximum number of samples to send in each block to remote storage. Higher number may improve performance at the cost of the increased memory usage. See also -remoteWrite.maxBlockSize");
flag!(MAX_METADATA_PER_BLOCK: i64, "remoteWrite.maxMetadataPerBlock", 5000,
    "The maximum number of metadata to send in each block to remote storage. Higher number may improve performance at the cost of the increased memory usage. See also -remoteWrite.maxBlockSize");
flag!(VM_PROTO_COMPRESS_LEVEL: i64, "remoteWrite.vmProtoCompressLevel", 0,
    "The compression level for VictoriaMetrics remote write protocol. Higher values reduce network traffic at the cost of higher CPU usage. Negative values reduce CPU usage at the cost of increased network traffic. See https://docs.victoriametrics.com/victoriametrics/vmagent/#victoriametrics-remote-write-protocol");

static BLOCK_SIZE_BYTES: LazyLock<Arc<Histogram>> =
    LazyLock::new(|| get_or_create_histogram("vmagent_remotewrite_block_size_bytes"));
static BLOCK_SIZE_ROWS: LazyLock<Arc<Histogram>> =
    LazyLock::new(|| get_or_create_histogram("vmagent_remotewrite_block_size_rows"));
static BLOCK_METADATA_ROWS: LazyLock<Arc<Histogram>> =
    LazyLock::new(|| get_or_create_histogram("vmagent_remotewrite_block_metadata_rows"));
esm_runtime::inventory::submit! {
    esm_runtime::metrics::Init(|| {
        LazyLock::force(&BLOCK_SIZE_BYTES);
        LazyLock::force(&BLOCK_SIZE_ROWS);
        LazyLock::force(&BLOCK_METADATA_ROWS);
    })
}

/// `-remoteWrite.maxRowsPerBlock`
pub(super) fn max_rows_per_block() -> i64 {
    *MAX_ROWS_PER_BLOCK.get()
}

/// How the samples are changed before sending them.
#[derive(Clone, Copy)]
pub(super) struct Rounding {
    /// The number of significant figures to leave; 0 leaves all of them.
    pub significant_figures: i64,
    /// The number of digits to leave after the decimal point; 100 and more leaves all of them.
    pub round_digits: i64,
}

impl Rounding {
    fn apply(self, samples: &mut [Sample]) {
        let clamp = |n: i64| n.clamp(i32::MIN.into(), i32::MAX.into()) as i32;
        if self.significant_figures > 0 {
            for s in &mut *samples {
                s.value = decimal::round_to_significant_figures(s.value, clamp(self.significant_figures));
            }
        }
        if self.round_digits < 100 {
            for s in samples {
                s.value = decimal::round_to_decimal_digits(s.value, clamp(self.round_digits));
            }
        }
    }
}

/// The pending data. The strings live in shared buffers, which are addressed by the end offsets.
#[derive(Default)]
pub(super) struct Pending {
    /// The ends of the labels and samples of each series.
    series: Vec<(usize, usize)>,
    /// The ends of the name and value of each label.
    labels: Vec<(usize, usize)>,
    samples: Vec<Sample>,
    /// The label names and values.
    buf: Vec<u8>,
    metadata: Vec<PendingMetadata>,
    /// The strings of the metadata.
    metadata_buf: Vec<u8>,
}

struct PendingMetadata {
    metric_type: MetricType,
    account_id: u32,
    project_id: u32,
    /// The ends of the name, help and unit.
    ends: [usize; 3],
}

impl Pending {
    fn reset(&mut self) {
        self.series.clear();
        self.labels.clear();
        self.samples.clear();
        self.buf.clear();
        self.metadata.clear();
        self.metadata_buf.clear();
    }

    #[cfg(test)]
    pub(super) fn series_count(&self) -> usize {
        self.series.len()
    }

    fn add_series(&mut self, ts: &TimeSeries<'_, '_>, rounding: Rounding) {
        for l in ts.labels {
            self.buf.extend_from_slice(&l.name);
            let name_end = self.buf.len();
            self.buf.extend_from_slice(&l.value);
            self.labels.push((name_end, self.buf.len()));
        }
        let start = self.samples.len();
        self.samples.extend_from_slice(ts.samples);
        rounding.apply(&mut self.samples[start..]);
        self.series.push((self.labels.len(), self.samples.len()));
    }

    fn add_metadata(&mut self, m: &MetricMetadata<'_>) {
        let ends = [&m.metric_family_name, &m.help, &m.unit].map(|s| {
            self.metadata_buf.extend_from_slice(s);
            self.metadata_buf.len()
        });
        let (account_id, project_id) = (m.account_id, m.project_id);
        self.metadata.push(PendingMetadata { metric_type: m.metric_type, account_id, project_id, ends });
    }

    /// Passes the data to `push_block` as compressed blocks. Returns false if it rejects a block.
    fn push(&self, push_block: &mut dyn FnMut(&[u8]) -> bool, is_vm_remote_write: bool) -> bool {
        let mut start = 0;
        let mut next = |end: usize| &self.buf[std::mem::replace(&mut start, end)..end];
        let labels: Vec<Label<'_>> = self
            .labels
            .iter()
            .map(|&(name_end, value_end)| Label { name: next(name_end).into(), value: next(value_end).into() })
            .collect();
        let (mut labels_start, mut samples_start) = (0, 0);
        let tss: Vec<TimeSeries<'_, '_>> = self
            .series
            .iter()
            .map(|&(labels_end, samples_end)| {
                let labels = &labels[std::mem::replace(&mut labels_start, labels_end)..labels_end];
                let samples = &self.samples[std::mem::replace(&mut samples_start, samples_end)..samples_end];
                TimeSeries { labels, samples }
            })
            .collect();

        let mut start = 0;
        let mut next = |end: usize| &self.metadata_buf[std::mem::replace(&mut start, end)..end];
        let metadata: Vec<MetricMetadata<'_>> = self
            .metadata
            .iter()
            .map(|m| MetricMetadata {
                metric_type: m.metric_type,
                metric_family_name: next(m.ends[0]).into(),
                help: next(m.ends[1]).into(),
                unit: next(m.ends[2]).into(),
                account_id: m.account_id,
                project_id: m.project_id,
            })
            .collect();
        try_push_write_request(&tss, &metadata, push_block, is_vm_remote_write)
    }
}

struct Inner {
    pending: Mutex<Pending>,
    /// The time of the last flush in Unix seconds.
    last_flush_time: AtomicU64,
    fq: Arc<FastQueue>,
    /// Whether to use the VictoriaMetrics remote write protocol.
    is_vm_remote_write: Arc<AtomicBool>,
    rounding: Rounding,
}

/// Collects series and metadata, and passes them to a queue in blocks. Incomplete blocks are
/// flushed every `-remoteWrite.flushInterval`.
pub(super) struct PendingSeries {
    inner: Arc<Inner>,
    /// Dropping the sender stops the thread.
    flusher: Mutex<Option<(Sender<()>, JoinHandle<()>)>>,
}

impl Inner {
    fn try_flush(&self, pending: &mut Pending) -> bool {
        self.last_flush_time.store(fasttime::unix_timestamp(), Ordering::Relaxed);
        let is_vm = self.is_vm_remote_write.load(Ordering::Relaxed);
        if !pending.push(&mut |block| self.fq.try_write_block(block), is_vm) {
            return false;
        }
        pending.reset();
        true
    }

    /// Saves the data to the queue even if the queue on disk is disabled.
    fn must_flush_on_stop(&self) {
        let mut pending = self.pending.lock();
        let is_vm = self.is_vm_remote_write.load(Ordering::Relaxed);
        let mut push = |block: &[u8]| {
            self.fq.must_write_block_ignore_disabled_pq(block);
            true
        };
        if !pending.push(&mut push, is_vm) {
            panicf!("BUG: final flush must always return true");
        }
        pending.reset();
    }

    fn run_flusher(&self, stopped: &Receiver<()>) {
        let interval = *FLUSH_INTERVAL.get();
        let flush_seconds = interval.as_secs().max(1);
        let d = add_jitter_to_duration(interval.max(Duration::from_millis(1)));
        while stopped.recv_timeout(d) == Err(RecvTimeoutError::Timeout) {
            let elapsed = fasttime::unix_timestamp().saturating_sub(self.last_flush_time.load(Ordering::Relaxed));
            if elapsed >= flush_seconds {
                // The data stays pending if this fails.
                self.try_flush(&mut self.pending.lock());
            }
        }
        self.must_flush_on_stop();
    }
}

impl PendingSeries {
    pub fn new(fq: &Arc<FastQueue>, is_vm_remote_write: &Arc<AtomicBool>, rounding: Rounding) -> Self {
        let inner = Arc::new(Inner {
            pending: Mutex::default(),
            last_flush_time: AtomicU64::new(0),
            fq: Arc::clone(fq),
            is_vm_remote_write: Arc::clone(is_vm_remote_write),
            rounding,
        });
        let (stop, stopped) = crossbeam_channel::bounded(0);
        let flushed = Arc::clone(&inner);
        let flusher = std::thread::Builder::new()
            .name("rw-flusher".to_owned())
            .spawn(move || flushed.run_flusher(&stopped))
            .unwrap_or_else(|e| fatalf!("cannot start the flusher of pending series: {}", e));
        Self { inner, flusher: Mutex::new(Some((stop, flusher))) }
    }

    /// Flushes the pending data and stops the flusher.
    pub fn must_stop(&self) {
        if let Some((stop, flusher)) = self.flusher.lock().take() {
            drop(stop);
            if flusher.join().is_err() {
                panicf!("BUG: the flusher of pending series panicked");
            }
        }
    }

    /// Returns false if the queue is full. A part of the series may be added then.
    pub fn try_push_timeseries(&self, tss: &[TimeSeries<'_, '_>]) -> bool {
        let max_samples = max_rows_per_block();
        // Allow up to 10x of labels per each block on average.
        let max_labels = max_samples.saturating_mul(10);
        let mut pending = self.inner.pending.lock();
        for ts in tss {
            let is_full = pending.samples.len() as i64 >= max_samples || pending.labels.len() as i64 >= max_labels;
            if is_full && !self.inner.try_flush(&mut pending) {
                return false;
            }
            pending.add_series(ts, self.inner.rounding);
        }
        true
    }

    /// Returns false if the queue is full. A part of the metadata may be added then.
    pub fn try_push_metadata(&self, mms: &[MetricMetadata<'_>]) -> bool {
        let max_metadata = *MAX_METADATA_PER_BLOCK.get();
        let mut pending = self.inner.pending.lock();
        for m in mms {
            if pending.metadata.len() as i64 >= max_metadata && !self.inner.try_flush(&mut pending) {
                return false;
            }
            pending.add_metadata(m);
        }
        true
    }

    #[cfg(test)]
    pub(super) fn pending(&self) -> parking_lot::MutexGuard<'_, Pending> {
        self.inner.pending.lock()
    }
}

/// Limits the number of threads which marshal and compress blocks at the same time.
struct MarshalSlot;

static MARSHAL_SLOTS: LazyLock<(Sender<()>, Receiver<()>)> =
    LazyLock::new(|| crossbeam_channel::bounded(cgroup::available_cpus()));

impl MarshalSlot {
    fn acquire() -> Self {
        // This can't fail, since the receiver lives forever.
        let _ = MARSHAL_SLOTS.0.send(());
        Self
    }
}

impl Drop for MarshalSlot {
    fn drop(&mut self) {
        let _ = MARSHAL_SLOTS.1.try_recv();
    }
}

static BUFFERS: Pool<Vec<u8>> = Pool::new(32);

/// Returns the compressed block, or `None` if the data is too big for one.
fn marshal_block(
    tss: &[TimeSeries<'_, '_>],
    metadata: &[MetricMetadata<'_>],
    is_vm_remote_write: bool,
) -> Option<Vec<u8>> {
    let _slot = MarshalSlot::acquire();
    let mut data = BUFFERS.get_or(Vec::new);
    data.clear();
    marshal_write_request(&mut data, tss.iter().copied(), metadata);
    let mut block = None;
    if data.len() as i64 <= MAX_UNPACKED_BLOCK_SIZE.get().n {
        let mut dst = BUFFERS.get_or(Vec::new);
        dst.clear();
        if is_vm_remote_write {
            let level = *VM_PROTO_COMPRESS_LEVEL.get();
            zstd::compress_level(&mut dst, &data, level.clamp(i32::MIN.into(), i32::MAX.into()) as i32);
        } else {
            snappy::encode(&mut dst, &data);
        }
        block = Some(dst);
        BUFFERS.put(data);
    }
    // A bigger buffer isn't kept.
    block.filter(|b| b.len() as u64 <= MAX_BLOCK_SIZE)
}

/// Passes the data to `push_block` as one or several compressed blocks. Returns false if it rejects
/// a block; the previous blocks have been passed then.
fn try_push_write_request(
    tss: &[TimeSeries<'_, '_>],
    metadata: &[MetricMetadata<'_>],
    push_block: &mut dyn FnMut(&[u8]) -> bool,
    is_vm_remote_write: bool,
) -> bool {
    if tss.is_empty() && metadata.is_empty() {
        return true;
    }
    if let Some(block) = marshal_block(tss, metadata, is_vm_remote_write) {
        let ok = push_block(&block);
        if ok {
            BLOCK_SIZE_ROWS.update(tss.len() as f64);
            BLOCK_METADATA_ROWS.update(metadata.len() as f64);
            BLOCK_SIZE_BYTES.update(block.len() as f64);
        }
        BUFFERS.put(block);
        return ok;
    }

    // Split the series and the metadata into two smaller blocks.
    let max_size = MAX_UNPACKED_BLOCK_SIZE.get().n;
    let (metadata_head, metadata_tail) = metadata.split_at(metadata.len() / 2);
    let mut push = |tss: &[TimeSeries<'_, '_>], metadata: &[MetricMetadata<'_>]| {
        try_push_write_request(tss, metadata, push_block, is_vm_remote_write)
    };
    match tss {
        [] if metadata.len() == 1 => {
            warnf!("dropping a metadata exceeding -remoteWrite.maxBlockSize={} bytes", max_size);
            true
        }
        [ts] => {
            // Go tests only for exactly one sample, and never returns for a too big series without samples.
            if ts.samples.len() <= 1 && metadata.len() <= 1 {
                warnf!(
                    "dropping a sample for metric and {} metadata which are exceeding -remoteWrite.maxBlockSize={} bytes",
                    metadata.len(),
                    max_size
                );
                return true;
            }
            let (head, tail) = ts.samples.split_at(ts.samples.len() / 2);
            push(&[TimeSeries { labels: ts.labels, samples: head }], metadata_head)
                && push(&[TimeSeries { labels: ts.labels, samples: tail }], metadata_tail)
        }
        _ => {
            let (head, tail) = tss.split_at(tss.len() / 2);
            push(head, metadata_head) && push(tail, metadata_tail)
        }
    }
}

#[cfg(test)]
mod tests;
