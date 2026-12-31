//! Ingestion of samples.
use std::sync::atomic::Ordering;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use esm_encoding::decimal;
use esm_runtime::logger::{LogThrottler, with_throttler};
use esm_runtime::{infof, throttled_warnf};
use esm_util::fasttime;
use esm_util::pool::Pool;

use super::Storage;
use crate::storage::index_db::generate_tsid;
use crate::storage::metric_name::marshal_metric_group_raw;
use crate::storage::metric_row::{MetricRow, MetricRowRef, split_metric_name_raw, user_readable_metric_name};
use crate::storage::raw_row::RawRow;
use crate::storage::time::{MSEC_PER_DAY, MSEC_PER_HOUR};
use crate::storage::tsid::Tsid;
use crate::storage::tsid_cache;
use crate::tenant::Tenant;

mod batch;
mod limits;
mod per_day;
mod prefill;
#[cfg(test)]
mod tests;

pub(super) use batch::SearchedPartition;
use batch::{Batch, Name};

/// The maximum number of rows processed at once. It limits memory usage.
const MAX_METRIC_ROWS_PER_BLOCK: usize = 8000;

static ADD_ROWS_LOGGER: LazyLock<Arc<LogThrottler>> =
    LazyLock::new(|| with_throttler("storageAddRows", Duration::from_secs(5)));

/// Buffers for a block of rows. Their size is limited by [`MAX_METRIC_ROWS_PER_BLOCK`].
static ROWS_POOL: Pool<Vec<RawRow>> = Pool::new(16);

/// The error of writes to a storage without free disk space. The callers of the storage check for this.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadOnlyError;

impl std::fmt::Display for ReadOnlyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(crate::tenant::READ_ONLY_ERROR)
    }
}

impl std::error::Error for ReadOnlyError {}

/// A sample from a group of samples with the same labels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample<'a> {
    /// The name of the metric.
    pub metric_group: &'a [u8],
    pub timestamp: i64,
    pub value: f64,
}

/// Adds samples to the storage.
///
/// Samples are added in blocks. The last block is added on drop. The inserter must be used for a short period of time,
/// for example for processing a single request, since it keeps partitions open and caches the current time.
pub struct RowsInserter<'a> {
    s: &'a Storage,
    precision_bits: u8,
    /// Rows accepted since the last flush.
    rows: Vec<RawRow>,
    /// The number of samples received since the last flush.
    rows_received: usize,
    /// It is created for the first sample after the flush.
    batch: Option<Batch>,
}

impl Storage {
    /// Returns an inserter for samples with values rounded to `precision_bits`, which must be in the range `1..=64`.
    ///
    /// The caller should limit the number of concurrent inserters to the number of available CPU cores
    /// in order to limit memory usage.
    pub fn rows_inserter(&self, precision_bits: u8) -> RowsInserter<'_> {
        RowsInserter { s: self, precision_bits, rows: Vec::new(), rows_received: 0, batch: None }
    }

    /// Adds the given rows.
    ///
    /// Prefer [`Self::rows_inserter`] if samples with the same labels are located next to each other.
    pub fn add_rows(&self, mrs: &[MetricRow], precision_bits: u8) {
        self.add_rows_by(mrs, MetricRow::as_ref, precision_bits);
    }

    /// See [`Self::add_rows`].
    pub fn add_row_refs(&self, mrs: &[MetricRowRef<'_>], precision_bits: u8) {
        self.add_rows_by(mrs, |mr| *mr, precision_bits);
    }

    fn add_rows_by<R>(&self, mrs: &[R], row: impl Fn(&R) -> MetricRowRef<'_>, precision_bits: u8) {
        const MAX_SAMPLES: usize = 1000;
        let mut inserter = self.rows_inserter(precision_bits);
        let mut samples = Vec::new();
        // Multiple adjacent rows for the same series are usual for bulk imports.
        for mrs in mrs.chunk_by(|a, b| row(a).metric_name_raw == row(b).metric_name_raw) {
            let (labels, metric_group) = split_metric_name_raw(row(&mrs[0]).metric_name_raw);
            for mrs in mrs.chunks(MAX_SAMPLES) {
                samples.clear();
                samples.extend(mrs.iter().map(|mr| {
                    let MetricRowRef { timestamp, value, .. } = row(mr);
                    Sample { metric_group, timestamp, value }
                }));
                inserter.add(labels, &samples);
            }
        }
    }
}

