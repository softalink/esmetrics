//! Writing of prepared series to the storage, which stands in for `InsertCtx.FlushBufs`.
//!
//! Without stream aggregation, deduplication and rate limiting the samples go straight to a
//! storage inserter. Otherwise they are collected first, as Go does.
use std::sync::{Arc, LazyLock};

use anyhow::Result;
use crossbeam_channel::{Receiver, Sender};
use esm_app_storage::{Inserter, ReadOnlyError, Sample, VMStorage};
use esm_runtime::logger::{LogThrottler, with_throttler};
use esm_runtime::{cgroup, throttled_warnf};
use esm_util::httperror::ErrorWithStatusCode;
use esm_util::pool::Pool;

use super::rate_limiter::limiter;
use super::streamaggr::{self, Pipeline};

/// Collected rows are written once their names take this much.
const MAX_BUFFERED_NAME_BYTES: usize = 16 * 1024 * 1024;
/// Buffers bigger than these aren't kept for the next request.
const MAX_POOLED_NAME_BYTES: usize = 1024 * 1024;
const MAX_POOLED_ROWS: usize = 32 * 1024;

/// Go's limit on the length of label names and values; longer ones can't be marshaled.
pub(crate) const MAX_MARSHALED_LEN: usize = u16::MAX as usize;

/// Limits the number of concurrent storage inserters to the number of CPU cores.
struct Permits {
    release: Sender<()>,
    acquire: Receiver<()>,
}

static PERMITS: LazyLock<Permits> = LazyLock::new(|| {
    let n = cgroup::available_cpus().max(1);
    let (release, acquire) = crossbeam_channel::bounded(n);
    for _ in 0..n {
        let _ = release.try_send(());
    }
    Permits { release, acquire }
});

struct Permit;

impl Permit {
    fn take() -> Permit {
        // The sender lives in the same static, so the channel is never closed.
        let _ = PERMITS.acquire.recv();
        Permit
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        let _ = PERMITS.release.try_send(());
    }
}

struct Direct<'s> {
    // The inserter flushes on drop, so it must be dropped before the permit is released.
    ins: Inserter<'s>,
    _permit: Permit,
}

fn open(vms: &VMStorage) -> Result<Direct<'_>, ReadOnlyError> {
    let permit = Permit::take();
    Ok(Direct { ins: vms.rows_inserter()?, _permit: permit })
}

/// One collected sample. Its name is `names[start..labels_end]` with the metric group
/// `names[group_start..group_end]`.
#[derive(Clone, Copy)]
pub(super) struct Row {
    pub start: usize,
    pub labels_end: usize,
    pub group_start: usize,
    pub group_end: usize,
    pub timestamp: i64,
    pub value: f64,
}

#[derive(Default)]
pub(super) struct Buffer {
    pub names: Vec<u8>,
    pub rows: Vec<Row>,
}

impl Buffer {
    pub(super) fn labels(&self, row: &Row) -> &[u8] {
        &self.names[row.start..row.labels_end]
    }

    pub(super) fn group(&self, row: &Row) -> &[u8] {
        &self.names[row.group_start..row.group_end]
    }
}

static BUFFERS: Pool<Buffer> = Pool::new(16);

struct Collected {
    buf: Buffer,
    pipeline: Pipeline,
}

/// Writes the samples of one batch.
pub(crate) struct Writer<'s> {
    vms: &'s VMStorage,
    direct: Option<Direct<'s>>,
    collected: Option<Collected>,
    read_only: bool,
}

fn read_only_error() -> anyhow::Error {
    let err = anyhow::Error::new(ReadOnlyError).context("cannot store metrics");
    ErrorWithStatusCode { err, status_code: 503 }.into()
}

impl<'s> Writer<'s> {
    pub(crate) fn new(vms: &'s VMStorage) -> Self {
        let pipeline = Pipeline { stream_aggr: streamaggr::current(), limiter: limiter() };
        let needed = pipeline.stream_aggr.is_some() || pipeline.limiter.is_some();
        let collected = needed.then(|| Collected { buf: BUFFERS.get_or(Buffer::default), pipeline });
        Self { vms, direct: None, collected, read_only: false }
    }

    /// A writer which bypasses stream aggregation and rate limiting, for aggregated series.
    pub(crate) fn unfiltered(vms: &'s VMStorage) -> Self {
        Self { vms, direct: None, collected: None, read_only: false }
    }

    /// Adds `samples` of the series with the marshaled `labels`; see [`Inserter::add`].
    ///
    /// Label names, values and metric groups must be at most [`MAX_MARSHALED_LEN`] bytes long.
    pub(crate) fn write(&mut self, labels: &[u8], samples: &[Sample<'_>]) -> Result<()> {
        if let Some(c) = &mut self.collected {
            let buf = &mut c.buf;
            let start = buf.names.len();
            buf.names.extend_from_slice(labels);
            let labels_end = buf.names.len();
            // Samples of one series usually share the metric group.
            let (mut group_start, mut group_end) = (labels_end, labels_end);
            for s in samples {
                if &buf.names[group_start..group_end] != s.metric_group {
                    group_start = buf.names.len();
                    buf.names.extend_from_slice(s.metric_group);
                    group_end = buf.names.len();
                }
                let (timestamp, value) = (s.timestamp, s.value);
                buf.rows.push(Row { start, labels_end, group_start, group_end, timestamp, value });
            }
            if buf.names.len() > MAX_BUFFERED_NAME_BYTES {
                self.flush_collected()?;
            }
            return Ok(());
        }
        if self.direct.is_none() && !self.read_only {
            match open(self.vms) {
                Ok(direct) => self.direct = Some(direct),
                Err(ReadOnlyError) => self.read_only = true,
            }
        }
        if let Some(direct) = &mut self.direct {
            direct.ins.add(labels, samples);
        }
        Ok(())
    }

    fn flush_collected(&mut self) -> Result<()> {
        let Some(c) = &mut self.collected else { return Ok(()) };
        c.pipeline.apply(&mut c.buf);
        // The permit is taken after the rate limiter, which may block for long.
        let mut direct = open(self.vms).map_err(|ReadOnlyError| read_only_error())?;
        for row in &c.buf.rows {
            let sample = Sample { metric_group: c.buf.group(row), timestamp: row.timestamp, value: row.value };
            direct.ins.add(c.buf.labels(row), &[sample]);
        }
        drop(direct);
        c.buf.names.clear();
        c.buf.rows.clear();
        Ok(())
    }

    /// Finishes the batch. It fails if the storage is in read-only mode.
    pub(crate) fn finish(mut self) -> Result<()> {
        if self.collected.is_some() {
            return self.flush_collected();
        }
        let written = self.direct.take().is_some();
        if self.read_only || (!written && self.vms.is_read_only()) {
            return Err(read_only_error());
        }
        Ok(())
    }
}

impl Drop for Writer<'_> {
    fn drop(&mut self) {
        if let Some(Collected { mut buf, .. }) = self.collected.take()
            && buf.names.capacity() <= MAX_POOLED_NAME_BYTES
            && buf.rows.capacity() <= MAX_POOLED_ROWS
        {
            buf.names.clear();
            buf.rows.clear();
            BUFFERS.put(buf);
        }
    }
}

/// Logs a series which can't be marshaled, where Go would panic.
pub(crate) fn warn_unmarshalable() {
    static THROTTLER: LazyLock<Arc<LogThrottler>> =
        LazyLock::new(|| with_throttler("vminsertTooLongLabel", std::time::Duration::from_secs(5)));
    throttled_warnf!(THROTTLER, "ignoring series with a label name or value longer than {} bytes", MAX_MARSHALED_LEN);
}
