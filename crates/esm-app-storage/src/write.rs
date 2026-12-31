//! Ingestion: the `vminsertapi.API` side of [`VMStorage`] and the shared-prefix API.
use std::sync::Arc;

use esm_storage::storage::metric_name::marshal_metric_group_raw;
use esm_storage::storage::metricsmetadata;
use esm_storage::storage::{MetricRow, ReadOnlyError, RowsInserter, Sample, Storage};

use crate::esstorage::{VMStorage, WgGuard, precision_bits};

/// Resets the response cache if needed for added samples. It is called once per batch.
///
/// It gets the smallest timestamp of the samples in the batch and a function describing that
/// sample like Go's `MetricRow.String`, for the log message.
pub type ResetCacheFn = Arc<dyn Fn(i64, &dyn Fn() -> String) + Send + Sync>;

/// How rows are written.
pub(crate) struct WriteOptions {
    reset_cache_if_needed: ResetCacheFn,
    precision_bits: u8,
}

impl WriteOptions {
    #[cfg(test)]
    pub(crate) fn for_tests() -> Self {
        Self { reset_cache_if_needed: Arc::new(|_, _| {}), precision_bits: 64 }
    }
}

/// Adds samples with shared labels, see [`RowsInserter`].
///
/// The samples are added for sure once it is dropped. Use one per request or chunk of a request.
pub struct Inserter<'a> {
    // Dropping the inserter flushes its rows, so it must go before the guard.
    ins: RowsInserter<'a>,
    vms: &'a VMStorage,
    /// The sample with the smallest timestamp added so far; `i64::MAX` if there are none.
    oldest_timestamp: i64,
    oldest_value: f64,
    /// Its raw metric name.
    oldest_name: Vec<u8>,
    _wg: WgGuard<'a>,
}

impl Inserter<'_> {
    /// Adds `samples` of the series with the given `labels`.
    ///
    /// `labels` is the result of `marshal_metric_name_raw` without the metric group, which is
    /// a field of every sample.
    pub fn add(&mut self, labels: &[u8], samples: &[Sample<'_>]) {
        for sample in samples {
            if sample.timestamp < self.oldest_timestamp {
                self.oldest_timestamp = sample.timestamp;
                self.oldest_value = sample.value;
                self.oldest_name.clear();
                self.oldest_name.extend_from_slice(labels);
                marshal_metric_group_raw(&mut self.oldest_name, sample.metric_group);
            }
        }
        self.ins.add(labels, samples);
    }
}

impl Drop for Inserter<'_> {
    fn drop(&mut self) {
        if self.oldest_timestamp == i64::MAX || std::thread::panicking() {
            return;
        }
        let (timestamp, value) = (self.oldest_timestamp, self.oldest_value);
        (self.vms.write_options.reset_cache_if_needed)(timestamp, &|| {
            MetricRow { metric_name_raw: self.oldest_name.clone(), timestamp, value }.to_string()
        });
    }
}

impl VMStorage {
    /// Creates an instance owning `s`.
    pub fn new(s: Arc<Storage>, vmselect_max_concurrent_requests: isize, reset_cache: ResetCacheFn) -> Self {
        let options = WriteOptions { reset_cache_if_needed: reset_cache, precision_bits: precision_bits() };
        Self::with_write_options(s, vmselect_max_concurrent_requests, options)
    }

    /// Returns an inserter of samples, unless the storage is in read-only mode.
    ///
    /// The caller should limit the number of concurrent inserters to the number of CPU cores.
    pub fn rows_inserter(&self) -> Result<Inserter<'_>, ReadOnlyError> {
        let wg = self.enter();
        if self.s.is_read_only() {
            return Err(ReadOnlyError);
        }
        Ok(Inserter {
            ins: self.s.rows_inserter(self.write_options.precision_bits),
            vms: self,
            oldest_timestamp: i64::MAX,
            oldest_value: 0.0,
            oldest_name: Vec::new(),
            _wg: wg,
        })
    }

    /// Writes the rows to the storage.
    ///
    /// The caller should limit the number of concurrent calls in order to limit memory usage.
    pub fn write_rows(&self, rows: &[MetricRow]) -> Result<(), ReadOnlyError> {
        let _wg = self.enter();
        if self.s.is_read_only() {
            return Err(ReadOnlyError);
        }
        if let Some(oldest) = rows.iter().min_by_key(|r| r.timestamp) {
            (self.write_options.reset_cache_if_needed)(oldest.timestamp, &|| oldest.to_string());
        }
        self.s.add_rows(rows, self.write_options.precision_bits);
        Ok(())
    }

    /// Writes metrics metadata to the storage.
    pub fn write_metadata(&self, rows: &[metricsmetadata::Row]) -> Result<(), ReadOnlyError> {
        let _wg = self.enter();
        if self.s.is_read_only() {
            return Err(ReadOnlyError);
        }
        self.s.add_metadata_rows(rows);
        Ok(())
    }
}