impl RowsInserter<'_> {
    /// Adds `samples` with the same labels.
    ///
    /// `labels` must be marshaled with [`marshal_metric_name_raw`](crate::storage::metric_name::marshal_metric_name_raw)
    /// and mustn't contain the metric group. They start with the tenant even if there are no labels.
    pub fn add(&mut self, labels: &[u8], samples: &[Sample<'_>]) {
        let Some((_, tail)) = labels.split_at_checked(Tenant::SIZE) else {
            // Skip the metric group, since its bytes mustn't be taken for the tenant. Such a name is always rejected.
            for &sample in samples {
                self.add_samples(labels, &[Sample { metric_group: &[], ..sample }]);
            }
            return;
        };
        if !tail.is_empty() {
            self.add_samples(labels, samples);
            return;
        }
        // Metrics without labels have only the tenant in common, so do not put all of them to the same cache entry.
        let mut name = Vec::new();
        for &sample in samples {
            name.clear();
            name.extend_from_slice(labels);
            marshal_metric_group_raw(&mut name, sample.metric_group);
            self.add_samples(&name, &[Sample { metric_group: &[], ..sample }]);
        }
    }

    fn add_samples(&mut self, labels: &[u8], mut samples: &[Sample<'_>]) {
        let labels_hash = tsid_cache::hash(labels);
        while !samples.is_empty() {
            let (block, tail) = samples.split_at(samples.len().min(MAX_METRIC_ROWS_PER_BLOCK - self.rows_received));
            self.add_block(labels, labels_hash, block);
            self.rows_received += block.len();
            if self.rows_received == MAX_METRIC_ROWS_PER_BLOCK {
                self.flush();
            }
            samples = tail;
        }
    }

    fn add_block(&mut self, labels: &[u8], labels_hash: u64, mut samples: &[Sample<'_>]) {
        let batch = self.batch.get_or_insert_with(|| {
            self.rows = ROWS_POOL.get_or(|| Vec::with_capacity(MAX_METRIC_ROWS_PER_BLOCK));
            Batch::new(self.s)
        });
        // The metric group and the id of the previous sample.
        let mut prev = None;
        loop {
            let n = add_known_series(
                self.s,
                batch,
                &mut self.rows,
                self.precision_bits,
                (labels, labels_hash),
                samples,
                &mut prev,
            );
            let Some((sample, tail)) = samples[n..].split_first() else { return };
            let name = Name { labels, labels_hash, metric_group: sample.metric_group };
            if let Some(tsid) = add_sample(self.s, batch, name, sample, prev) {
                let (timestamp, value) = (sample.timestamp, sample.value);
                self.rows.push(RawRow { tsid, timestamp, value, precision_bits: self.precision_bits });
                prev = Some((sample.metric_group, tsid));
            }
            samples = tail;
        }
    }

    /// Adds the accumulated rows to the storage.
    fn flush(&mut self) {
        let Some(mut batch) = self.batch.take() else { return };
        batch.finish(self.s);
        if let Some(warn) = batch.first_warn.take() {
            throttled_warnf!(ADD_ROWS_LOGGER, "warn occurred during rows addition: {}", warn);
        }
        match batch.single_partition() {
            Some(ptw) if !self.rows.is_empty() => ptw.pt().add_rows(&self.rows),
            _ => self.s.tb.must_add_rows(&self.rows),
        }

        // If the number of received rows is greater than the number of added rows, then some rows have failed to add.
        // Check logs for the first error.
        let c = &self.s.counters;
        c.rows_added_total.fetch_add(self.rows.len() as u64, Ordering::Relaxed);
        c.rows_received_total.fetch_add(self.rows_received as u64, Ordering::Relaxed);
        self.rows_received = 0;
        let mut rows = std::mem::take(&mut self.rows);
        rows.clear();
        ROWS_POOL.put(rows);
    }
}

impl Drop for RowsInserter<'_> {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            self.flush();
        }
    }
}

/// The fast path for samples of cached series, which are registered in all the needed indexes and sets.
///
/// Returns the number of added samples. The next sample must be passed to [`add_sample`], which gives
/// the same result for the added samples, just slower.
fn add_known_series<'a>(
    s: &Storage,
    batch: &mut Batch,
    rows: &mut Vec<RawRow>,
    precision_bits: u8,
    (labels, labels_hash): (&[u8], u64),
    samples: &[Sample<'a>],
    prev: &mut Option<(&'a [u8], Tsid)>,
) -> usize {
    if !batch.is_fast_path_allowed || samples.is_empty() {
        return 0;
    }
    let shard = s.tsid_cache.read(labels_hash);
    let Some(entry) = shard.get(labels_hash, labels) else { return 0 };
    let mut n = 0;
    let mut position = 0;
    for sample in samples {
        if (sample.timestamp != batch.time.timestamp && !batch.set_time(sample.timestamp)) || sample.value.is_nan() {
            break;
        }
        let Some((i, series)) = entry.find(sample.metric_group, position) else { break };
        let time = &batch.time;
        if !series.is_registered_for_date(time.date)
            || (time.is_curr_hour && !series.is_registered_for_hour(time.hour))
            || batch.is_deleted(series.tsid.metric_id)
        {
            break;
        }
        if series.touch(batch.epoch) {
            batch.requests.old_series += 1;
        }
        rows.push(RawRow { tsid: series.tsid, timestamp: sample.timestamp, value: sample.value, precision_bits });
        *prev = Some((sample.metric_group, series.tsid));
        position = if i + 1 < entry.len() { i + 1 } else { 0 };
        n += 1;
    }
    batch.requests.total += n as u64;
    n
}

/// Returns the id of the series for the given sample. The series is registered in the index if needed.
///
/// `prev` is the metric group and the id for the previous sample with the same labels.
/// Returns `None` if the sample must be skipped.
fn add_sample(
    s: &Storage,
    batch: &mut Batch,
    name: Name<'_>,
    sample: &Sample<'_>,
    prev: Option<(&[u8], Tsid)>,
) -> Option<Tsid> {
    let timestamp = sample.timestamp;
    if sample.value.is_nan() && !decimal::is_stale_nan(sample.value) {
        // Skip NaNs other than Prometheus staleness marker, since the underlying encoding
        // doesn't know how to work with them.
        return None;
    }
    if timestamp < batch.min_timestamp {
        // Skip rows with too small timestamps outside the retention or -maxBackfillAge.
        let min_timestamp = batch.min_timestamp;
        batch.warn(|b| {
            format!(
                "cannot insert row with too small timestamp {timestamp}; minimum allowed timestamp is {min_timestamp}; probably you need updating -retentionPeriod or -maxBackfillAge command-line flags; metricName: {}",
                user_readable_metric_name(b.join_name(name))
            )
        });
        batch.counts.too_small_timestamp_rows += 1;
        return None;
    }
    if timestamp > batch.max_timestamp {
        // Skip rows with too big timestamps significantly exceeding the current time.
        let max_timestamp = batch.max_timestamp;
        batch.warn(|b| {
            format!(
                "cannot insert row with too big timestamp {timestamp} exceeding the current time; maximum allowed timestamp is {max_timestamp}; metricName: {}",
                user_readable_metric_name(b.join_name(name))
            )
        });
        batch.counts.too_big_timestamp_rows += 1;
        return None;
    }
    let date = timestamp as u64 / MSEC_PER_DAY as u64;
    let hour = timestamp as u64 / MSEC_PER_HOUR as u64;
    batch.set_partition(s, timestamp);

    // Fast path - the sample has the same metric name as the previous one, so it belongs to the same series.
    // This path should trigger on bulk imports when many rows contain the same metric name.
    let prev = prev.filter(|&(group, tsid)| group == name.metric_group && !batch.is_deleted(tsid.metric_id));
    let tsid = match prev {
        Some((_, tsid)) => {
            batch.last_created_metric_id = 0;
            if s.disable_per_day_index && !batch.with_search(tsid.tenant, |is| is.has_metric_id(tsid.metric_id)) {
                // The series isn't registered in the index of the current partition.
                batch.parse_name(name)?;
                batch.idb().create_global_indexes(&tsid, &batch.metric_name);
            }
            tsid
        }
        None => {
            batch.last_created_metric_id = 0;
            let tsid = find_or_create_series(s, batch, name, date)?;
            batch.add_to_pending_hour_entries(hour, &tsid);
            tsid
        }
    };
    batch.prefill_next_index_db(name, &tsid, timestamp);
    batch.update_per_date_data(s, name, &tsid, (date, hour));
    Some(tsid)
}

fn find_or_create_series(s: &Storage, batch: &mut Batch, name: Name<'_>, date: u64) -> Option<Tsid> {
    if !s.register_series_cardinality(|| batch.join_name(name)) {
        // Skip row, since it exceeds cardinality limit
        return None;
    }

    // The cache may contain series that were deleted from some indexes but are still in use in other indexes.
    // Thus, also check if the series was not deleted from the current index.
    let Name { labels, labels_hash, metric_group } = name;
    let cached = s.tsid_cache.get(labels_hash, labels, metric_group, |series| series.tsid);
    if let Some(tsid) = cached.filter(|tsid| !batch.is_deleted(tsid.metric_id)) {
        if s.disable_per_day_index && !batch.with_search(tsid.tenant, |is| is.has_metric_id(tsid.metric_id)) {
            // The found series is from the index of another partition. Create it in the current one.
            // The per-day index is updated later in update_per_date_data.
            batch.parse_name(name)?;
            batch.idb().create_global_indexes(&tsid, &batch.metric_name);
            batch.counts.timeseries_repopulated += 1;
            batch.counts.slow_row_inserts += 1;
        }
        return Some(tsid);
    }

    // Slow path - the series is missing in the cache.
    batch.counts.slow_row_inserts += 1;
    batch.parse_name(name)?;

    // Register metric name on the cache miss. This allows to track metric names since last cache reset
    // and skip index scan to fill metrics tracker.
    if let Some(tracker) = &s.metrics_tracker {
        let (account_id, project_id) = batch.mn.tenant.ids();
        tracker.register_ingest_request(account_id, project_id, &batch.mn.metric_group);
    }

    let metric_name = std::mem::take(&mut batch.metric_name);
    let found = batch.with_search(batch.mn.tenant, |is| is.get_tsid_by_metric_name(&metric_name, date));
    batch.metric_name = metric_name;
    let tsid = found.unwrap_or_else(|| {
        // Slowest path - the series isn't found in the index. Create it.
        let tsid = generate_tsid(&batch.mn);
        batch.idb().create_all_indexes(date, &tsid, &batch.metric_name);
        batch.last_created_metric_id = tsid.metric_id;
        batch.counts.new_timeseries_created += 1;
        if batch.log_new_series {
            infof!("new series created: {}", batch.mn);
        }
        tsid
    });
    s.tsid_cache.set(labels_hash, labels, metric_group, tsid);
    Some(tsid)
}

impl Storage {
    fn is_new_series_logging_enabled(&self) -> bool {
        self.log_new_series.load(Ordering::Relaxed)
            || self.log_new_series_until.load(Ordering::Relaxed) >= fasttime::unix_timestamp()
    }
}
